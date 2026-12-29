//! Syncs against a real IMAP server: a private Dovecot, started and stopped by each test.
//! The dev shell provides it.

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use chainmail_core::accounts::{Account, Login, Paths, Security};
use chainmail_core::engine::{Engine, Event};
use chainmail_core::imap::{Imap, Place};
use chainmail_core::store::{Filter, Role, Store, Target, View};
use chainmail_core::sync::{self, Options};
use chainmail_core::{Error, Secret, actions};
use tokio::net::TcpStream;

const ANN: &str = "ann";

struct Server {
    process: Child,
    port: u16,
    dir: PathBuf,
}

impl Server {
    fn start(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("chainmail-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let id = |flag| {
            let out = Command::new("id").arg(flag).output().unwrap().stdout;
            String::from_utf8(out).unwrap().trim().to_owned()
        };
        let (user, group) = (id("-un"), id("-gn"));
        let version = Command::new("dovecot")
            .arg("--version")
            .output()
            .expect("dovecot: run this inside `nix develop`")
            .stdout;
        let version = String::from_utf8(version).unwrap();
        let version = version.split_whitespace().next().unwrap();
        let config = dir.join("dovecot.conf");
        let d = dir.display();
        let text = format!(
            "dovecot_config_version = {version}
dovecot_storage_version = {version}
base_dir = {d}/run
state_dir = {d}/state
log_path = {d}/log
protocols = imap
listen = 127.0.0.1
ssl = no
auth_allow_cleartext = yes
default_internal_user = {user}
default_internal_group = {group}
default_login_user = {user}
mail_driver = maildir
mail_path = {d}/mail
mail_uid = {user}
mail_gid = {group}
first_valid_uid = 1
first_valid_gid = 1
passdb static {{
  password = secret
}}
userdb static {{
  fields {{
    uid = {user}
    gid = {group}
    home = {d}/home
  }}
}}
service imap-login {{
  chroot =
  inet_listener imap {{
    port = {port}
  }}
}}
service anvil {{
  chroot =
}}
namespace inbox {{
  inbox = yes
  separator = /
  mailbox Sent {{
    auto = create
    special_use = \\Sent
  }}
}}
"
        );
        std::fs::write(&config, text).unwrap();
        let process = Command::new("dovecot")
            .args(["-F", "-c"])
            .arg(&config)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Self { process, port, dir }
    }

