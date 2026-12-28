//! Passwords and refresh tokens, kept in the desktop keyring and nowhere else.
//!
//! Android has no such keyring, so there the app supplies a [`Vault`].

use std::sync::OnceLock;

#[cfg(not(target_os = "android"))]
use crate::APP_ID;
use crate::{Error, Result, Secret};

/// Somewhere else to keep secrets. Its methods may block.
pub trait Vault: Send + Sync {
    fn save(&self, address: &str, kind: Kind, secret: &Secret) -> Result<()>;
    fn load(&self, address: &str, kind: Kind) -> Result<Option<Secret>>;
    fn forget(&self, address: &str, kind: Kind) -> Result<()>;
    /// An access token for a Google account the system itself is signed in to. `rejected` is one
    /// that no longer works, so mustn't be given again.
    fn google_token(&self, address: &str, rejected: Option<&Secret>) -> Result<Secret>;
}

static VAULT: OnceLock<Box<dyn Vault>> = OnceLock::new();

/// Uses `vault` instead of the desktop keyring from now on. Only the first call counts.
pub fn use_vault(vault: Box<dyn Vault>) {
    let _ = VAULT.set(vault);
}

pub fn has_vault() -> bool {
    VAULT.get().is_some()
}

async fn ask<T: Send + 'static>(
    question: impl FnOnce(&dyn Vault) -> Result<T> + Send + 'static,
) -> Option<Result<T>> {
    let vault = VAULT.get()?;
    let answer = tokio::task::spawn_blocking(move || question(vault.as_ref())).await;
    Some(answer.unwrap_or_else(|_| Err(Error::Vault("it stopped working".into()))))
}

/// `None` if there is no vault, and so a refresh token to use instead.
pub async fn google_token(address: &str, rejected: Option<&Secret>) -> Option<Result<Secret>> {
    let (address, rejected) = (address.to_owned(), rejected.cloned());
    ask(move |v| v.google_token(&address, rejected.as_ref())).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    GoogleRefreshToken,
    Password,
}

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::GoogleRefreshToken => "google-refresh-token",
            Kind::Password => "password",
        }
    }
}

pub async fn save(address: &str, kind: Kind, secret: &Secret) -> Result<()> {
    let (who, what) = (address.to_owned(), secret.clone());
    match ask(move |v| v.save(&who, kind, &what)).await {
        Some(done) => done,
        None => desktop::save(address, kind, secret).await,
    }
}

pub async fn load(address: &str, kind: Kind) -> Result<Option<Secret>> {
    let who = address.to_owned();
    match ask(move |v| v.load(&who, kind)).await {
        Some(found) => found,
        None => desktop::load(address, kind).await,
    }
}

pub async fn forget(address: &str, kind: Kind) -> Result<()> {
    let who = address.to_owned();
    match ask(move |v| v.forget(&who, kind)).await {
        Some(done) => done,
        None => desktop::forget(address, kind).await,
    }
}

#[cfg(not(target_os = "android"))]
mod desktop {
    use super::*;

    fn attributes(address: &str, kind: Kind) -> [(&'static str, String); 3] {
        [
            ("application", APP_ID.to_owned()),
            ("account", address.to_lowercase()),
            ("kind", kind.id().to_owned()),
        ]
    }

    async fn open() -> Result<oo7::Keyring> {
        let keyring = oo7::Keyring::new().await?;
        keyring.unlock().await?;
        Ok(keyring)
    }

    pub async fn save(address: &str, kind: Kind, secret: &Secret) -> Result<()> {
        let label = format!("Satchel: {address}");
        open()
            .await?
            .create_item(&label, &attributes(address, kind), secret.expose(), true)
            .await?;
        Ok(())
    }

    pub async fn load(address: &str, kind: Kind) -> Result<Option<Secret>> {
        let items = open()
            .await?
            .search_items(&attributes(address, kind))
            .await?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        let value = item.secret().await?;
        Ok(Some(Secret::new(String::from_utf8_lossy(value.as_bytes()))))
    }

    pub async fn forget(address: &str, kind: Kind) -> Result<()> {
        open().await?.delete(&attributes(address, kind)).await?;
        Ok(())
    }
}

#[cfg(target_os = "android")]
mod desktop {
    use super::*;

    fn none<T>() -> Result<T> {
        Err(Error::Vault("it hasn't been set up".into()))
    }

    pub async fn save(_: &str, _: Kind, _: &Secret) -> Result<()> {
        none()
    }

    pub async fn load(_: &str, _: Kind) -> Result<Option<Secret>> {
        none()
    }

    pub async fn forget(_: &str, _: Kind) -> Result<()> {
        none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses the real desktop keyring, and cleans up after itself.
    #[tokio::test]
    #[ignore = "needs a desktop keyring"]
    async fn saves_replaces_and_forgets() {
        let (who, kind) = ("keyring-test@satchel.invalid", Kind::Password);
        save(who, kind, &Secret::new("one")).await.unwrap();
        save(who, kind, &Secret::new("two")).await.unwrap();
        let loaded = load(who, kind).await.unwrap();
        let other = load(who, Kind::GoogleRefreshToken).await.unwrap();
        forget(who, kind).await.unwrap();
        assert_eq!(loaded, Some(Secret::new("two")));
        assert_eq!(other, None);
        assert_eq!(load(who, kind).await.unwrap(), None);
    }
}
