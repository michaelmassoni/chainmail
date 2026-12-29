//! Runs everything that touches the network, away from the interface. Each account has its own
//! worker; the app reads the store and listens for [`Event`]s.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::runtime::Runtime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use crate::accounts::{Account, Login, Paths};
use crate::imap::{Imap, Place, Stream};
use crate::keyring::{self, Kind};
use crate::outbox::Outbox;
use crate::smtp::{self, Mailer};
use crate::store::{Arrival, Filter, Folder, Role, Store};
use crate::sync::Outcome;
use crate::{Error, Result, Secret, actions, sync, unsubscribe};

const CHECK_EVERY: Duration = Duration::from_secs(120);
/// How often to check the other folders while the server is watching the inbox for us.
const CHECK_EVERY_IDLE: Duration = Duration::from_secs(300);
const OLDER: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The store has something new for this account.
    Changed(String),
    Status(String, Status),
    /// How many messages are left to download into one of the account's folders.
    Loading {
        account: String,
        folder: i64,
        left: usize,
    },
    /// The server refused something the user did, and it has been put back.
    Problem(String),
    /// A message has gone, for this account.
    Sent(String),
    /// A message couldn't be sent, or might not have been. The store says which and why.
    NotSent(String),
    /// Unread mail has just arrived in an inbox.
    NewMail(Vec<Arrival>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Syncing,
    UpToDate,
    /// Will try again by itself.
    Offline(String),
    /// Needs the user.
    SignInNeeded,
}

enum Command {
    Refresh,
    Open(i64),
}

struct Worker {
    commands: UnboundedSender<Command>,
    task: JoinHandle<()>,
    send: UnboundedSender<()>,
    outbox: JoinHandle<()>,
}

impl Worker {
    async fn stop(self) {
        for task in [self.task, self.outbox] {
            task.abort();
            let _ = task.await;
        }
    }
}

pub struct Engine {
    runtime: Runtime,
    paths: Paths,
    store: Arc<Mutex<Store>>,
    events: UnboundedSender<Event>,
    workers: HashMap<String, Worker>,
    days: Arc<AtomicI64>,
}