    async fn connect(&self) -> Imap<TcpStream> {
        for _ in 0..100 {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", self.port)).await {
                match Imap::login(stream, ANN, &Secret::new("secret")).await {
                    Ok(imap) => return imap,
                    Err(Error::AuthRejected(e)) => panic!("{e}\n{}", self.log()),
                    Err(_) => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("dovecot didn't start:\n{}", self.log());
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("log")).unwrap_or_default()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Ask politely, so it also stops its helper processes.
        let _ = Command::new("kill")
            .arg(self.process.id().to_string())
            .status();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn mail(n: u32, reply_to: Option<u32>) -> Vec<u8> {
    let reply = reply_to.map_or(String::new(), |r| {
        format!("In-Reply-To: <{r}@example.com>\r\n")
    });
    format!(
        "From: Bob <bob@example.com>\r\nTo: ann@example.com\r\nSubject: Message {n}\r\n\
         Message-ID: <{n}@example.com>\r\n{reply}\r\nBody of {n}\r\n"
    )
    .into_bytes()
}

async fn run(imap: &mut Imap<TcpStream>, store: &Mutex<Store>, at_least: usize) {
    let options = Options {
        gmail: false,
        days: -2, // nothing is "recent", so only `at_least` decides
        at_least,
    };
    sync::folders(imap, store, ANN).await.unwrap();
    let list = store.lock().unwrap().folders(ANN).unwrap();
    for f in list {
        sync::folder(imap, store, ANN, f.id, &f.name, &options, |_| (), || false)
            .await
            .unwrap();
    }
}

fn subjects(store: &Mutex<Store>) -> Vec<String> {
    let mut list: Vec<String> = store
        .lock()
        .unwrap()
        .threads(View::All(Role::Inbox))
        .unwrap()
        .into_iter()
        .map(|t| t.subject)
        .collect();
    list.sort();
    list
}

#[tokio::test]
async fn follows_what_happens_on_the_server() {
    let server = Server::start("follow");
    let mut other = server.connect().await; // stands in for your phone
    let mut imap = server.connect().await;
    let store = Mutex::new(Store::in_memory().unwrap());
    for n in 1..=3 {
        other.append("INBOX", &mail(n, None)).await.unwrap();
    }
    run(&mut imap, &store, 50).await;
    assert_eq!(subjects(&store), ["Message 1", "Message 2", "Message 3"]);
    let folders = store.lock().unwrap().folders(ANN).unwrap();
    let inbox = folders.iter().find(|f| f.role == Role::Inbox).unwrap();
    assert!(folders.iter().any(|f| f.role == Role::Sent));
    assert_eq!(inbox.unread, 3, "syncing must not mark mail as read");

    // Read one, delete one, and send a reply that joins a thread from another folder.
    other.command("SELECT INBOX").await.unwrap();
    other.command("UID STORE 1 +FLAGS (\\Seen)").await.unwrap();
    other
        .command("UID STORE 2 +FLAGS (\\Deleted)")
        .await
        .unwrap();
    other.command("EXPUNGE").await.unwrap();
    other.append("Sent", &mail(4, Some(3))).await.unwrap();
    run(&mut imap, &store, 50).await;
    assert_eq!(subjects(&store), ["Message 1", "Message 3"]);
    let threads = store
        .lock()
        .unwrap()
        .threads(View::All(Role::Inbox))
        .unwrap();
    let find = |s: &str| threads.iter().find(|t| t.subject == s).unwrap();
    assert!(!find("Message 1").unread);
    assert!(find("Message 3").unread);
    assert_eq!(find("Message 3").count, 2, "includes the reply in Sent");
}

#[tokio::test]
async fn recovers_when_the_server_renumbers_a_folder() {
    let server = Server::start("renumber");
    let mut imap = server.connect().await;
    let store = Mutex::new(Store::in_memory().unwrap());
    imap.append("INBOX", &mail(1, None)).await.unwrap();
    imap.command("CREATE Work").await.unwrap();
    imap.append("Work", &mail(2, None)).await.unwrap();
    run(&mut imap, &store, 50).await;
    let work = |store: &Mutex<Store>| {
        let s = store.lock().unwrap();
        let id = s
            .folders(ANN)
            .unwrap()
            .into_iter()
            .find(|f| f.name == "Work")
            .unwrap()
            .id;
        let threads = s.threads(View::Folder(id)).unwrap();
        threads.into_iter().map(|t| t.subject).collect::<Vec<_>>()
    };
    assert_eq!(work(&store), ["Message 2"]);
    imap.command("CREATE Work/Travel").await.unwrap();
    run(&mut imap, &store, 50).await;
    let folders = store.lock().unwrap().folders(ANN).unwrap();
    let travel = folders.iter().find(|f| f.name == "Work/Travel").unwrap();
    assert_eq!((travel.title.as_str(), travel.depth), ("Travel", 1));
    imap.command("CLOSE").await.unwrap();
    imap.command("DELETE Work/Travel").await.unwrap();
    imap.command("EXAMINE INBOX").await.unwrap();

    // Same name and same UID, but a different folder with different mail.
    imap.command("CLOSE").await.unwrap();
    imap.command("DELETE Work").await.unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await; // UIDVALIDITY is a time in seconds
    imap.command("CREATE Work").await.unwrap();
    imap.append("Work", &mail(3, None)).await.unwrap();
    run(&mut imap, &store, 50).await;
    assert_eq!(work(&store), ["Message 3"]);
    assert_eq!(subjects(&store), ["Message 1"]);
}

#[tokio::test]
async fn old_mail_waits_until_asked_for() {
    let server = Server::start("older");
    let mut imap = server.connect().await;
    let store = Mutex::new(Store::in_memory().unwrap());
    for n in 1..=5 {
        imap.append("INBOX", &mail(n, None)).await.unwrap();
    }
    run(&mut imap, &store, 2).await;
    assert_eq!(subjects(&store), ["Message 4", "Message 5"]);
    let inbox = store.lock().unwrap().folders(ANN).unwrap()[0].clone();
    assert!(inbox.more);

    // Searching the server brings in just what matches, and doesn't count as looked at.
    let found = sync::search(
        &mut imap,
        &store,
        ANN,
        false,
        "body \"2",
        &Filter::default(),
        || (),
    )
    .await
    .unwrap();
    assert_eq!(found, 1);
    assert_eq!(subjects(&store), ["Message 2", "Message 4", "Message 5"]);
    let again = sync::search(
        &mut imap,
        &store,
        ANN,
        false,
        "body 2",
        &Filter::default(),
        || (),
    )
    .await;
    assert_eq!(again.unwrap(), 0);
    let other = sync::search(
        &mut imap,
        &store,
        ANN,
        false,
        "caf\u{e9}",
        &Filter::default(),
        || (),
    )
    .await;
    assert_eq!(other.unwrap(), 0);
    run(&mut imap, &store, 2).await;
    assert_eq!(subjects(&store).len(), 3, "syncing leaves it alone");
    store.lock().unwrap().want_older(inbox.id, 10).unwrap();
    run(&mut imap, &store, 2).await;
    assert_eq!(subjects(&store).len(), 5);
    assert!(!store.lock().unwrap().folders(ANN).unwrap()[0].more);
}

#[tokio::test]
async fn a_dropped_connection_loses_nothing() {
    let server = Server::start("dropped");
    let mut imap = server.connect().await;
    let store = Mutex::new(Store::in_memory().unwrap());
    for n in 1..=40 {
        imap.append("INBOX", &mail(n, None)).await.unwrap();
    }
    sync::folders(&mut imap, &store, ANN).await.unwrap();
    let inbox = store.lock().unwrap().folders(ANN).unwrap()[0].clone();
    let options = Options {
        gmail: false,
        days: 90,
        at_least: 50,
    };
    // Abandon the sync as soon as the first batch has been stored.
    let store = std::sync::Arc::new(store);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = {
        let (store, inbox) = (store.clone(), inbox.clone());
        tokio::spawn(async move {
            let _ = sync::folder(
                &mut imap,
                &store,
                ANN,
                inbox.id,
                "INBOX",
                &options,
                |_| {
                    let _ = tx.send(());
                },
                || false,
            )
            .await;
        })
    };
    // Until the first messages are here.
    for _ in 0..3 {
        rx.recv().await;
    }
    task.abort();
    let _ = task.await;
    let mut imap = server.connect().await;
    run(&mut imap, &store, 50).await;
    assert_eq!(subjects(&store).len(), 40);
}

#[tokio::test]
async fn wrong_password_is_reported_as_such() {
    let server = Server::start("password");
    server.connect().await;
    let stream = TcpStream::connect(("127.0.0.1", server.port))
        .await
        .unwrap();
    let result = Imap::login(stream, ANN, &Secret::new("wrong")).await;
    assert!(matches!(result, Err(Error::AuthRejected(_))));
}

/// What a separate mail app would see in a folder.
async fn on_server(server: &Server, folder: &str, query: &str) -> usize {
    let mut other = server.connect().await;
    other.open(folder).await.unwrap();
    other.uid_search(query).await.unwrap().len()
}

#[tokio::test]
async fn your_changes_reach_the_server() {
    let server = Server::start("actions");
    let mut imap = server.connect().await;
    let store = Mutex::new(Store::in_memory().unwrap());
    for n in 1..=4 {
        imap.append("INBOX", &mail(n, None)).await.unwrap();
    }
    // Marked for deletion by another app, which we must never act on.
    imap.command("SELECT INBOX").await.unwrap();
    imap.command("UID STORE 4 +FLAGS (\\Deleted)")
        .await
        .unwrap();
    run(&mut imap, &store, 50).await;
    let all = View::All(Role::Inbox);
    let thread = |subject: &str| {
        let threads = store.lock().unwrap().threads(all).unwrap();
        let found = threads.into_iter().find(|t| t.subject == subject);
        found.unwrap().thread
    };
    let (one, two) = (thread("Message 1"), thread("Message 2"));
    {
        let s = store.lock().unwrap();
        s.set_seen(ANN, &one, all, true).unwrap();
        s.set_starred(ANN, &one, all, true).unwrap();
        // The archive doesn't exist yet, so it has to be created.
        s.move_thread(ANN, &one, all, Target::Archive).unwrap();
        s.move_thread(ANN, &two, all, Target::Trash).unwrap();
        s.release().unwrap();
    }
    let fail = |why| panic!("{why}");
    actions::run(&mut imap, &store, ANN, fail).await.unwrap();
    assert_eq!(store.lock().unwrap().waiting().unwrap(), 0);
    assert_eq!(on_server(&server, "INBOX", "ALL").await, 2);
    assert_eq!(on_server(&server, "Archive", "SEEN FLAGGED").await, 1);
    // Stars can be looked for on the server without any words.
    {
        let elsewhere = Mutex::new(Store::in_memory().unwrap());
        run(&mut imap, &elsewhere, 0).await;
        let starred = chainmail_core::store::Filter {
            starred: true,
            ..Default::default()
        };
        let search = sync::search(&mut imap, &elsewhere, ANN, false, "", &starred, || {});
        search.await.unwrap();
        let found = elsewhere.lock().unwrap().search("", &starred).unwrap();
        assert_eq!((found.len(), found[0].0.subject.as_str()), (1, "Message 1"));
    }
    assert_eq!(on_server(&server, "Trash", "UNSEEN").await, 1);

    // The moved copies are known straight away, and a sync agrees with them.
    let archived = |store: &Mutex<Store>| {
        let s = store.lock().unwrap();
        let folders = s.folders(ANN).unwrap();
        let archive = folders.iter().find(|f| f.role == Role::Archive).unwrap();
        (archive.id, s.uids(archive.id).unwrap().len())
    };
    let (archive, count) = archived(&store);
    assert_eq!(count, 1);
    run(&mut imap, &store, 50).await;
    assert_eq!(archived(&store).1, 1);
    assert_eq!(subjects(&store), ["Message 3", "Message 4"]);

    // Back again, and unread.
    let view = View::Folder(archive);
    let inbox = store.lock().unwrap().folders(ANN).unwrap()[0].id;
    {
        let s = store.lock().unwrap();
        s.set_seen(ANN, &one, view, false).unwrap();
        s.set_starred(ANN, &one, view, false).unwrap();
        s.move_thread(ANN, &one, view, Target::Folder(inbox))
            .unwrap();
        s.release().unwrap();
    }
    actions::run(&mut imap, &store, ANN, fail).await.unwrap();
    run(&mut imap, &store, 50).await;
    assert_eq!(subjects(&store), ["Message 1", "Message 3", "Message 4"]);
    assert_eq!(on_server(&server, "INBOX", "UNSEEN").await, 3);
    assert_eq!(on_server(&server, "INBOX", "FLAGGED").await, 0);
}

#[tokio::test]
async fn a_repeated_or_outdated_change_is_harmless() {
    let server = Server::start("repeat");
    let mut imap = server.connect().await;
    let store = Mutex::new(Store::in_memory().unwrap());
    for n in 1..=2 {
        imap.append("INBOX", &mail(n, None)).await.unwrap();
    }
    imap.command("CREATE Work").await.unwrap();
    imap.append("Work", &mail(3, None)).await.unwrap();
    run(&mut imap, &store, 50).await;
    let threads = store
        .lock()
        .unwrap()
        .threads(View::All(Role::Inbox))
        .unwrap();
    let trash = |thread: &str, view| {
        let s = store.lock().unwrap();
        s.move_thread(ANN, thread, view, Target::Trash).unwrap();
        s.release().unwrap();
        s.next_batch(ANN).unwrap().unwrap()
    };

    // The server moved it, but the connection dropped before we heard.
    let batch = trash(&threads[0].thread, View::All(Role::Inbox));
    let mut other = server.connect().await;
    other.command("CREATE Trash").await.unwrap();
    other.select("INBOX").await.unwrap();
    let uid = batch.items[0].1.to_string();
    other.uid_move(&uid, "Trash").await.unwrap();
    let fail = |why| panic!("{why}");
    actions::run(&mut imap, &store, ANN, fail).await.unwrap();
    assert_eq!(on_server(&server, "Trash", "ALL").await, 1);
    assert_eq!(on_server(&server, "INBOX", "ALL").await, 1);

    // The folder was replaced, so the same number is now someone else's message.
    let folders = store.lock().unwrap().folders(ANN).unwrap();
    let work = folders.iter().find(|f| f.name == "Work").unwrap().id;
    let view = View::Folder(work);
    let thread = store.lock().unwrap().threads(view).unwrap()[0]
        .thread
        .clone();
    trash(&thread, view);
    other.command("CLOSE").await.unwrap();
    other.command("DELETE Work").await.unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await; // UIDVALIDITY is a time in seconds
    other.command("CREATE Work").await.unwrap();
    other.append("Work", &mail(9, None)).await.unwrap();
    actions::run(&mut imap, &store, ANN, fail).await.unwrap();
    assert_eq!(on_server(&server, "Work", "ALL").await, 1);
    assert_eq!(on_server(&server, "Trash", "ALL").await, 1);

    // Refused outright: the message comes back, with a reason.
    run(&mut imap, &store, 50).await;
    let left = store.lock().unwrap().threads(view).unwrap()[0]
        .thread
        .clone();
    trash(&left, view);
    other.command("DELETE Work").await.unwrap();
    let mut problems = Vec::new();
    actions::run(&mut imap, &store, ANN, |why| problems.push(why))
        .await
        .unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(store.lock().unwrap().waiting().unwrap(), 0);
}

#[tokio::test]
async fn creates_folders_and_notices_new_mail_at_once() {
    let server = Server::start("idle");
    let mut imap = server.connect().await;
    let name = imap.create(None, "Entwürfe & more").await.unwrap();
    imap.create(Some(&name), "Inside").await.unwrap();
    assert!(imap.create(None, "a/b").await.is_err());
    assert!(imap.create(None, "  ").await.is_err());
    let twice = imap.create(Some(&name), "Inside").await;
    assert!(matches!(twice, Err(Error::BadFolderName(_))), "{twice:?}");
    let taken = imap.create(None, "Taken").await.unwrap();
    let onto = imap.rename(&taken, &Place::Top, "Entwürfe & more").await;
    assert!(matches!(onto, Err(Error::BadFolderName(_))), "{onto:?}");
    let store = Mutex::new(Store::in_memory().unwrap());
    run(&mut imap, &store, 50).await;
    let folders = store.lock().unwrap().folders(ANN).unwrap();
    let shown: Vec<_> = folders
        .iter()
        .map(|f| (f.title.as_str(), f.depth))
        .collect();
    assert!(
        folders.iter().any(|f| f.name == name),
        "found by the name it was given"
    );
    assert!(shown.contains(&("Entwürfe & more", 0)) && shown.contains(&("Inside", 1)));

    // New mail ends the wait long before the limit.
    let known = imap.open("INBOX").await.unwrap();
    let mut other = server.connect().await;
    let limit = Duration::from_secs(20);
    let started = std::time::Instant::now();
    let never = std::future::pending::<()>();
    let (idle, ()) = tokio::join!(imap.idle("INBOX", known, limit, never), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        other.append("INBOX", &mail(1, None)).await.unwrap();
    });
    assert!(started.elapsed() >= Duration::from_millis(500));
    assert!(started.elapsed() < Duration::from_secs(10));
    // So does mail that slipped in before the wait began, or being asked to stop.
    let started = std::time::Instant::now();
    let never = std::future::pending::<()>();
    let (_, imap) = idle.1.unwrap().idle("INBOX", known, limit, never).await;
    let mut imap = imap.unwrap();
    let known = imap.open("INBOX").await.unwrap();
    let (stopped, imap) = imap.idle("INBOX", known, limit, async { 7 }).await;
    assert_eq!(stopped, Some(7));
    imap.unwrap().uid_search("ALL").await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// The whole engine, as the app runs it: waiting for news, acting, and reconnecting.
#[test]
fn the_engine_keeps_both_sides_in_step() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = Server::start("engine");
    let mut phone = runtime.block_on(server.connect());
    runtime
        .block_on(phone.append("INBOX", &mail(1, None)))
        .unwrap();
    let paths = Paths::new(server.dir.join("config"), server.dir.join("data")).unwrap();
    let (mut engine, mut events) = Engine::new(paths.clone()).unwrap();
    let nowhere = chainmail_core::accounts::Server {
        host: String::new(),
        port: 0,
        security: Security::Tls,
    };
    let account = Account {
        address: ANN.into(),
        login: Login::Password {
            username: ANN.into(),
            imap: nowhere.clone(),
            smtp: nowhere,
        },
        settings: Default::default(),
    };
    let port = server.port;
    let connections = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let count = connections.clone();
    engine.start_with(
        account,
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move {
                let stream = TcpStream::connect(("127.0.0.1", port)).await?;
                Imap::login(stream, ANN, &Secret::new("secret")).await
            }
        },
        || async { Err(Error::Disconnected) },
    );
    let made = || connections.load(std::sync::atomic::Ordering::SeqCst);
    // The interface's own view of the store.
    let store = Store::open(&paths.database()).unwrap();
    let until = |what: &str, done: &mut dyn FnMut() -> bool| {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < end, "{what}\n{}", server.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let inbox = || store.threads(View::All(Role::Inbox)).unwrap();
    until("first sync", &mut || inbox().len() == 1);
    std::thread::sleep(Duration::from_millis(700)); // by now it's waiting for news

    runtime
        .block_on(phone.append("INBOX", &mail(2, None)))
        .unwrap();
    until("new mail", &mut || inbox().len() == 2);
    let mut announced = Vec::new();
    until("the announcement", &mut || {
        while let Ok(event) = events.try_recv() {
            if let Event::NewMail(new) = event {
                announced.extend(new.into_iter().map(|m| m.subject));
            }
        }
        !announced.is_empty()
    });
    assert_eq!(announced, ["Message 2"], "not what was already there");

    let thread = inbox()[0].thread.clone();
    store
        .move_thread(ANN, &thread, View::All(Role::Inbox), Target::Trash)
        .unwrap();
    engine.refresh();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(store.waiting().unwrap(), 1, "undo is still possible");
    assert_eq!(runtime.block_on(on_server(&server, "INBOX", "ALL")), 2);
    store.release().unwrap();
    engine.refresh();
    until("the move", &mut || store.waiting().unwrap() == 0);
    assert_eq!(runtime.block_on(on_server(&server, "Trash", "ALL")), 1);
    assert_eq!(made(), 1, "all on one connection");

    // Renaming keeps the messages, and brings folders inside along.
    let mut imap = runtime.block_on(server.connect());
    let old = runtime.block_on(imap.create(None, "Trips")).unwrap();
    runtime.block_on(imap.create(Some(&old), "2026")).unwrap();
    let inside = runtime.block_on(imap.rename(&old, &Place::Inside(old.clone()), "x"));
    assert!(matches!(inside, Err(Error::BadFolderName(_))));
    let (new, separator) = runtime
        .block_on(imap.rename(&old, &Place::Inside("Trash".into()), "Übersee"))
        .unwrap();
    assert_eq!(separator, "/");
    let names = runtime.block_on(imap.folders()).unwrap();
    assert!(names.iter().any(|(n, _, _)| *n == format!("{new}/2026")));
    assert!(!names.iter().any(|(n, _, _)| n.starts_with("Trips")));
    let (same, _) = runtime
        .block_on(imap.rename(&new, &Place::Same, "Abroad"))
        .unwrap();
    assert_eq!(same, "Trash/Abroad");
    let (top, _) = runtime
        .block_on(imap.rename(&same, &Place::Top, "Abroad"))
        .unwrap();
    assert_eq!(top, "Abroad");

    // It mustn't be busy while nothing happens, and must come back if it's cut off.
    std::thread::sleep(Duration::from_millis(500));
    let helpers = Command::new("doveadm")
        .arg("-c")
        .arg(server.dir.join("dovecot.conf"))
        .args(["kick", ANN])
        .output()
        .unwrap();
    assert!(helpers.status.success(), "{helpers:?}");
    let mut phone = runtime.block_on(server.connect());
    runtime
        .block_on(phone.append("INBOX", &mail(3, None)))
        .unwrap();
    engine.refresh();
    until("reconnecting", &mut || inbox().len() == 2);
    assert!((2..=3).contains(&made()), "{} connections", made());
}

/// What the pretend outgoing server does with the next message.
#[derive(Clone, Copy)]
enum Mood {
    Accept,
    Refuse,
    /// Takes the whole message, then vanishes without a word.
    Vanish,
}

/// A pretend outgoing mail server. Returns its port and the messages it has taken.
fn outgoing_server(mood: std::sync::Arc<Mutex<Mood>>) -> (u16, std::sync::Arc<Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let taken = std::sync::Arc::new(Mutex::new(Vec::new()));
    let list = taken.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut out = stream.unwrap();
            let mut lines = BufReader::new(out.try_clone().unwrap()).lines();
            let mut say = |text: &str| out.write_all(format!("{text}\r\n").as_bytes());
            let _ = say("220 hello");
            let mut recipients = String::new();
            while let Some(Ok(line)) = lines.next() {
                let mood = *mood.lock().unwrap();
                let _ = match line.split([' ', ':']).next().unwrap() {
                    "RCPT" if matches!(mood, Mood::Refuse) => say("550 no such person"),
                    "RCPT" => {
                        recipients += &line;
                        say("250 ok")
                    }
                    "DATA" => {
                        say("354 go on").unwrap();
                        let text: Vec<String> = lines
                            .by_ref()
                            .map_while(|l| l.ok().filter(|l| l != "."))
                            .collect();
                        let all = format!("{recipients}\n{}", text.join("\n"));
                        list.lock().unwrap().push(all);
                        if matches!(mood, Mood::Vanish) {
                            break;
                        }
                        say("250 taken")
                    }
                    "QUIT" => {
                        let _ = say("221 bye");
                        break;
                    }
                    _ => say("250 ok"),
                };
            }
        }
    });
    (port, taken)
}

