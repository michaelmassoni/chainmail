//! Which accounts exist and how to reach them. No secrets: those are in the keyring.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::google::GoogleClient;
use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub address: String,
    pub login: Login,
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

    pub fn is_google(&self) -> bool {
        self.login == Login::Google
    }
}

/// Where Satchel keeps its files.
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
    fn accounts_survive_a_round_trip_and_stay_private() {
        let dir = std::env::temp_dir().join(format!("satchel-accounts-{}", std::process::id()));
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
            },
            Account {
                address: "ann@example.org".into(),
                login: Login::Password {
                    username: "ann".into(),
                    imap: server(993, Security::Tls),
                    smtp: server(587, Security::StartTls),
                },
            },
        ];
        paths.save_accounts(&accounts).unwrap();
        assert_eq!(paths.load_accounts().unwrap(), accounts);
        let mode = std::fs::metadata(paths.accounts()).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