impl Engine {
    pub fn new(paths: Paths) -> Result<(Self, UnboundedReceiver<Event>)> {
        let (events, receiver) = unbounded_channel();
        let store = Store::open(&paths.database())?;
        store.recover()?;
        let engine = Self {
            runtime: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?,
            store: Arc::new(Mutex::new(store)),
            paths,
            events,
            workers: HashMap::new(),
            days: Arc::new(AtomicI64::new(sync::DAYS)),
        };
        // Mail from before search existed. In small steps, so nothing else has to wait long.
        let store = engine.store.clone();
        engine.runtime.spawn(async move {
            let step = || matches!(sync::lock(&store).index(20), Ok(true));
            while step() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        Ok((engine, receiver))
    }

    /// Sets how many days of mail to download. Asking for fewer removes nothing.
    pub fn set_days(&self, days: i64) -> Result<()> {
        if days > self.days.swap(days, Ordering::SeqCst) {
            sync::lock(&self.store).recheck()?;
            self.refresh();
        }
        Ok(())
    }

    /// The same at the start, when it's what was used last time.
    pub fn with_days(self, days: i64) -> Self {
        self.days.store(days, Ordering::SeqCst);
        self
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// Runs one-off network work, such as signing in. The handle can be awaited anywhere.
    pub fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> JoinHandle<T> {
        self.runtime.spawn(work)
    }

    /// Starts syncing an account, replacing any worker it already has.
    pub fn start(&mut self, account: Account) {
        let paths = self.paths.clone();
        let (to, out) = (account.clone(), (account.clone(), paths.clone()));
        self.start_with(
            account,
            move || {
                let (account, paths) = (to.clone(), paths.clone());
                async move { connect(&account, &paths).await }
            },
            move || {
                let (account, paths) = out.clone();
                async move { mailer(&account, &paths).await }
            },
        );
    }

    /// Like [`Engine::start`], with another way to connect. Tests use a server without TLS.
    #[doc(hidden)]
    pub fn start_with<S, F, G>(
        &mut self,
        account: Account,
        connect: impl Fn() -> F + Send + Sync + 'static,
        mailer: impl Fn() -> G + Send + Sync + 'static,
    ) where
        S: Stream + 'static,
        F: Future<Output = Result<Imap<S>>> + Send + 'static,
        G: Future<Output = Result<Mailer>> + Send + 'static,
    {
        let id = account.id();
        self.stop(&id);
        let (commands, receiver) = unbounded_channel();
        let worker = Connection {
            id: id.clone(),
            google: account.is_google(),
            connect,
            store: self.store.clone(),
            events: self.events.clone(),
            open: Vec::new(),
            again: false,
            days: self.days.clone(),
        };
        let task = self.runtime.spawn(worker.run(receiver));
        let outbox = Outbox {
            account: id.clone(),
            files_itself: account.is_google(),
            connect: mailer,
            store: self.store.clone(),
            events: self.events.clone(),
        };
        let (send, wake) = unbounded_channel();
        let sync = commands.clone();
        // Syncing files the copy in Sent, or picks up the one Gmail made.
        let outbox = self.runtime.spawn(outbox.run(wake, move || {
            let _ = sync.send(Command::Refresh);
        }));
        self.workers.insert(
            id,
            Worker {
                commands,
                task,
                send,
                outbox,
            },
        );
    }

    fn stop(&mut self, id: &str) {
        if let Some(worker) = self.workers.remove(id) {
            worker.task.abort();
            worker.outbox.abort();
        }
    }

    /// Stops an account and deletes its local mail and saved sign-in. The server is untouched.
    pub fn remove(&mut self, account: &Account) -> JoinHandle<Result<()>> {
        let (id, store) = (account.id(), self.store.clone());
        let kind = secret_kind(account);
        let stopped = self.workers.remove(&id);
        self.runtime.spawn(async move {
            if let Some(worker) = stopped {
                // Wait for it to finish, or it could write mail back after the deletion.
                worker.stop().await;
            }
            sync::lock(&store).remove_account(&id)?;
            keyring::forget(&id, kind).await
        })
    }

    /// Creates a folder, inside `parent` (a server name) if given.
    /// Returns its id, unless it was created but couldn't be looked up yet.
    pub fn create_folder(
        &self,
        account: &Account,
        parent: Option<String>,
        title: String,
    ) -> JoinHandle<Result<Option<i64>>> {
        let (account, paths) = (account.clone(), self.paths.clone());
        let store = self.store.clone();
        let worker = self.workers.get(&account.id()).map(|w| w.commands.clone());
        // On its own connection, so a long download doesn't hold it up.
        self.runtime.spawn(async move {
            let mut imap = connect(&account, &paths).await?;
            let name = imap.create(parent.as_deref(), &title).await?;
            // It exists by now, so nothing that goes wrong from here on is a failure to create it.
            let id = match sync::folders(&mut imap, &store, &account.id()).await {
                Ok(()) => sync::lock(&store).folders(&account.id()).ok(),
                Err(_) => None,
            }
            .and_then(|all| all.into_iter().find(|f| f.name == name))
            .map(|f| f.id);
            if let Some(worker) = worker {
                let _ = worker.send(Command::Refresh);
            }
            let _ = imap.logout().await;
            Ok(id)
        })
    }

    /// Renames a folder, or moves it somewhere else.
    pub fn rename_folder(
        &self,
        account: &Account,
        name: String,
        place: Place,
        title: String,
    ) -> JoinHandle<Result<()>> {
        let (account, paths) = (account.clone(), self.paths.clone());
        let store = self.store.clone();
        let worker = self.workers.get(&account.id()).map(|w| w.commands.clone());
        self.runtime.spawn(async move {
            let mut imap = connect(&account, &paths).await?;
            let (new, separator) = imap.rename(&name, &place, &title).await?;
            // So its mail doesn't have to be downloaded again.
            sync::lock(&store).rename_folder(&account.id(), &name, &new, &separator)?;
            if let Some(worker) = worker {
                let _ = worker.send(Command::Refresh);
            }
            let _ = imap.logout().await;
            Ok(())
        })
    }

    /// Searches an account on the server. What's found is downloaded, and how many is returned.
    pub fn search(
        &self,
        account: &Account,
        text: String,
        filter: Filter,
    ) -> JoinHandle<Result<usize>> {
        let (account, paths) = (account.clone(), self.paths.clone());
        let (store, events) = (self.store.clone(), self.events.clone());
        self.runtime.spawn(async move {
            let mut imap = connect(&account, &paths).await?;
            let (id, gmail) = (account.id(), account.is_google());
            let found = sync::search(&mut imap, &store, &id, gmail, &text, &filter, || {
                let _ = events.send(Event::Changed(id.clone()));
            })
            .await?;
            let _ = imap.logout().await;
            Ok(found)
        })
    }

    /// Asks a mailing list's website to stop writing: see [`unsubscribe::Way::Ask`].
    pub fn unsubscribe(&self, url: url::Url) -> JoinHandle<Result<()>> {
        self.runtime.spawn(unsubscribe::ask(url))
    }

    /// Moves mail to the trash that a folder has on the server but not here.
    pub fn empty(&self, account: &Account, folder: i64) -> JoinHandle<Result<()>> {
        let (account, paths) = (account.clone(), self.paths.clone());
        let store = self.store.clone();
        let worker = self.workers.get(&account.id()).map(|w| w.commands.clone());
        self.runtime.spawn(async move {
            let mut imap = connect(&account, &paths).await?;
            actions::empty(&mut imap, &store, &account.id(), folder).await?;
            if let Some(worker) = worker {
                let _ = worker.send(Command::Open(folder));
            }
            let _ = imap.logout().await;
            Ok(())
        })
    }

    /// Checks for mail now, and sends any waiting changes.
    pub fn refresh(&self) {
        for worker in self.workers.values() {
            let _ = worker.commands.send(Command::Refresh);
            let _ = worker.send.send(());
        }
    }

    /// The same, unasked. Leaves out accounts that are waiting for the user to sign in, because
    /// repeating a wrong password can lock an account.
    pub fn check(&self, waiting: &[String]) {
        for (id, worker) in &self.workers {
            if !waiting.contains(id) {
                let _ = worker.commands.send(Command::Refresh);
                let _ = worker.send.send(());
            }
        }
    }

    /// Syncs a folder now, and keeps it fresh from then on.
    pub fn open_folder(&self, account: &str, folder: i64) {
        self.send(account, Command::Open(folder));
    }

    pub fn load_older(&self, account: &str, folder: i64) {
        // A failure here just means nothing happens; the next try asks again.
        let store = sync::lock(&self.store);
        if store.state(folder).is_ok_and(|s| s.exists.is_some()) {
            let _ = store.want_older(folder, OLDER);
        }
        drop(store);
        self.send(account, Command::Open(folder));
    }

    fn send(&self, account: &str, command: Command) {
        if let Some(worker) = self.workers.get(account) {
            let _ = worker.commands.send(command);
        }
    }
}

pub fn secret_kind(account: &Account) -> Kind {
    match account.login {
        Login::Google => Kind::GoogleRefreshToken,
        Login::Password { .. } => Kind::Password,
    }
}

/// Signs in to both of an account's servers, to check the details before saving them.
pub async fn check_password(account: &Account, password: &Secret) -> Result<()> {
    let Login::Password {
        username,
        imap,
        smtp,
    } = &account.login
    else {
        return Ok(());
    };
    Imap::password(imap, username, password)
        .await?
        .logout()
        .await?;
    smtp::check(&smtp::password(smtp, username, password)?).await
}

async fn saved_secret(account: &Account) -> Result<Secret> {
    keyring::load(&account.id(), secret_kind(account))
        .await?
        .ok_or(Error::SignInExpired)
}

async fn google_token(
    account: &Account,
    paths: &Paths,
    rejected: Option<&Secret>,
) -> Result<Secret> {
    if let Some(token) = keyring::google_token(&account.address, rejected).await {
        return token;
    }
    let secret = saved_secret(account).await?;
    let client = paths.load_google_client()?.ok_or(Error::SignInExpired)?;
    Ok(client.refresh(&secret).await?.token)
}

async fn connect(account: &Account, paths: &Paths) -> Result<Imap> {
    match &account.login {
        Login::Google => {
            let token = google_token(account, paths, None).await?;
            match Imap::gmail(&account.address, &token).await {
                // Android hands out saved tokens, which can have stopped working early.
                Err(Error::AuthRejected(_)) if keyring::has_vault() => {
                    let token = google_token(account, paths, Some(&token)).await?;
                    Imap::gmail(&account.address, &token).await
                }
                done => done,
            }
        }
        Login::Password { username, imap, .. } => {
            Imap::password(imap, username, &saved_secret(account).await?).await
        }
    }
}

/// Signs in to the outgoing server.
async fn mailer(account: &Account, paths: &Paths) -> Result<Mailer> {
    let mailer = match &account.login {
        Login::Google => {
            let token = google_token(account, paths, None).await?;
            let mailer = smtp::gmail(&account.address, &token)?;
            match smtp::check(&mailer).await {
                // As above. Nothing has been handed over yet, so this can't send twice.
                Err(Error::AuthRejected(_)) if keyring::has_vault() => {
                    let token = google_token(account, paths, Some(&token)).await?;
                    smtp::gmail(&account.address, &token)?
                }
                done => return done.map(|()| mailer),
            }
        }
        Login::Password { username, smtp, .. } => {
            smtp::password(smtp, username, &saved_secret(account).await?)?
        }
    };
    smtp::check(&mailer).await?;
    Ok(mailer)
}

/// What to do after waiting for news.
enum Watch {
    SyncNow,
    /// The server can't tell us, so check again in a while.
    Wait,
    /// The account was removed or the app is closing.
    Closed,
}

struct Connection<C> {
    id: String,
    google: bool,
    /// Makes a new connection to the server, already signed in.
    connect: C,
    store: Arc<Mutex<Store>>,
    events: UnboundedSender<Event>,
    /// Folders the user has looked at, which are kept fresh along with the inbox and sent mail.
    open: Vec<i64>,
    /// A refresh was asked for during a sync, so another has to follow.
    again: bool,
    days: Arc<AtomicI64>,
}

impl<S, F, C> Connection<C>
where
    S: Stream + 'static,
    F: Future<Output = Result<Imap<S>>> + Send,
    C: Fn() -> F + Send + Sync,
{
    async fn run(mut self, mut commands: UnboundedReceiver<Command>) {
        let mut imap = None;
        let mut failures = 0;
        loop {
            self.report(Status::Syncing);
            let wait = match self.sync(&mut imap, &mut commands).await {
                Ok(()) if std::mem::take(&mut self.again) => {
                    failures = 0;
                    Duration::ZERO
                }
                Ok(()) => {
                    failures = 0;
                    self.report(Status::UpToDate);
                    match self.watch(&mut imap, &mut commands).await {
                        Watch::Closed => return,
                        Watch::SyncNow => Duration::ZERO,
                        Watch::Wait => CHECK_EVERY,
                    }
                }
                Err(error) => {
                    imap = None;
                    if matches!(error, Error::SignInExpired | Error::AuthRejected(_)) {
                        self.report(Status::SignInNeeded);
                        // Repeating a wrong password can lock an account, so wait to be asked.
                        Duration::MAX
                    } else {
                        self.report(Status::Offline(error.to_string()));
                        failures += 1;
                        Duration::from_secs(5 << failures.min(6))
                    }
                }
            };
            let command = tokio::time::timeout(wait, commands.recv()).await;
            match command {
                Ok(None) => return,
                Ok(Some(command)) => self.accept(command),
                Err(_) => {}
            }
            // Handle anything else that queued up in the same pass.
            while let Ok(command) = commands.try_recv() {
                self.accept(command);
            }
        }
    }

    /// Has the server say when something happens in the inbox, so new mail arrives at once.
    async fn watch(
        &mut self,
        connection: &mut Option<Imap<S>>,
        commands: &mut UnboundedReceiver<Command>,
    ) -> Watch {
        let Some(mut imap) = connection.take() else {
            return Watch::Wait;
        };
        let folders = sync::lock(&self.store).folders(&self.id);
        let inbox = folders
            .unwrap_or_default()
            .into_iter()
            .find(|f| f.role == Role::Inbox);
        let Some(inbox) = inbox else {
            return Watch::Wait;
        };
        let state = sync::lock(&self.store).state(inbox.id);
        let (Ok(true), Ok(state)) = (imap.has("IDLE").await, state) else {
            return Watch::Wait;
        };
        let started = Instant::now();
        let (command, result) = imap
            .idle(&inbox.name, state, CHECK_EVERY_IDLE, commands.recv())
            .await;
        let failed = result.is_err();
        *connection = result.ok();
        match command {
            Some(None) => Watch::Closed,
            Some(Some(command)) => {
                self.accept(command);
                Watch::SyncNow
            }
            // A server that always refuses mustn't be asked in a tight loop.
            None if failed && started.elapsed() < Duration::from_secs(15) => Watch::Wait,
            None => Watch::SyncNow,
        }
    }

    fn accept(&mut self, command: Command) {
        let Command::Open(folder) = command else {
            return;
        };
        self.open.retain(|f| *f != folder);
        self.open.insert(0, folder);
        self.open.truncate(5);
    }

    async fn sync(
        &mut self,
        connection: &mut Option<Imap<S>>,
        commands: &mut UnboundedReceiver<Command>,
    ) -> Result<()> {
        // A server may have closed an idle connection; that deserves one quiet retry.
        if let Some(imap) = connection {
            match self.sync_all(imap, commands).await {
                Err(Error::Network(_) | Error::Disconnected | Error::Imap(_)) => {}
                done => return done,
            }
        }
        *connection = None;
        let imap = connection.insert((self.connect)().await?);
        self.sync_all(imap, commands).await
    }

    /// Where a folder comes in line, or nothing if it isn't kept fresh.
    fn rank(&self, folder: &Folder) -> Option<usize> {
        let opened = self.open.iter().position(|f| *f == folder.id);
        match (opened, folder.role) {
            // What the user is looking at comes first, then the inbox, then sent mail.
            (Some(0), _) => Some(0),
            (_, Role::Inbox) => Some(1),
            (Some(n), _) => Some(1 + n),
            (_, Role::Sent) => Some(10),
            _ => None,
        }
    }

    async fn sync_all(
        &mut self,
        imap: &mut Imap<S>,
        commands: &mut UnboundedReceiver<Command>,
    ) -> Result<()> {
        self.act(imap).await?;
        // Every time, so folders made or renamed elsewhere show up.
        sync::folders(imap, &self.store, &self.id).await?;
        self.changed();
        let folders = sync::lock(&self.store).folders(&self.id)?;
        let mut done = Vec::new();
        loop {
            // A folder that's opened meanwhile mustn't wait for all the others.
            while let Ok(command) = commands.try_recv() {
                match command {
                    Command::Refresh => self.again = true,
                    Command::Open(id) => done.retain(|d| *d != id),
                }
                self.accept(command);
            }
            let waiting = folders.iter().filter(|f| !done.contains(&f.id));
            let next = waiting
                .filter_map(|f| Some((self.rank(f)?, f)))
                .min_by_key(|(rank, _)| *rank);
            let Some((_, folder)) = next else {
                break;
            };
            let days = self.days.load(Ordering::SeqCst);
            let options = sync::Options::new(self.google, days);
            // A first download can take minutes, and your changes shouldn't wait for all of it.
            self.act(imap).await?;
            let outcome = sync::folder(
                imap,
                &self.store,
                &self.id,
                folder.id,
                &folder.name,
                &options,
                |left| {
                    if let Some(left) = left {
                        let _ = self.events.send(Event::Loading {
                            account: self.id.clone(),
                            folder: folder.id,
                            left,
                        });
                    }
                    self.changed();
                },
                || !commands.is_empty(),
            )
            .await?;
            let Outcome::Finished(since) = outcome else {
                continue;
            };
            done.push(folder.id);
            if self.days.load(Ordering::SeqCst) > days {
                // More was asked for meanwhile, so this folder isn't finished after all.
                sync::lock(&self.store).recheck()?;
            }
            if folder.role == Role::Inbox
                && let Some(since) = since
            {
                let new = sync::lock(&self.store).arrived(folder.id, since)?;
                if !new.is_empty() {
                    let _ = self.events.send(Event::NewMail(new));
                }
            }
        }
        self.changed();
        Ok(())
    }

    async fn act(&self, imap: &mut Imap<S>) -> Result<()> {
        let problem = |why| {
            let _ = self.events.send(Event::Problem(why));
        };
        actions::run(imap, &self.store, &self.id, problem).await?;
        actions::file_sent(imap, &self.store, &self.id, problem).await
    }

    fn changed(&self) {
        let _ = self.events.send(Event::Changed(self.id.clone()));
    }

    fn report(&self, status: Status) {
        let _ = self.events.send(Event::Status(self.id.clone(), status));
    }
}