#[test]
fn messages_are_sent_once_and_copied_to_sent() {
    use chainmail_core::compose::{self, Draft};
    use chainmail_core::smtp::Mailer;
    use chainmail_core::store::OutgoingState;

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = Server::start("sending");
    drop(runtime.block_on(server.connect()));
    let mood = std::sync::Arc::new(Mutex::new(Mood::Accept));
    let (smtp, taken) = outgoing_server(mood.clone());
    let paths = Paths::new(server.dir.join("config"), server.dir.join("data")).unwrap();
    let (mut engine, _events) = Engine::new(paths.clone()).unwrap();
    let nowhere = chainmail_core::accounts::Server {
        host: String::new(),
        port: 0,
        security: Security::Tls,
    };
    let account = Account {
        address: ANN.into(),
        login: Login::Password {
            username: ANN.into(),
            imap: nowhere.clone(),
            smtp: nowhere,
        },
        settings: Default::default(),
    };
    let online = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (port, up) = (server.port, online.clone());
    engine.start_with(
        account,
        move || async move {
            let stream = TcpStream::connect(("127.0.0.1", port)).await?;
            Imap::login(stream, ANN, &Secret::new("secret")).await
        },
        move || {
            let up = up.load(std::sync::atomic::Ordering::SeqCst);
            async move {
                if !up {
                    return Err(Error::Disconnected);
                }
                Ok(Mailer::builder_dangerous("127.0.0.1").port(smtp).build())
            }
        },
    );
    let store = Store::open(&paths.database()).unwrap();
    let until = |what: &str, done: &mut dyn FnMut() -> bool| {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < end, "{what}\n{}", server.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let send = |subject: &str| {
        let draft = Draft {
            from: "ann@example.com".into(),
            to: "bob@example.com".into(),
            bcc: "hidden@example.com".into(),
            subject: subject.into(),
            body: "Hello\n.\nA line with just a dot is fine".into(),
            ..Draft::default()
        };
        let (id, _) = store.save_draft(None, ANN, &draft).unwrap();
        let built = compose::build(&draft, "Ann", vec![], None, None).unwrap();
        assert!(store.queue(id, &built).unwrap());
        store.release().unwrap();
        engine.refresh();
        id
    };
    let state = |id| store.outgoing(id).unwrap().map(|o| o.state);

    // Offline, it waits. Back online, it goes, and a copy lands in Sent, marked as read.
    let id = send("One");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(state(id), Some(OutgoingState::Queued));
    online.store(true, std::sync::atomic::Ordering::SeqCst);
    engine.refresh();
    until("sending", &mut || state(id).is_none());
    {
        let taken = taken.lock().unwrap();
        assert_eq!(taken.len(), 1);
        let (envelope, message) = taken[0].split_once('\n').unwrap();
        assert!(envelope.contains("bob@example.com") && envelope.contains("hidden@example.com"));
        assert!(!message.contains("hidden@example.com"));
        assert!(message.contains("\n..\nA line"));
    }
    assert_eq!(runtime.block_on(on_server(&server, "Sent", "SEEN")), 1);
    until("showing the copy", &mut || {
        let sent = store.threads(View::All(Role::Sent)).unwrap();
        sent.len() == 1 && sent[0].subject == "One"
    });

    // Refused: it says why, and doesn't try again by itself.
    *mood.lock().unwrap() = Mood::Refuse;
    let id = send("Two");
    until("refusal", &mut || state(id) == Some(OutgoingState::Failed));
    let why = store.outgoing(id).unwrap().unwrap().problem.unwrap();
    assert!(why.contains("no such person"), "{why}");

    // The connection dies at the worst moment: it may have gone, so it must not be repeated.
    *mood.lock().unwrap() = Mood::Vanish;
    let id = send("Three");
    until("doubt", &mut || state(id) == Some(OutgoingState::Unsure));
    *mood.lock().unwrap() = Mood::Accept;
    for _ in 0..3 {
        engine.refresh();
        std::thread::sleep(Duration::from_millis(300));
    }
    assert_eq!(state(id), Some(OutgoingState::Unsure));
    assert_eq!(taken.lock().unwrap().len(), 2, "never sent again unasked");
    assert_eq!(runtime.block_on(on_server(&server, "Sent", "ALL")), 1);
}

#[tokio::test]
async fn emptying_spam_reaches_what_isnt_downloaded() {
    let server = Server::start("empty");
    let mut imap = server.connect().await;
    let store = Mutex::new(Store::in_memory().unwrap());
    imap.command("CREATE Junk").await.unwrap();
    for n in 1..=5 {
        imap.append("Junk", &mail(n, None)).await.unwrap();
    }
    run(&mut imap, &store, 2).await;
    let junk = {
        let s = store.lock().unwrap();
        let folders = s.folders(ANN).unwrap();
        let junk = folders.into_iter().find(|f| f.name == "Junk").unwrap();
        assert!(junk.more);
        // Undone, nothing happens.
        assert_eq!(s.empty(View::Folder(junk.id)).unwrap(), 2);
        s.undo().unwrap();
        assert_eq!(s.threads(View::Folder(junk.id)).unwrap().len(), 2);
        s.empty(View::Folder(junk.id)).unwrap();
        s.release().unwrap();
        junk.id
    };
    // This one comes in too late for you to have seen it.
    server
        .connect()
        .await
        .append("Junk", &mail(6, None))
        .await
        .unwrap();
    let fail = |why| panic!("{why}");
    actions::run(&mut imap, &store, ANN, fail).await.unwrap();
    actions::empty(&mut imap, &store, ANN, junk).await.unwrap();
    assert_eq!(on_server(&server, "Junk", "ALL").await, 1);
    assert_eq!(on_server(&server, "Trash", "ALL").await, 5);
}

#[tokio::test]
async fn a_longer_period_fetches_what_was_left_out() {
    let server = Server::start("period");
    let mut imap = server.connect().await;
    let store = Mutex::new(Store::in_memory().unwrap());
    for n in 1..=5 {
        imap.append("INBOX", &mail(n, None)).await.unwrap();
    }
    run(&mut imap, &store, 2).await;
    let inbox = store.lock().unwrap().folders(ANN).unwrap()[0].clone();
    let mut sync = async |days| {
        let options = Options {
            gmail: false,
            days,
            at_least: 2,
        };
        sync::folder(
            &mut imap,
            &store,
            ANN,
            inbox.id,
            &inbox.name,
            &options,
            |_| (),
            || false,
        )
        .await
        .unwrap()
    };
    // Where a server says that nothing changed, a folder is skipped. This stops that.
    {
        let s = store.lock().unwrap();
        let mut state = s.state(inbox.id).unwrap();
        state.modseq = Some(7);
        s.set_state(inbox.id, state, true).unwrap();
        s.recheck().unwrap();
        assert_eq!(s.state(inbox.id).unwrap().modseq, None);
    }
    let all = chainmail_core::accounts::ALL_DAYS;
    let sync::Outcome::Finished(Some(since)) = sync(all).await else {
        panic!("it should have finished");
    };
    assert_eq!(subjects(&store).len(), 5);
    // It's old mail, so it isn't announced as new.
    let new = store.lock().unwrap().arrived(inbox.id, since).unwrap();
    assert!(new.is_empty());

    // Asking for less removes nothing.
    sync(-2).await;
    assert_eq!(subjects(&store).len(), 5);
}

#[tokio::test]
async fn spam_goes_to_its_folder_and_back() {
    // Servers call it either, and there may be no such folder at first.
    spam_round_trip("spam", None, "Spam").await;
    spam_round_trip("junk", Some("Junk"), "Junk").await;
}

async fn spam_round_trip(name: &str, existing: Option<&str>, folder: &str) {
    let server = Server::start(name);
    let mut imap = server.connect().await;
    if let Some(existing) = existing {
        imap.create(None, existing).await.unwrap();
    }
    let store = Mutex::new(Store::in_memory().unwrap());
    imap.append("INBOX", &mail(1, None)).await.unwrap();
    run(&mut imap, &store, 50).await;
    let fail = |why| panic!("{why}");
    for (from, to, inbox, spam) in [
        (Role::Inbox, Target::Spam, 0, 1),
        (Role::Junk, Target::Inbox, 1, 0),
    ] {
        {
            let s = store.lock().unwrap();
            let thread = s.threads(View::All(from)).unwrap().remove(0).thread;
            assert!(s.move_thread(ANN, &thread, View::All(from), to).unwrap());
            s.release().unwrap();
        }
        actions::run(&mut imap, &store, ANN, fail).await.unwrap();
        assert_eq!(on_server(&server, "INBOX", "ALL").await, inbox);
        assert_eq!(on_server(&server, folder, "ALL").await, spam);
    }
    let folders = store.lock().unwrap().folders(ANN).unwrap();
    assert_eq!(folders.iter().filter(|f| f.role == Role::Junk).count(), 1);
    assert!(existing.is_none() || folders.iter().all(|f| f.name != "Spam"));
}

#[test]
fn the_folder_you_open_comes_before_a_long_download() {
    let server = Server::start("queue");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut other = server.connect().await;
        for n in 1..=190 {
            other.append("INBOX", &mail(n, None)).await.unwrap();
        }
        other.command("CREATE Work").await.unwrap();
        for n in 1001..=1230 {
            other.append("Work", &mail(n, None)).await.unwrap();
        }
    });
    let paths = Paths::new(server.dir.join("config"), server.dir.join("data")).unwrap();
    let store = Store::open(&paths.database()).unwrap();
    // As on the phone, where the folders are known before their mail is.
    let list = [
        ("INBOX".to_owned(), "Inbox".to_owned(), Role::Inbox),
        ("Work".to_owned(), "Work".to_owned(), Role::Other),
    ];
    Store::open(&paths.database())
        .unwrap()
        .set_folders(ANN, &list)
        .unwrap();
    let find = |name: &str| {
        let folders = store.folders(ANN).unwrap();
        folders.into_iter().find(|f| f.name == name).unwrap()
    };
    let (inbox, work) = (find("INBOX").id, find("Work").id);
    assert!(find("Work").pending && !find("Work").more);

    let (mut engine, mut events) = Engine::new(paths.clone()).unwrap();
    // Without a period everything would count as recent, and nothing be left on the server.
    engine = engine.with_days(-2);
    let nowhere = chainmail_core::accounts::Server {
        host: String::new(),
        port: 0,
        security: Security::Tls,
    };
    let account = Account {
        address: ANN.into(),
        login: Login::Password {
            username: ANN.into(),
            imap: nowhere.clone(),
            smtp: nowhere,
        },
        settings: Default::default(),
    };
    let port = server.port;
    engine.start_with(
        account,
        move || async move {
            let stream = TcpStream::connect(("127.0.0.1", port)).await?;
            Imap::login(stream, ANN, &Secret::new("secret")).await
        },
        || async { Err(Error::Disconnected) },
    );
    // Notes the order in which folders make progress, opening Work once the inbox has begun.
    let mut order: Vec<(i64, usize)> = Vec::new();
    let mut follow = |engine: &Engine, until: &dyn Fn() -> bool, opens: bool| {
        let mut opened = !opens;
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !until() {
            assert!(
                std::time::Instant::now() < end,
                "{order:?}\n{}",
                server.log()
            );
            while let Ok(event) = events.try_recv() {
                if let Event::Loading { folder, left, .. } = event {
                    order.push((folder, left));
                    if !opened {
                        engine.open_folder(ANN, work);
                        opened = true;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        while let Ok(event) = events.try_recv() {
            if let Event::Loading { folder, left, .. } = event {
                order.push((folder, left));
            }
        }
        std::mem::take(&mut order)
    };
    let both = || !find("INBOX").pending && !find("Work").pending;
    let order = follow(&engine, &both, true);
    let ends = |id| order.iter().position(|(f, left)| *f == id && *left == 0);
    assert!(order.first().unwrap().0 == inbox);
    assert!(ends(work) < ends(inbox), "{order:?}");
    assert_eq!(store.threads(View::Folder(inbox)).unwrap().len(), 190);
    assert_eq!(store.threads(View::Folder(work)).unwrap().len(), 200);
    assert!(find("Work").more);
    assert_eq!(find("Work").missing, 30);

    // Asking for older mail counts as loading until it has come.
    engine.load_older(ANN, work);
    assert!(find("Work").pending);
    follow(&engine, &|| !find("Work").pending, false);
    assert_eq!(store.threads(View::Folder(work)).unwrap().len(), 230);
    assert!(!find("Work").more && find("Work").missing == 0);
}
