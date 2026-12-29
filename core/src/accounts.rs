//! Which accounts exist and how to reach them. No secrets: those are in the keyring.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::google::GoogleClient;
use crate::store::Role;
use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub address: String,
    pub login: Login,
    #[serde(default)]
    pub settings: Settings,
}

/// What you can change about an account without signing in again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Your name, as other people see it.
    pub name: String,
    pub signature: String,
    /// Every address at this account's domain is yours, so you can send from any of them.
    pub any_address: bool,
    /// The name of one of [`COLOURS`], or nothing for the usual one.
    pub colour: Option<String>,
}

/// What an account's dot can be: a name, and red, green and blue. The first few are given out in
/// this order.
pub const COLOURS: [(&str, u32); 10] = [
    ("Green", 0x2e_c2_7e),
    ("Orange", 0xff_78_00),
    ("Purple", 0x91_41_ac),
    ("Red", 0xe0_1b_24),
    ("Blue", 0x35_84_e4),
    ("Teal", 0x21_90_a4),
    ("Yellow", 0xf5_c2_11),
    ("Pink", 0xd5_61_99),
    ("Brown", 0x98_6a_44),
    ("Grey", 0x77_76_7b),
];

impl Settings {
    /// Which of [`COLOURS`] it is, for the account at `position` in the list.
    pub fn colour(&self, position: usize) -> usize {
        let chosen = self.colour.as_deref();
        COLOURS
            .iter()
            .position(|(name, _)| Some(*name) == chosen)
            .unwrap_or(position % 4)
    }
}

/// Choices that aren't about one account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// Which folders to also show as one list for every account, such as All Inboxes.
    pub combined_folders: Vec<Role>,
    /// Who may load remote images without asking: addresses, or `@domain`.
    pub images_from: Vec<String>,
    /// Keep checking for mail after the window is closed.
    pub background: bool,
    pub notifications: bool,
    /// How many days of mail to download. Older mail can still be found on the server.
    pub days: i64,
}

/// For [`Preferences::days`]. Further back than email goes, but still a date servers understand.
pub const ALL_DAYS: i64 = 36_500;

impl Default for Preferences {
    fn default() -> Self {
        Self {
            combined_folders: vec![Role::Inbox, Role::Sent],
            images_from: Vec::new(),
            background: true,
            notifications: true,
            days: crate::sync::DAYS,
        }
    }
}

impl Preferences {
    /// The combined folders to show. With one account they'd only repeat its own.
    pub fn combined(&self, accounts: usize) -> &[Role] {
        if accounts > 1 {
            &self.combined_folders
        } else {
            &[]
        }
    }

    pub fn combine(&mut self, role: Role, on: bool) {
        self.combined_folders.retain(|r| *r != role);
        if on {
            self.combined_folders.push(role);
            self.combined_folders.sort();
        }
    }

    pub fn loads_images(&self, address: &str) -> bool {
        let address = address.to_lowercase();
        let Some((_, domain)) = address.rsplit_once('@') else {
            return false;
        };
        self.images_from.iter().any(|trusted| {
            match trusted.strip_prefix('@') {
                // Includes subdomains: newsletters often come from one.
                Some(d) => domain == d || domain.strip_suffix(d).is_some_and(|s| s.ends_with('.')),
                None => *trusted == address,
            }
        })
    }

    pub fn trust(&mut self, sender: &str) {
        let sender = sender.to_lowercase();
        if !self.images_from.contains(&sender) {
            self.images_from.push(sender);
            self.images_from.sort();
        }
    }
}

