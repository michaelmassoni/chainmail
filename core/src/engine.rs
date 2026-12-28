//! Runs everything that touches the network, away from the interface. Each account has its own
//! worker; the app reads the store and listens for [`Event`]s.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::runtime::Runtime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use crate::accounts::{Account, Login, Paths};
use crate::imap::Imap;
use crate::keyring::{self, Kind};
use crate::store::{Role, Store};
use crate::{Error, Result, Secret, sync};

const CHECK_EVERY: Duration = Duration::from_secs(120);
const OLDER: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The store has something new for this account.
    Changed(String),
    Status(String, Status),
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
    Older(i64),
}

struct Worker {
    commands: UnboundedSender<Command>,
    task: JoinHandle<()>,
}

pub struct Engine {
    runtime: Runtime,
    paths: Paths,
    store: Arc<Mutex<Store>>,
    events: UnboundedSender<Event>,
    workers: HashMap<String, Worker>,
}

impl Engine {
    pub fn new(paths: Paths) -> Result<(Self, UnboundedReceiver<Event>)> {
        let (events, receiver) = unbounded_channel();
        let engine = Self {
            runtime: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?,
            store: Arc::new(Mutex::new(Store::open(&paths.database())?)),
            paths,
            events,
            workers: HashMap::new(),
        };
        Ok((engine, receiver))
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
        let id = account.id();
        self.stop(&id);
        let (commands, receiver) = unbounded_channel();
        let worker = Connection {
            id: id.clone(),
            account,
            paths: self.paths.clone(),
            store: self.store.clone(),
            events: self.events.clone(),
            open: Vec::new(),
        };
        let task = self.runtime.spawn(worker.run(receiver));
        self.workers.insert(id, Worker { commands, task });
    }

    fn stop(&mut self, id: &str) {
        if let Some(worker) = self.workers.remove(id) {
            worker.task.abort();
        }
    }

    /// Stops an account and deletes its local mail and saved sign-in. The server is untouched.
    pub fn remove(&mut self, account: &Account) -> JoinHandle<Result<()>> {
        let (id, store) = (account.id(), self.store.clone());
        let kind = secret_kind(account);
        let stopped = self.workers.remove(&id);
        self.runtime.spawn(async move {
            if let Some(worker) = stopped {
                worker.task.abort();
                // Wait for it to finish, or it could write mail back after the deletion.
                let _ = worker.task.await;
            }
            sync::lock(&store).remove_account(&id)?;
            keyring::forget(&id, kind).await
        })
    }

    pub fn refresh(&self) {
        for worker in self.workers.values() {
            let _ = worker.commands.send(Command::Refresh);
        }
    }

    /// Syncs a folder now, and keeps it fresh from then on.
    pub fn open_folder(&self, account: &str, folder: i64) {
        self.send(account, Command::Open(folder));
    }

    pub fn load_older(&self, account: &str, folder: i64) {
        self.send(account, Command::Older(folder));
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
    crate::smtp::check(&crate::smtp::password(smtp, username, password)?).await
}

struct Connection {
    id: String,
    account: Account,
    paths: Paths,
    store: Arc<Mutex<Store>>,
    events: UnboundedSender<Event>,
    /// Folders the user has looked at, which are kept fresh along with the inbox and sent mail.
    open: Vec<i64>,
}

impl Connection {
    async fn run(mut self, mut commands: UnboundedReceiver<Command>) {
        let mut imap = None;
        let mut failures = 0;
        loop {
            self.report(Status::Syncing);
            let wait = match self.sync(&mut imap).await {
                Ok(()) => {
                    failures = 0;
                    self.report(Status::UpToDate);
                    CHECK_EVERY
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

    fn accept(&mut self, command: Command) {
        let folder = match command {
            Command::Refresh => return,
            Command::Open(folder) => folder,
            Command::Older(folder) => {
                // A failure here just means the button does nothing; the next click tries again.
                let _ = sync::lock(&self.store).want_older(folder, OLDER);
                folder
            }
        };
        self.open.retain(|f| *f != folder);
        self.open.insert(0, folder);
        self.open.truncate(5);
    }

    async fn connect(&self) -> Result<Imap> {
        let secret = keyring::load(&self.id, secret_kind(&self.account))
            .await?
            .ok_or(Error::SignInExpired)?;
        match &self.account.login {
            Login::Google => {
                let client = self
                    .paths
                    .load_google_client()?
                    .ok_or(Error::SignInExpired)?;
                let access = client.refresh(&secret).await?;
                Imap::gmail(&self.account.address, &access.token).await
            }
            Login::Password { username, imap, .. } => Imap::password(imap, username, &secret).await,
        }
    }

    async fn sync(&self, connection: &mut Option<Imap>) -> Result<()> {
        // A server may have closed an idle connection; that deserves one quiet retry.
        if let Some(imap) = connection {
            match self.sync_all(imap).await {
                Err(Error::Network(_) | Error::Disconnected | Error::Imap(_)) => {}
                done => return done,
            }
        }
        *connection = None;
        let imap = connection.insert(self.connect().await?);
        self.sync_all(imap).await
    }

    async fn sync_all(&self, imap: &mut Imap) -> Result<()> {
        // Every time, so folders made or renamed elsewhere show up.
        sync::folders(imap, &self.store, &self.id).await?;
        self.changed();
        let mut folders = sync::lock(&self.store).folders(&self.id)?;
        let rank = |id: i64, role: Role| match (self.open.iter().position(|f| *f == id), role) {
            // What the user is looking at comes first, then the inbox, then sent mail.
            (Some(0), _) => 0,
            (_, Role::Inbox) => 1,
            (Some(n), _) => 1 + n,
            (_, Role::Sent) => 10,
            _ => usize::MAX,
        };
        folders.retain(|f| rank(f.id, f.role) != usize::MAX);
        folders.sort_by_key(|f| rank(f.id, f.role));
        let options = sync::Options::new(self.account.is_google());
        for folder in folders {
            sync::folder(
                imap,
                &self.store,
                &self.id,
                folder.id,
                &folder.name,
                &options,
                || self.changed(),
            )
            .await?;
        }
        self.changed();
        Ok(())
    }

    fn changed(&self) {
        let _ = self.events.send(Event::Changed(self.id.clone()));
    }

    fn report(&self, status: Status) {
        let _ = self.events.send(Event::Status(self.id.clone(), status));
    }
}
