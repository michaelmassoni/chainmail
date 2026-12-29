//! Android keeps secrets itself. This has its own process, because a vault can't be replaced.

use std::collections::HashMap;
use std::sync::Mutex;

use chainmail_core::keyring::{self, Kind, Vault};
use chainmail_core::{Result, Secret};

#[derive(Default)]
struct Memory(Mutex<HashMap<String, Secret>>);

impl Vault for Memory {
    fn save(&self, address: &str, kind: Kind, secret: &Secret) -> Result<()> {
        let key = format!("{address} {}", kind.id());
        self.0.lock().unwrap().insert(key, secret.clone());
        Ok(())
    }

    fn load(&self, address: &str, kind: Kind) -> Result<Option<Secret>> {
        let key = format!("{address} {}", kind.id());
        Ok(self.0.lock().unwrap().get(&key).cloned())
    }

    fn forget(&self, address: &str, kind: Kind) -> Result<()> {
        let key = format!("{address} {}", kind.id());
        self.0.lock().unwrap().remove(&key);
        Ok(())
    }

    fn google_token(&self, _: &str, rejected: Option<&Secret>) -> Result<Secret> {
        Ok(Secret::new(if rejected.is_some() { "new" } else { "old" }))
    }
}

#[tokio::test]
async fn a_vault_replaces_the_keyring() {
    keyring::use_vault(Box::new(Memory::default()));
    let (who, kind) = ("ann@example.org", Kind::Password);
    keyring::save(who, kind, &Secret::new("one")).await.unwrap();
    let saved = keyring::load(who, kind).await.unwrap();
    assert_eq!(saved, Some(Secret::new("one")));
    keyring::forget(who, kind).await.unwrap();
    assert_eq!(keyring::load(who, kind).await.unwrap(), None);

    let old = keyring::google_token(who, None).await.unwrap().unwrap();
    let new = keyring::google_token(who, Some(&old)).await.unwrap();
    assert_eq!(new.unwrap(), Secret::new("new"));
}
