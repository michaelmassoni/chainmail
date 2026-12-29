//! What the Android app sees of `satchel-core`. Everything here may block, so the app never calls
//! it from its main thread.

#[cfg(target_os = "android")]
mod android;
mod search;
mod writing;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use satchel_core::accounts::{
    ALL_DAYS, Account, COLOURS, Login, Paths, Preferences, Security, Server, Settings,
    is_public_domain,
};
use satchel_core::compose;
use satchel_core::engine::{self, Engine, Event};
use satchel_core::imap::{self, Imap};
use satchel_core::keyring::{self, Kind as SecretKind, Vault};
use satchel_core::store::{Role, Store, Target, View};
use satchel_core::sync::DAYS;
use satchel_core::unsubscribe::{self, Way};
use satchel_core::{Error, Secret, autoconfig, message};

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

fn key(address: &str, kind: SecretKind) -> String {
    format!("{} {}", kind.id(), address.to_lowercase())
}

impl Vault for AppVault {
    fn save(&self, address: &str, kind: SecretKind, secret: &Secret) -> satchel_core::Result<()> {
        Ok(self.0.save(key(address, kind), secret.expose().into())?)
    }

    fn load(&self, address: &str, kind: SecretKind) -> satchel_core::Result<Option<Secret>> {
        Ok(self.0.load(key(address, kind))?.map(Secret::new))
    }

    fn forget(&self, address: &str, kind: SecretKind) -> satchel_core::Result<()> {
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
    /// The first lines of what it says.
    pub opening: String,
    /// In seconds.
    pub date: i64,
}

/// Told what happens, one call at a time, on a thread of its own.
#[uniffi::export(with_foreign)]
pub trait Listener: Send + Sync {
    fn changed(&self, account: String);
    fn status(&self, account: String, status: Status);
    /// How many messages are left to download into a folder.
    fn loading(&self, folder: i64, left: u32);
    fn new_mail(&self, mail: Vec<Arrival>);
    fn sent(&self, account: String);
    /// A message is waiting in `unsent` with what went wrong.
    fn not_sent(&self, account: String);
    fn problem(&self, message: String);
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct AccountInfo {
    pub address: String,
    pub google: bool,
    /// Your name, as others see it.
    pub name: String,
    pub signature: String,
    /// Mail can be sent from any address at its domain.
    pub any_address: bool,
    /// Which of `colours()`.
    pub colour: u32,
}

/// The choices for how many days of mail to download. The last is all of it.
#[uniffi::export]
pub fn day_choices() -> Vec<i64> {
    vec![30, DAYS, 365, ALL_DAYS]
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Colour {
    pub name: String,
    /// Red, green and blue.
    pub rgb: u32,
}

/// What an account's colour can be.
#[uniffi::export]
pub fn colours() -> Vec<Colour> {
    let colour = |(name, rgb): &(&str, u32)| Colour {
        name: (*name).to_owned(),
        rgb: *rgb,
    };
    COLOURS.iter().map(colour).collect()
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Kind {
    Inbox,
    Drafts,
    Sent,
    Archive,
    Spam,
    Trash,
    Other,
}

const KINDS: [(Kind, Role); 7] = [
    (Kind::Inbox, Role::Inbox),
    (Kind::Drafts, Role::Drafts),
    (Kind::Sent, Role::Sent),
    (Kind::Archive, Role::Archive),
    (Kind::Spam, Role::Junk),
    (Kind::Trash, Role::Trash),
    (Kind::Other, Role::Other),
];

fn kind_of(role: Role) -> Kind {
    KINDS
        .iter()
        .find(|(_, r)| *r == role)
        .expect("all listed")
        .0
}

fn role_of(kind: Kind) -> Role {
    KINDS
        .iter()
        .find(|(k, _)| *k == kind)
        .expect("all listed")
        .1
}

/// What the list shows: one folder, or one kind of folder across every account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Place {
    All { kind: Kind },
    Folder { id: i64 },
}

impl From<Place> for View {
    fn from(place: Place) -> Self {
        match place {
            Place::All { kind } => View::All(role_of(kind)),
            Place::Folder { id } => View::Folder(id),
        }
    }
}

fn folder(f: satchel_core::store::Folder) -> Folder {
    Folder {
        id: f.id,
        account: f.account,
        title: f.title,
        depth: f.depth,
        kind: kind_of(f.role),
        unread: f.unread,
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Folder {
    pub id: i64,
    pub account: String,
    pub title: String,
    /// How far to indent it.
    pub depth: u32,
    pub kind: Kind,
    pub unread: u32,
}

/// Something that takes a conversation out of the place it's in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Action {
    Archive,
    Delete,
    Spam,
    NotSpam,
    Move { folder: i64 },
}

/// A conversation, and where it's to be taken from.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Chosen {
    pub account: String,
    pub thread: String,
    pub place: Place,
}

/// Something that was done, and can be undone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Acted {
    /// For `undo` and `settle`.
    pub number: u64,
    /// How many conversations it was done to.
    pub count: u32,
}

/// Which actions make sense in a kind of folder. Moving always does.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Allowed {
    pub archive: bool,
    pub delete: bool,
    pub spam: bool,
    pub not_spam: bool,
}

#[uniffi::export]
pub fn allowed(kind: Kind) -> Allowed {
    let role = role_of(kind);
    Allowed {
        archive: role.can_archive(),
        delete: role.can_delete(),
        spam: role.can_be_spam(),
        not_spam: role == Role::Junk,
    }
}

/// A conversation in the list.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Conversation {
    pub account: String,
    pub thread: String,
    pub from: String,
    pub recipients: String,
    pub subject: String,
    pub preview: String,
    pub date: i64,
    pub unread: bool,
    pub has_attachments: bool,
    pub count: u32,
    pub starred: bool,
}