/// Domains where anyone can get an address, so trusting the whole domain would mean nothing.
pub fn is_public_domain(domain: &str) -> bool {
    const PUBLIC: [&str; 24] = [
        "aol.com",
        "bigpond.com",
        "fastmail.com",
        "gmail.com",
        "gmx.com",
        "gmx.de",
        "gmx.net",
        "googlemail.com",
        "hey.com",
        "hotmail.com",
        "icloud.com",
        "live.com",
        "mac.com",
        "mail.com",
        "me.com",
        "msn.com",
        "optusnet.com.au",
        "outlook.com",
        "pm.me",
        "proton.me",
        "protonmail.com",
        "yahoo.com",
        "yandex.ru",
        "zoho.com",
    ];
    let domain = domain.to_lowercase();
    PUBLIC.contains(&domain.as_str())
        || ["yahoo.", "hotmail.", "live.", "outlook."]
            .iter()
            .any(|p| domain.starts_with(p))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Login {
    Google,
    Password {
        username: String,
        imap: Server,
        smtp: Server,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

/// There is deliberately no unencrypted option.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Security {
    Tls,
    StartTls,
}

impl Account {
    /// Identifies the account in the store and the keyring.
    pub fn id(&self) -> String {
        self.address.to_lowercase()
    }

    /// Whether Gmail runs it, however it signs in: Gmail files what it sends by itself, and keeps
    /// one message in several folders.
    pub fn is_gmail(&self) -> bool {
        match &self.login {
            Login::Google => true,
            Login::Password { imap, .. } => ["imap.gmail.com", "imap.googlemail.com"]
                .iter()
                .any(|host| imap.host.eq_ignore_ascii_case(host)),
        }
    }
}

/// Where Chainmail keeps its files.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub data: PathBuf,
}

impl Paths {
    pub fn new(config: PathBuf, data: PathBuf) -> Result<Self> {
        for dir in [&config, &data] {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        Ok(Self { config, data })
    }

    pub fn database(&self) -> PathBuf {
        self.data.join("mail.db")
    }

    fn accounts(&self) -> PathBuf {
        self.config.join("accounts.json")
    }

    fn google_client(&self) -> PathBuf {
        self.config.join("google-client.json")
    }

    pub fn load_accounts(&self) -> Result<Vec<Account>> {
        match read_if_present(&self.accounts())? {
            Some(text) => serde_json::from_str(&text).map_err(|e| Error::Settings(e.to_string())),
            None => Ok(Vec::new()),
        }
    }

    pub fn save_accounts(&self, accounts: &[Account]) -> Result<()> {
        let text = serde_json::to_string_pretty(accounts).expect("plain data");
        write_private(&self.accounts(), &text)
    }

    /// Falls back to the defaults if the file is missing or unreadable.
    pub fn load_preferences(&self) -> Preferences {
        let text = read_if_present(&self.config.join("preferences.json"));
        text.ok()
            .flatten()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save_preferences(&self, preferences: &Preferences) -> Result<()> {
        let text = serde_json::to_string_pretty(preferences).expect("plain data");
        write_private(&self.config.join("preferences.json"), &text)
    }

    /// Accounts whose folders are hidden in the sidebar. Not worth an error if unreadable.
    pub fn load_collapsed(&self) -> Vec<String> {
        let text = read_if_present(&self.data.join("collapsed.json"));
        text.ok()
            .flatten()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save_collapsed(&self, addresses: &[String]) -> Result<()> {
        let text = serde_json::to_string(addresses).expect("plain data");
        write_private(&self.data.join("collapsed.json"), &text)
    }

    /// `None` until the user has chosen their client file.
    pub fn load_google_client(&self) -> Result<Option<GoogleClient>> {
        read_if_present(&self.google_client())?
            .map(|text| GoogleClient::from_json(&text))
            .transpose()
    }

    /// Checks the file, then keeps a private copy of it.
    pub fn save_google_client(&self, json: &str) -> Result<GoogleClient> {
        let client = GoogleClient::from_json(json)?;
        write_private(&self.google_client(), json)?;
        Ok(client)
    }
}

fn read_if_present(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Replaces the file in one step, readable only by the user.
fn write_private(path: &Path, text: &str) -> Result<()> {
    let temporary = path.with_extension("new");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn gmail_is_gmail_with_an_app_password_too() {
        let account = |login| Account {
            address: "ann@example.com".into(),
            login,
            settings: Settings::default(),
        };
        let password = |host: &str| {
            let server = Server {
                host: host.into(),
                port: 993,
                security: Security::Tls,
            };
            Login::Password {
                username: "ann@example.com".into(),
                imap: server.clone(),
                smtp: server,
            }
        };
        assert!(account(Login::Google).is_gmail());
        assert!(account(password("IMAP.gmail.com")).is_gmail());
        assert!(!account(password("imap.example.com")).is_gmail());
    }

    #[test]
    fn accounts_survive_a_round_trip_and_stay_private() {
        let dir = std::env::temp_dir().join(format!("chainmail-accounts-{}", std::process::id()));
        let paths = Paths::new(dir.join("config"), dir.join("data")).unwrap();
        assert!(paths.load_accounts().unwrap().is_empty());
        let server = |port, security| Server {
            host: "mail.example.com".into(),
            port,
            security,
        };
        let accounts = vec![
            Account {
                address: "Ann@example.com".into(),
                login: Login::Google,
                settings: Settings::default(),
            },
            Account {
                address: "ann@example.org".into(),
                login: Login::Password {
                    username: "ann".into(),
                    imap: server(993, Security::Tls),
                    smtp: server(587, Security::StartTls),
                },
                settings: Settings {
                    name: "Ann".into(),
                    ..Settings::default()
                },
            },
        ];
        paths.save_accounts(&accounts).unwrap();
        assert_eq!(paths.load_accounts().unwrap(), accounts);
        let mode = std::fs::metadata(paths.accounts()).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        // As saved before accounts had settings.
        let old = r#"[{"address":"a@example.com","login":"google"}]"#;
        write_private(&paths.accounts(), old).unwrap();
        assert_eq!(
            paths.load_accounts().unwrap()[0].settings,
            Settings::default()
        );
        // Without a choice, or with one from a newer version, it goes by position.
        let coloured = |name: &str| Settings {
            colour: Some(name.into()),
            ..Settings::default()
        };
        assert_eq!(Settings::default().colour(1), 1);
        assert_eq!(coloured("Blue").colour(1), 4);
        assert_eq!(coloured("Plaid").colour(5), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn combined_folders_are_chosen_one_by_one() {
        // As saved when it was all or nothing.
        let old = r#"{"combined":true,"images_from":["@shop.example"]}"#;
        let mut p: Preferences = serde_json::from_str(old).unwrap();
        assert_eq!(p.images_from, ["@shop.example"]);
        assert_eq!(p.combined(2), [Role::Inbox, Role::Sent]);
        assert!(p.combined(1).is_empty());
        p.combine(Role::Trash, true);
        p.combine(Role::Inbox, false);
        let saved = serde_json::to_string(&p).unwrap();
        let p: Preferences = serde_json::from_str(&saved).unwrap();
        assert_eq!(p.combined(2), [Role::Sent, Role::Trash]);
    }

    #[test]
    fn trusting_a_domain_covers_its_subdomains_only() {
        let mut p = Preferences::default();
        p.trust("@Shop.example");
        p.trust("ann@example.com");
        assert!(p.loads_images("News@mail.shop.example"));
        assert!(p.loads_images("ANN@example.com"));
        for other in [
            "x@notshop.example",
            "bob@example.com",
            "",
            "@",
            "shop.example",
        ] {
            assert!(!p.loads_images(other), "{other}");
        }
        assert!(is_public_domain("yahoo.com.au") && !is_public_domain("shop.example"));
    }
}
