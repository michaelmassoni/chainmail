//! Passwords and refresh tokens, kept in the desktop keyring and nowhere else.

use crate::{APP_ID, Result, Secret};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    GoogleRefreshToken,
    Password,
}

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Kind::GoogleRefreshToken => "google-refresh-token",
            Kind::Password => "password",
        }
    }
}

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