fn conversation(t: satchel_core::store::Thread) -> Conversation {
    Conversation {
        account: t.account,
        thread: t.thread,
        from: t.from_name,
        recipients: t.recipients,
        subject: t.subject,
        preview: t.preview,
        date: t.date,
        unread: t.unread,
        has_attachments: t.has_attachments,
        count: t.count,
        starred: t.starred,
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Listing {
    pub conversations: Vec<Conversation>,
    /// There is more here. Ask for a longer list.
    pub more: bool,
    /// Messages that are only on the server, as of the last check. `load_older` fetches some.
    pub missing: u32,
    /// Folders of this place whose mail is still to come, whether or not it's coming right now.
    pub pending: Vec<Folder>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Message {
    pub id: i64,
    pub date: i64,
    pub from: String,
    pub address: String,
    pub recipients: String,
    pub preview: String,
    pub unread: bool,
    pub starred: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Piece {
    pub text: String,
    pub quoted: bool,
    pub link: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Attachment {
    pub index: u32,
    pub name: String,
    /// Its type, as claimed by the sender.
    pub kind: String,
    pub size: u64,
}

/// How to leave the mailing list a message came from.
#[derive(Clone, Debug, uniffi::Enum)]
pub enum Unsubscribe {
    /// `Satchel::unsubscribe` asks this site. Check with the user first.
    Ask { site: String },
    /// A page to open in the browser.
    Page { link: String },
    /// `Satchel::unsubscribe_letter` starts a message to send.
    Write,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Body {
    /// Empty if there is a page.
    pub text: Vec<Piece>,
    /// Formatted mail, ready for a web view. Its own policy forbids everything but images.
    pub page: Option<String>,
    /// The page has remote images.
    pub remote: bool,
    /// And may load them, because of who sent it.
    pub allowed: bool,
    /// Who could be allowed from now on: the address, and everyone at its domain if that means
    /// something. Pass one to `trust_images`.
    pub trust: Vec<String>,
    pub attachments: Vec<Attachment>,
    /// Replying to everyone would reach more people than replying.
    pub everyone: bool,
    pub unsubscribe: Option<Unsubscribe>,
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

/// The latest action, which may still be undone.
#[derive(Default)]
struct Latest {
    number: u64,
    /// It was sending this message.
    letter: Option<i64>,
    /// Spam folders with older mail on the server, to empty when that can't be undone any more.
    emptying: Vec<(String, i64)>,
}

impl Latest {
    fn next(&mut self, letter: Option<i64>) -> u64 {
        self.number += 1;
        self.letter = letter;
        self.emptying.clear();
        self.number
    }
}

#[derive(uniffi::Object)]
pub struct Satchel {
    paths: Paths,
    engine: Mutex<Engine>,
    /// The interface's own connection, so it never waits for a sync.
    store: Mutex<Store>,
    accounts: Mutex<Vec<Account>>,
    preferences: Mutex<Preferences>,
    /// Kept locked while something is done, undone or settled.
    latest: Mutex<Latest>,
    listener: Arc<dyn Listener>,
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
        let preferences = paths.load_preferences();
        let mut engine = engine.with_days(preferences.days);
        let accounts = paths.load_accounts()?;
        let waiting = Arc::new(Mutex::new(Vec::new()));
        let noted = waiting.clone();
        let told = listener.clone();
        std::thread::spawn(move || {
            while let Some(event) = events.blocking_recv() {
                if let Event::Status(account, status) = &event {
                    let mut noted = lock(&noted);
                    noted.retain(|a| a != account);
                    if *status == engine::Status::SignInNeeded {
                        noted.push(account.clone());
                    }
                }
                tell(told.as_ref(), event);
            }
        });
        for account in &accounts {
            engine.start(account.clone());
        }
        let this = Arc::new(Self {
            store: Mutex::new(Store::open(&paths.database())?),
            paths,
            engine: Mutex::new(engine),
            accounts: Mutex::new(accounts),
            preferences: Mutex::new(preferences),
            latest: Mutex::default(),
            listener,
            waiting,
        });
        this.forget_blanks()?;
        Ok(this)
    }

    pub fn accounts(&self) -> Vec<AccountInfo> {
        let info = |(n, a): (usize, &Account)| AccountInfo {
            address: a.address.clone(),
            google: a.is_google(),
            name: a.settings.name.clone(),
            signature: a.settings.signature.clone(),
            any_address: a.settings.any_address,
            colour: a.settings.colour(n) as u32,
        };
        lock(&self.accounts).iter().enumerate().map(info).collect()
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
            keyring::save(&check.id(), SecretKind::Password, &secret).await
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

    /// Changes how mail from an account looks to others.
    pub fn set_account(
        &self,
        address: String,
        name: String,
        signature: String,
        any_address: bool,
        colour: u32,
    ) -> Result<()> {
        let mut accounts = lock(&self.accounts);
        let mut all = accounts.iter_mut().enumerate();
        if let Some((n, account)) = all.find(|(_, a)| a.address == address) {
            let same = account.settings.colour(n) == colour as usize;
            let name_of = |c: &(&str, u32)| c.0.to_owned();
            account.settings = Settings {
                name: name.trim().to_owned(),
                signature: signature.trim_end().to_owned(),
                any_address,
                colour: if same {
                    account.settings.colour.take()
                } else {
                    COLOURS.get(colour as usize).map(name_of)
                },
            };
            self.paths.save_accounts(&accounts)?;
        }
        Ok(())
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

    /// Which kinds of folder to also show as one list for every account.
    pub fn combined(&self) -> Vec<Kind> {
        let accounts = lock(&self.accounts).len();
        let preferences = lock(&self.preferences);
        preferences
            .combined(accounts)
            .iter()
            .map(|r| kind_of(*r))
            .collect()
    }

    /// The same as chosen in the settings, even while there's only one account.
    pub fn combined_choices(&self) -> Vec<Kind> {
        let preferences = lock(&self.preferences);
        let chosen = preferences.combined_folders.iter();
        chosen.map(|r| kind_of(*r)).collect()
    }

    pub fn combine(&self, kind: Kind, on: bool) -> Result<()> {
        let mut preferences = lock(&self.preferences);
        preferences.combine(role_of(kind), on);
        Ok(self.paths.save_preferences(&preferences)?)
    }

    /// How many days of mail are downloaded.
    pub fn days(&self) -> i64 {
        lock(&self.preferences).days
    }

    /// Choosing more fetches it. Choosing less removes nothing.
    pub fn set_days(&self, days: i64) -> Result<()> {
        {
            let mut preferences = lock(&self.preferences);
            preferences.days = days;
            self.paths.save_preferences(&preferences)?;
        }
        Ok(lock(&self.engine).set_days(days)?)
    }

    pub fn folders(&self) -> Result<Vec<Folder>> {
        let accounts: Vec<String> = lock(&self.accounts).iter().map(Account::id).collect();
        let store = lock(&self.store);
        let mut all = Vec::new();
        for account in accounts {
            all.extend(store.folders(&account)?.into_iter().map(folder));
        }
        Ok(all)
    }

    /// Keeps a place fresh from now on, starting with a check.
    pub fn open(&self, place: Place) -> Result<()> {
        for f in self.within(place)? {
            lock(&self.engine).open_folder(&f.account, f.id);
        }
        Ok(())
    }

    /// The newest conversations in a place.
    pub fn list(&self, place: Place, most: u32) -> Result<Listing> {
        let threads = lock(&self.store).threads(place.into())?;
        let more = threads.len() > most as usize;
        let folders = self.within(place)?;
        let missing = folders.iter().filter(|f| f.more).map(|f| f.missing).sum();
        let pending = folders.into_iter().filter(|f| f.pending);
        let pending = pending.map(folder).collect();
        Ok(Listing {
            conversations: threads
                .into_iter()
                .take(most as usize)
                .map(conversation)
                .collect(),
            more,
            missing,
            pending,
        })
    }

    /// Asks the servers for older mail.
    pub fn load_older(&self, place: Place) -> Result<()> {
        for f in self.within(place)?.into_iter().filter(|f| f.more) {
            lock(&self.engine).load_older(&f.account, f.id);
        }
        Ok(())
    }

    /// A conversation's messages, oldest first.
    pub fn messages(&self, account: String, thread: String, place: Place) -> Result<Vec<Message>> {
        let list = lock(&self.store).thread(&account, &thread, place.into())?;
        let message = |m: satchel_core::store::StoredMessage| Message {
            id: m.id,
            date: m.date,
            from: m.from_name,
            address: m.from_address,
            recipients: m.recipients,
            preview: m.preview,
            unread: !m.seen,
            starred: m.starred,
        };
        Ok(list.into_iter().map(message).collect())
    }

    /// What a message says. Remote images are only let through for trusted senders, or if
    /// `images` is set because the user asked.
    pub fn body(
        &self,
        account: String,
        message: i64,
        address: String,
        images: bool,
    ) -> Result<Body> {
        let (raw, spam) = {
            let store = lock(&self.store);
            (
                store.raw(message)?.unwrap_or_default(),
                store.is_spam(message)?,
            )
        };
        let body = message::body(&raw);
        let remote = body.html.as_deref().is_some_and(message::has_remote_images);
        // Trust in a sender means nothing if this isn't really from them.
        let trusted =
            lock(&self.preferences).loads_images(&address) && !message::looks_forged(&raw) && !spam;
        let allowed = remote && (images || trusted);
        let mut trust = vec![address.clone()];
        if let Some((_, domain)) = address.rsplit_once('@')
            && !is_public_domain(domain)
        {
            trust.push(format!("@{domain}"));
        }
        let account = lock(&self.accounts)
            .iter()
            .find(|a| a.id() == account)
            .cloned();
        let everyone = account.is_some_and(|a| !compose::reply(&a, &raw, true, "").cc.is_empty());
        // Answering spam only tells its sender that someone is there.
        let unsubscribe = unsubscribe::way(&raw).filter(|_| !spam).map(|w| match w {
            Way::Ask(url) => Unsubscribe::Ask {
                site: url.domain().unwrap_or_default().into(),
            },
            Way::Page(url) => Unsubscribe::Page { link: url.into() },
            Way::Write(_) => Unsubscribe::Write,
        });
        Ok(Body {
            everyone,
            unsubscribe,
            text: if body.html.is_some() {
                Vec::new()
            } else {
                message::pieces(body.text.trim())
                    .into_iter()
                    .map(|p| Piece {
                        text: p.text,
                        quoted: p.quoted,
                        link: p.link,
                    })
                    .collect()
            },
            page: body.html.map(|html| message::html_page(&html, allowed)),
            remote,
            allowed,
            trust,
            attachments: body
                .attachments
                .into_iter()
                .map(|a| Attachment {
                    index: a.index as u32,
                    name: a.name,
                    kind: a.kind,
                    size: a.size as u64,
                })
                .collect(),
        })
    }

    /// Asks the site in [`Unsubscribe::Ask`] to stop.
    pub fn unsubscribe(&self, message: i64) -> Result<()> {
        let raw = lock(&self.store).raw(message)?.unwrap_or_default();
        let Some(Way::Ask(url)) = unsubscribe::way(&raw) else {
            return Err(Problem::Failed("the message is no longer here".into()));
        };
        let task = lock(&self.engine).unsubscribe(url);
        wait(task).map_err(|e| Problem::Failed(format!("Couldn't unsubscribe: {e}")))
    }

    /// Always load remote images from an address, or from `@domain`.
    pub fn trust_images(&self, sender: String) -> Result<()> {
        let mut preferences = lock(&self.preferences);
        preferences.trust(&sender);
        Ok(self.paths.save_preferences(&preferences)?)
    }

    /// Writes an attachment to a file.
    pub fn save_attachment(&self, message: i64, index: u32, path: String) -> Result<()> {
        let raw = lock(&self.store).raw(message)?.unwrap_or_default();
        let data = message::attachment(&raw, index as usize)
            .ok_or_else(|| Problem::Failed("the message is no longer here".into()))?;
        std::fs::write(path, data).map_err(|e| Problem::Failed(e.to_string()))
    }

    /// Marks conversations read, or the newest message of each unread, here and then on the
    /// server.
    pub fn set_unread(&self, chosen: Vec<Chosen>, unread: bool) -> Result<()> {
        let mut changed = false;
        for c in chosen {
            changed |=
                lock(&self.store).set_seen(&c.account, &c.thread, c.place.into(), !unread)?;
        }
        if changed {
            self.check();
        }
        Ok(())
    }

    /// Stars the newest message of each conversation, or takes the stars off all of them.
    pub fn set_starred(&self, chosen: Vec<Chosen>, starred: bool) -> Result<()> {
        let mut changed = false;
        for c in chosen {
            let store = lock(&self.store);
            changed |= store.set_starred(&c.account, &c.thread, c.place.into(), starred)?;
        }
        if changed {
            self.check();
        }
        Ok(())
    }

    /// Marks everything in a place read, as far as it's on this device.
    pub fn read_all(&self, place: Place) -> Result<()> {
        let mut threads = lock(&self.store).threads(place.into())?;
        threads.retain(|t| t.unread);
        let chosen = threads.into_iter().map(|t| Chosen {
            account: t.account,
            thread: t.thread,
            place,
        });
        self.set_unread(chosen.collect(), false)
    }

    /// Where conversations could be moved, all of them being from one account.
    pub fn destinations(&self, chosen: Vec<Chosen>) -> Result<Vec<Folder>> {
        let Some(account) = chosen.first().map(|c| &c.account) else {
            return Ok(Vec::new());
        };
        if chosen.iter().any(|c| c.account != *account) {
            let why = "Select messages from one account to move them";
            return Err(Problem::Failed(why.into()));
        }
        let folders = lock(&self.store).folders(account)?;
        let fits = |f: &satchel_core::store::Folder| {
            f.role.takes_mail() && !chosen.iter().all(|c| View::from(c.place).includes(f))
        };
        Ok(folders.into_iter().filter(fits).map(folder).collect())
    }

    /// Creates a folder on the server, inside one of your own if given. Returns its id, unless it
    /// was created but couldn't be looked up yet.
    pub fn create_folder(
        &self,
        account: String,
        inside: Option<i64>,
        title: String,
    ) -> Result<Option<i64>> {
        let accounts = lock(&self.accounts).clone();
        let Some(account) = accounts.into_iter().find(|a| a.id() == account) else {
            return Err(Problem::Failed("That account was removed".into()));
        };
        let folders = lock(&self.store).folders(&account.id())?;
        let parent = match inside {
            None => None,
            Some(id) => match folders.into_iter().find(|f| f.id == id) {
                Some(f) => Some(f.name),
                None => return Err(Problem::Failed("The parent folder has gone".into())),
            },
        };
        let created = lock(&self.engine).create_folder(&account, parent, title);
        wait(created)
    }

    /// Renames one of your own folders. What's on this device is kept.
    pub fn rename_folder(&self, folder: i64, title: String) -> Result<()> {
        self.change_folder(folder, imap::Place::Same, Some(title))
    }

    /// Puts one of your own folders inside another, or inside none.
    pub fn move_folder(&self, folder: i64, inside: Option<i64>) -> Result<()> {
        let place = match inside {
            None => imap::Place::Top,
            Some(id) => imap::Place::Inside(self.own_folder(id)?.1.name),
        };
        self.change_folder(folder, place, None)
    }

    /// Does something to conversations here at once. The server isn't told until `settle`, so it
    /// can be undone until then. Only the latest action can: this settles the one before. Nothing
    /// is returned if there was nothing to do.
    pub fn act(&self, chosen: Vec<Chosen>, action: Action) -> Result<Option<Acted>> {
        let target = match action {
            Action::Archive => Target::Archive,
            Action::Delete => Target::Trash,
            Action::Spam => Target::Spam,
            Action::NotSpam => Target::Inbox,
            Action::Move { folder } => Target::Folder(folder),
        };
        let mut latest = lock(&self.latest);
        let store = lock(&self.store);
        self.let_go(&mut latest, &store)?;
        let number = latest.next(None);
        let mut count = 0;
        for c in chosen {
            match store.move_thread(&c.account, &c.thread, c.place.into(), target) {
                Ok(moved) => count += u32::from(moved),
                Err(e) => {
                    // All or none: this takes back the ones before it.
                    store.undo()?;
                    return Err(e.into());
                }
            }
        }
        Ok((count > 0).then_some(Acted { number, count }))
    }

    /// Moves everything in a spam folder to the trash, like `act`. What's only on the server
    /// follows after `settle`.
    pub fn empty_spam(&self, place: Place) -> Result<Option<Acted>> {
        let mut folders = self.within(place)?;
        if folders.is_empty() || folders.iter().any(|f| f.role != Role::Junk) {
            return Err(Problem::Failed("Only spam folders can be emptied".into()));
        }
        folders.retain(|f| f.more);
        let mut latest = lock(&self.latest);
        let store = lock(&self.store);
        self.let_go(&mut latest, &store)?;
        let number = latest.next(None);
        let count = store.empty(place.into())? as u32;
        latest.emptying = folders.into_iter().map(|f| (f.account, f.id)).collect();
        let any = count > 0 || !latest.emptying.is_empty();
        Ok(any.then_some(Acted { number, count }))
    }

    /// False if it's too late. A message being sent becomes a draft again.
    pub fn undo(&self, action: u64) -> Result<bool> {
        let mut latest = lock(&self.latest);
        if latest.number != action {
            return Ok(false);
        }
        let letter = latest.letter;
        latest.next(None);
        let store = lock(&self.store);
        match letter {
            Some(id) => Ok(store.reopen(id)?),
            None => {
                store.undo()?;
                Ok(true)
            }
        }
    }

    /// Ends the chance to undo, and tells the server. Does nothing if something else was done
    /// since, which has a chance of its own.
    pub fn settle(&self, action: u64) -> Result<()> {
        let mut latest = lock(&self.latest);
        if latest.number != action {
            return Ok(());
        }
        self.let_go(&mut latest, &lock(&self.store))?;
        latest.next(None);
        self.check();
        Ok(())
    }

    /// Whether a notification about it still makes sense.
    pub fn is_unread(&self, account: String, thread: String) -> Result<bool> {
        let inbox = View::All(Role::Inbox);
        let list = lock(&self.store).thread(&account, &thread, inbox)?;
        Ok(list.iter().any(|m| !m.seen))
    }
}

impl Satchel {
    /// Lets what was held go to the server, so it can't be undone any more.
    fn let_go(&self, latest: &mut Latest, store: &Store) -> Result<()> {
        store.release()?;
        let emptying = std::mem::take(&mut latest.emptying);
        if emptying.is_empty() {
            return Ok(());
        }
        let accounts = lock(&self.accounts).clone();
        let engine = lock(&self.engine);
        let tasks: Vec<_> = emptying
            .into_iter()
            .filter_map(|(id, folder)| {
                let account = accounts.iter().find(|a| a.id() == id)?;
                Some(engine.empty(account, folder))
            })
            .collect();
        let listener = self.listener.clone();
        std::thread::spawn(move || {
            for task in tasks {
                if let Err(e) = wait(task) {
                    listener.problem(format!("Some older spam wasn't moved: {e}"));
                }
            }
        });
        Ok(())
    }

    fn own_folder(&self, id: i64) -> Result<(Account, satchel_core::store::Folder)> {
        let accounts = lock(&self.accounts).clone();
        let store = lock(&self.store);
        for account in accounts {
            let mut folders = store.folders(&account.id())?.into_iter();
            if let Some(folder) = folders.find(|f| f.id == id && f.role == Role::Other) {
                return Ok((account, folder));
            }
        }
        Err(Problem::Failed("That folder has gone".into()))
    }

    /// Keeps its name unless there's a new one.
    fn change_folder(&self, id: i64, place: imap::Place, title: Option<String>) -> Result<()> {
        let (account, folder) = self.own_folder(id)?;
        // A title can also hold a parent that isn't in the list.
        let own = folder.title.rsplit('/').next().unwrap_or_default();
        let title = title.unwrap_or_else(|| own.to_owned());
        let changed = lock(&self.engine).rename_folder(&account, folder.name, place, title);
        wait(changed)
    }

    /// The folders a place covers.
    fn within(&self, place: Place) -> Result<Vec<satchel_core::store::Folder>> {
        let accounts: Vec<String> = lock(&self.accounts).iter().map(Account::id).collect();
        let (store, view) = (lock(&self.store), View::from(place));
        let mut found = Vec::new();
        for account in accounts {
            let folders = store.folders(&account)?;
            found.extend(folders.into_iter().filter(|f| view.includes(f)));
        }
        Ok(found)
    }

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
        Event::Changed(account) => listener.changed(account),
        Event::Sent(account) => listener.sent(account),
        Event::NotSent(account) => listener.not_sent(account),
        Event::Status(account, status) => listener.status(
            account,
            match status {
                engine::Status::Syncing => Status::Syncing,
                engine::Status::UpToDate => Status::UpToDate,
                engine::Status::Offline(why) => Status::Offline { why },
                engine::Status::SignInNeeded => Status::SignInNeeded,
            },
        ),
        Event::Loading { folder, left, .. } => listener.loading(folder, left as u32),
        Event::Problem(message) => listener.problem(message),
        Event::NewMail(mail) => listener.new_mail(
            mail.into_iter()
                .map(|m| Arrival {
                    account: m.account,
                    thread: m.thread,
                    from: m.from_name,
                    subject: m.subject,
                    opening: m.opening,
                    date: m.date,
                })
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use satchel_core::store::Incoming;

    struct App;

    impl Listener for App {
        fn changed(&self, _: String) {}
        fn status(&self, _: String, _: Status) {}
        fn loading(&self, _: i64, _: u32) {}
        fn new_mail(&self, _: Vec<Arrival>) {}
        fn sent(&self, _: String) {}
        fn not_sent(&self, _: String) {}
        fn problem(&self, _: String) {}
    }

    impl Secrets for App {
        fn save(&self, _: String, _: String) -> Result<(), Unavailable> {
            Ok(())
        }
        fn load(&self, _: String) -> Result<Option<String>, Unavailable> {
            Ok(None)
        }
        fn forget(&self, _: String) -> Result<(), Unavailable> {
            Ok(())
        }
        fn google_token(&self, _: String, _: Option<String>) -> Result<String, Unavailable> {
            Err(Unavailable::SignInNeeded)
        }
    }

    #[test]
    fn only_the_latest_action_can_be_undone_or_settled() {
        let dir = std::env::temp_dir().join(format!("satchel-ffi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.to_str().unwrap().to_owned();
        let mail = Satchel::new(path, Arc::new(App), Arc::new(App)).unwrap();
        let ann = "ann@example.org";
        {
            let mut store = lock(&mail.store);
            let new = |name: &str, role| (name.to_owned(), name.to_owned(), role);
            let folders = [new("Inbox", Role::Inbox), new("Sent", Role::Sent)];
            store.set_folders(ann, &folders).unwrap();
            let inbox = store.folders(ann).unwrap()[0].id;
            for uid in 1..=2 {
                let raw = format!("From: bob@example.com\r\nMessage-ID: <{uid}@x>\r\n\r\nHi");
                let message = Incoming {
                    uid,
                    key: &uid.to_string(),
                    thread: None,
                    date: i64::from(uid),
                    seen: true,
                    flagged: false,
                    meta: &message::meta(raw.as_bytes()),
                    raw: raw.as_bytes(),
                };
                store.add(ann, inbox, &message).unwrap();
            }
        }
        let inbox = Place::All { kind: Kind::Inbox };
        let listed = || mail.list(inbox, 10).unwrap().conversations;
        let chosen = |thread: &str| Chosen {
            account: ann.into(),
            thread: thread.into(),
            place: inbox,
        };
        let act = |thread: &str| {
            let acted = mail.act(vec![chosen(thread)], Action::Archive).unwrap();
            acted.map(|a| a.number)
        };
        let threads: Vec<String> = listed().into_iter().map(|c| c.thread).collect();
        assert_eq!(threads.len(), 2);

        // Several are one action, with one Undo.
        let both: Vec<Chosen> = threads.iter().map(|t| chosen(t)).collect();
        mail.set_unread(both.clone(), true).unwrap();
        assert!(listed().iter().all(|c| c.unread));
        mail.set_starred(both.clone(), true).unwrap();
        assert!(listed().iter().all(|c| c.starred));
        mail.set_starred(both.clone(), false).unwrap();
        assert!(listed().iter().all(|c| !c.starred));
        mail.read_all(inbox).unwrap();
        assert!(listed().iter().all(|c| !c.unread));
        let acted = mail.act(both, Action::Delete).unwrap().unwrap();
        assert_eq!(acted.count, 2);
        assert!(mail.undo(acted.number).unwrap());
        assert_eq!(listed().len(), 2);
        assert!(mail.empty_spam(inbox).is_err());
        lock(&mail.accounts).push(Account {
            address: ann.into(),
            login: Login::Google,
            settings: Settings::default(),
        });
        assert!(mail.empty_spam(inbox).is_err(), "the inbox isn't spam");
        // Only your own folders can be renamed or moved.
        let id = mail.folders().unwrap()[0].id;
        assert!(mail.rename_folder(id, "Post".into()).is_err());
        assert!(mail.move_folder(id, None).is_err());

        assert_eq!(mail.combined_choices(), [Kind::Inbox, Kind::Sent]);
        mail.combine(Kind::Sent, false).unwrap();
        mail.combine(Kind::Trash, true).unwrap();
        mail.set_days(365).unwrap();
        let saved = mail.paths.load_preferences();
        assert_eq!(saved.combined_folders, [Role::Inbox, Role::Trash]);
        assert_eq!((mail.days(), saved.days), (365, 365));
        assert_eq!(listed().len(), 2);

        // What's found says where it is, because that's what actions apply to.
        let filter = search::Narrowed {
            within: None,
            unread: false,
            starred: false,
            files: false,
            hidden: false,
            keep: None,
        };
        let found = mail.search("bob".into(), filter.clone()).unwrap().found;
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].title, "Inbox");
        assert!(matches!(found[0].place, Place::Folder { .. }));
        assert!(
            mail.search("carol".into(), filter)
                .unwrap()
                .found
                .is_empty()
        );

        let first = act(&threads[0]).unwrap();
        let second = act(&threads[1]).unwrap();
        assert!(listed().is_empty());
        // A timer for the first one that fires late mustn't let the second go.
        mail.settle(first).unwrap();
        assert!(!mail.undo(first).unwrap());
        assert!(mail.undo(second).unwrap());
        assert_eq!(listed()[0].thread, threads[1]);
        assert_eq!(listed().len(), 1);

        let third = act(&threads[1]).unwrap();
        mail.settle(third).unwrap();
        assert!(!mail.undo(third).unwrap());
        assert!(listed().is_empty());
        assert_eq!(act(&threads[1]), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_message_is_kept_until_it_is_sent_or_discarded() {
        use writing::{Answer, Progress, Typed};
        let dir = std::env::temp_dir().join(format!("satchel-writing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || Satchel::new(dir.to_str().unwrap().into(), Arc::new(App), Arc::new(App));
        let mail = open().unwrap();
        // Known here, but not to the engine, which would try to connect.
        for (address, signature) in [("ann@example.org", "Ann"), ("ann@work.example", "Dr Ann")] {
            lock(&mail.accounts).push(Account {
                address: address.into(),
                login: Login::Google,
                settings: Settings {
                    name: "Ann".into(),
                    signature: signature.into(),
                    any_address: address.contains("work"),
                    colour: None,
                },
            });
        }
        let accounts = lock(&mail.accounts).clone();
        let inbox = Place::All { kind: Kind::Inbox };
        let html = b"From: Bob <bob@example.com>\r\nTo: ann@example.org, c@example.com\r\n\
            Subject: Plans\r\nMessage-ID: <1@x>\r\nContent-Type: text/html\r\n\r\n<p>Hi <b>Ann</b>";
        let message = {
            let mut store = lock(&mail.store);
            let folders = [("Inbox".to_owned(), "Inbox".to_owned(), Role::Inbox)];
            store.set_folders("ann@example.org", &folders).unwrap();
            let folder = store.folders("ann@example.org").unwrap()[0].id;
            let message = Incoming {
                uid: 1,
                key: "1",
                thread: None,
                date: 1,
                seen: true,
                flagged: false,
                meta: &message::meta(html),
                raw: html,
            };
            store.add("ann@example.org", folder, &message).unwrap();
            let thread = store.threads(View::All(Role::Inbox)).unwrap()[0]
                .thread
                .clone();
            store
                .thread("ann@example.org", &thread, View::All(Role::Inbox))
                .unwrap()[0]
                .id
        };
        let body = |id| {
            mail.body(
                "ann@example.org".into(),
                id,
                "bob@example.com".into(),
                false,
            )
        };
        assert!(body(message).unwrap().everyone);

        // An answer brings the original along, until it's turned into text.
        let answer = |kind| {
            let when = "1 January 2026 at 10:00".into();
            mail.answer("ann@example.org".into(), message, kind, when)
        };
        let letter = answer(Answer::ReplyAll).unwrap();
        assert_eq!(letter.typed.to, "Bob <bob@example.com>");
        assert_eq!(letter.typed.cc, "c@example.com");
        assert!(letter.original.unwrap().answers);
        let typed = mail.quote_as_text(letter.id, letter.typed).unwrap();
        assert!(typed.body.ends_with("wrote:\n> Hi Ann\n"));
        assert!(mail.edit(letter.id).unwrap().original.is_none());

        // Another account brings its own signature, and only real addresses work.
        let typed = mail
            .change_sender(typed, "shop@work.example".into())
            .unwrap();
        assert!(typed.body.contains("-- \nDr Ann\n"));
        assert!(
            mail.change_sender(typed.clone(), "x@example.org".into())
                .is_err()
        );
        let bad = Typed {
            to: "bob".into(),
            ..typed.clone()
        };
        assert!(mail.send(letter.id, bad).is_err());

        // Undo gives it back, as it was. Moving something else ends the chance to.
        let sent = mail.send(letter.id, typed.clone()).unwrap();
        assert_eq!(mail.unsent().unwrap()[0].progress, Progress::Waiting);
        assert!(mail.send(letter.id, typed.clone()).is_err());
        assert!(mail.undo(sent).unwrap());
        assert_eq!(mail.edit(letter.id).unwrap().typed, typed);
        let raw = lock(&mail.store).outgoing(letter.id).unwrap().unwrap();
        assert_eq!(raw.account, "ann@work.example");
        assert!(raw.draft.in_reply_to.is_some());

        // Only what has something in it survives the app being stopped.
        let blank = mail.write(String::new(), inbox).unwrap();
        assert!(mail.is_blank(blank.id, blank.typed).unwrap());
        assert_eq!(mail.unsent().unwrap().len(), 2);
        mail.paths.save_accounts(&[]).unwrap();
        drop(mail);
        let mail = open().unwrap();
        *lock(&mail.accounts) = accounts;
        mail.forget_blanks().unwrap();
        let left: Vec<i64> = mail.unsent().unwrap().iter().map(|m| m.id).collect();
        assert_eq!(left, [letter.id]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
