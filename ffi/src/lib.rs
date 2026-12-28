//! What the Android app sees of `satchel-core`. Everything here may block, so the app never calls
//! it from its main thread.

#[cfg(target_os = "android")]
mod android;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use satchel_core::accounts::{Account, Login, Paths, Security, Server, Settings};
use satchel_core::engine::{self, Engine, Event};
use satchel_core::imap::Imap;
use satchel_core::keyring::{self, Kind, Vault};
use satchel_core::store::{Role, Store, View};
use satchel_core::{Error, Secret, autoconfig};

uniffi::setup_scaffolding!();

/// Its message is ready to show.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum Problem {
    #[error("{0}")]
    Failed(String),
}

impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        Self::Failed(e.to_string())
    }
}

type Result<T, E = Problem> = std::result::Result<T, E>;

/// Why the app couldn't give a secret or a token.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum Unavailable {
    /// Only the user can fix it, by signing in.
    #[error("sign in again")]
    SignInNeeded,
    /// Worth trying again later.
    #[error("{reason}")]
    Later { reason: String },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for Unavailable {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Later { reason: e.reason }
    }
}

impl From<Unavailable> for Error {
    fn from(e: Unavailable) -> Self {
        match e {
            Unavailable::SignInNeeded => Error::SignInExpired,
            Unavailable::Later { reason } => Error::Vault(reason),
        }
    }
}

/// Secrets, kept by the app with a key that never leaves Android's Keystore.
#[uniffi::export(with_foreign)]
pub trait Secrets: Send + Sync {
    fn save(&self, key: String, secret: String) -> Result<(), Unavailable>;
    fn load(&self, key: String) -> Result<Option<String>, Unavailable>;
    fn forget(&self, key: String) -> Result<(), Unavailable>;
    /// An access token from Google Play services, but not the `rejected` one.
    fn google_token(
        &self,
        address: String,
        rejected: Option<String>,
    ) -> Result<String, Unavailable>;
}

struct AppVault(Arc<dyn Secrets>);

fn key(address: &str, kind: Kind) -> String {
    format!("{} {}", kind.id(), address.to_lowercase())
}

impl Vault for AppVault {
    fn save(&self, address: &str, kind: Kind, secret: &Secret) -> satchel_core::Result<()> {
        Ok(self.0.save(key(address, kind), secret.expose().into())?)
    }

    fn load(&self, address: &str, kind: Kind) -> satchel_core::Result<Option<Secret>> {
        Ok(self.0.load(key(address, kind))?.map(Secret::new))
    }

    fn forget(&self, address: &str, kind: Kind) -> satchel_core::Result<()> {
        Ok(self.0.forget(key(address, kind))?)
    }

    fn google_token(
        &self,
        address: &str,
        rejected: Option<&Secret>,
    ) -> satchel_core::Result<Secret> {
        let rejected = rejected.map(|s| s.expose().to_owned());
        Ok(Secret::new(self.0.google_token(address.into(), rejected)?))
    }
}

#[derive(Clone, Debug, uniffi::Enum)]
pub enum Status {
    Syncing,
    UpToDate,
    Offline { why: String },
    SignInNeeded,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Arrival {
    pub account: String,
    pub thread: String,
    pub from: String,
    pub subject: String,
    pub preview: String,
    /// In seconds.
    pub date: i64,
}

/// Told what happens, one call at a time, on a thread of its own.
#[uniffi::export(with_foreign)]
pub trait Listener: Send + Sync {
    fn changed(&self, account: String);
    fn status(&self, account: String, status: Status);
    fn new_mail(&self, mail: Vec<Arrival>);
    fn problem(&self, message: String);
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct AccountInfo {
    pub address: String,
    pub google: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Servers {
    pub username: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    /// Otherwise STARTTLS. There is no unencrypted option.
    pub smtp_tls: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Row {
    pub account: String,
    pub thread: String,
    pub from: String,
    pub subject: String,
    pub preview: String,
    pub date: i64,
    pub unread: bool,
}

/// Looks up the mail servers for an address. They're only suggestions, to be shown to the user
/// before a password is sent.
#[uniffi::export]
pub fn find_servers(address: String) -> Result<Option<Servers>> {
    let found = in_background(async move { autoconfig::find(&address).await })?;
    Ok(found.map(|f| Servers {
        username: f.username,
        imap_host: f.imap.host,
        imap_port: f.imap.port,
        smtp_host: f.smtp.host,
        smtp_port: f.smtp.port,
        smtp_tls: f.smtp.security == Security::Tls,
    }))
}

/// For the little that happens before there's an engine to run it.
fn in_background<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Problem::Failed(e.to_string()))?;
    Ok(runtime.block_on(work))
}

#[derive(uniffi::Object)]
pub struct Satchel {
    paths: Paths,
    engine: Mutex<Engine>,
    /// The interface's own connection, so it never waits for a sync.
    store: Mutex<Store>,
    accounts: Mutex<Vec<Account>>,
    /// Accounts the user has to sign in to again.
    waiting: Arc<Mutex<Vec<String>>>,
}

#[uniffi::export]
impl Satchel {
    /// Opens the mail kept in `folder` and starts syncing every account.
    #[uniffi::constructor]
    pub fn new(
        folder: String,
        secrets: Arc<dyn Secrets>,
        listener: Arc<dyn Listener>,
    ) -> Result<Arc<Self>> {
        keyring::use_vault(Box::new(AppVault(secrets)));
        let folder = std::path::PathBuf::from(folder);
        let paths = Paths::new(folder.join("config"), folder.join("data"))?;
        let (engine, mut events) = Engine::new(paths.clone())?;
        let mut engine = engine.with_days(paths.load_preferences().days);
        let accounts = paths.load_accounts()?;
        let waiting = Arc::new(Mutex::new(Vec::new()));
        let noted = waiting.clone();
        std::thread::spawn(move || {
            while let Some(event) = events.blocking_recv() {
                if let Event::Status(account, status) = &event {
                    let mut noted = lock(&noted);
                    noted.retain(|a| a != account);
                    if *status == engine::Status::SignInNeeded {
                        noted.push(account.clone());
                    }
                }
                tell(listener.as_ref(), event);
            }
        });
        for account in &accounts {
            engine.start(account.clone());
        }
        Ok(Arc::new(Self {
            store: Mutex::new(Store::open(&paths.database())?),
            paths,
            engine: Mutex::new(engine),
            accounts: Mutex::new(accounts),
            waiting,
        }))
    }

    pub fn accounts(&self) -> Vec<AccountInfo> {
        let info = |a: &Account| AccountInfo {
            address: a.address.clone(),
            google: a.is_google(),
        };
        lock(&self.accounts).iter().map(info).collect()
    }

    /// Adds a Google account, once the user has given access to it, or starts it again.
    pub fn add_google(&self, address: String) -> Result<()> {
        let account = Account {
            address,
            login: Login::Google,
            settings: Settings::default(),
        };
        let who = account.address.clone();
        let check = lock(&self.engine).spawn(async move {
            let token = keyring::google_token(&who, None)
                .await
                .ok_or(Error::SignInExpired)??;
            Imap::gmail(&who, &token).await?.logout().await
        });
        wait(check)?;
        self.add(account)
    }

    /// Checks the password with both servers, then saves it.
    pub fn add_password(&self, address: String, password: String, servers: Servers) -> Result<()> {
        let account = Account {
            address,
            login: Login::Password {
                username: servers.username,
                imap: Server {
                    host: servers.imap_host,
                    port: servers.imap_port,
                    security: Security::Tls,
                },
                smtp: Server {
                    host: servers.smtp_host,
                    port: servers.smtp_port,
                    security: if servers.smtp_tls {
                        Security::Tls
                    } else {
                        Security::StartTls
                    },
                },
            },
            settings: Settings::default(),
        };
        let (check, secret) = (account.clone(), Secret::new(password));
        let saved = lock(&self.engine).spawn(async move {
            engine::check_password(&check, &secret).await?;
            keyring::save(&check.id(), Kind::Password, &secret).await
        });
        wait(saved)?;
        self.add(account)
    }

    /// Removes an account and its mail from this device. The server is untouched.
    pub fn remove(&self, address: String) -> Result<()> {
        let mut accounts = lock(&self.accounts);
        let Some(at) = accounts.iter().position(|a| a.address == address) else {
            return Ok(());
        };
        let account = accounts.remove(at);
        self.paths.save_accounts(&accounts)?;
        drop(accounts);
        let removed = lock(&self.engine).remove(&account);
        wait(removed)
    }

    /// Checks for mail without having been asked to, such as when the network comes back.
    pub fn check(&self) {
        let waiting = lock(&self.waiting).clone();
        lock(&self.engine).check(&waiting);
    }

    /// Checks for mail now.
    pub fn refresh(&self) {
        lock(&self.engine).refresh();
    }

    /// The newest conversations in every inbox.
    pub fn inbox(&self, most: u32) -> Result<Vec<Row>> {
        let threads = lock(&self.store).threads(View::All(Role::Inbox))?;
        let row = |t: satchel_core::store::Thread| Row {
            account: t.account,
            thread: t.thread,
            from: t.from_name,
            subject: t.subject,
            preview: t.preview,
            date: t.date,
            unread: t.unread,
        };
        Ok(threads.into_iter().take(most as usize).map(row).collect())
    }
}

impl Satchel {
    fn add(&self, account: Account) -> Result<()> {
        let mut accounts = lock(&self.accounts);
        match accounts.iter_mut().find(|a| a.id() == account.id()) {
            // Signing in again keeps the rest.
            Some(old) => old.login = account.login.clone(),
            None => accounts.push(account.clone()),
        }
        self.paths.save_accounts(&accounts)?;
        lock(&self.engine).start(account);
        Ok(())
    }
}

fn wait<T, H>(work: H) -> Result<T>
where
    H: Future<Output = Result<satchel_core::Result<T>, tokio::task::JoinError>>,
{
    match pollster::block_on(work) {
        Ok(done) => Ok(done?),
        Err(e) => Err(Problem::Failed(e.to_string())),
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn tell(listener: &dyn Listener, event: Event) {
    match event {
        Event::Changed(account) | Event::Sent(account) | Event::NotSent(account) => {
            listener.changed(account)
        }
        Event::Status(account, status) => listener.status(
            account,
            match status {
                engine::Status::Syncing => Status::Syncing,
                engine::Status::UpToDate => Status::UpToDate,
                engine::Status::Offline(why) => Status::Offline { why },
                engine::Status::SignInNeeded => Status::SignInNeeded,
            },
        ),
        Event::Problem(message) => listener.problem(message),
        Event::NewMail(mail) => listener.new_mail(
            mail.into_iter()
                .map(|m| Arrival {
                    account: m.account,
                    thread: m.thread,
                    from: m.from_name,
                    subject: m.subject,
                    preview: m.preview,
                    date: m.date,
                })
                .collect(),
        ),
    }
}
