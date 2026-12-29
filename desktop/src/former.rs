//! The app was called Satchel until 2026-12-29. This brings over what it left behind.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chainmail_core::{Error, FORMER_APP_ID, Result};
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::background;

const FORMER_FOLDER: &str = "satchel";
/// Satchel gives its last changes a moment to reach the server before it ends.
const PATIENCE: Duration = Duration::from_secs(15);

/// Moves Satchel's folders to `config` and `data`, unless those exist already.
pub fn bring_over(config: &Path, data: &Path) -> Result<()> {
    let moves = [
        (glib::user_config_dir().join(FORMER_FOLDER), config),
        (glib::user_data_dir().join(FORMER_FOLDER), data),
    ];
    if moves.iter().any(|(old, new)| needs_moving(old, new)) {
        // Two apps on the same mail could send a message twice.
        end_satchel()?;
        for (old, new) in &moves {
            if needs_moving(old, new) {
                std::fs::rename(old, new)?;
            }
        }
    }
    let autostart = former_autostart();
    if autostart.exists() && background::start_at_login(true).is_ok() {
        let _ = std::fs::remove_file(autostart);
    }
    Ok(())
}

fn needs_moving(old: &Path, new: &Path) -> bool {
    old.is_dir() && !new.exists()
}

fn former_autostart() -> PathBuf {
    glib::user_config_dir()
        .join("autostart")
        .join(format!("{FORMER_APP_ID}.desktop"))
}

/// Asks a running Satchel to quit, the way its menu does, and waits until it has.
fn end_satchel() -> Result<()> {
    let still_open = |_| Error::FormerAppOpen;
    let bus =
        gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map_err(still_open)?;
    if !is_running(&bus)? {
        return Ok(());
    }
    let nothing: Vec<glib::Variant> = Vec::new();
    let details = glib::VariantDict::new(None).end();
    // Not a plain tuple, which would wrap `details` in another variant.
    let request =
        glib::Variant::tuple_from_iter(["quit".to_variant(), nothing.to_variant(), details]);
    bus.call_sync(
        Some(FORMER_APP_ID),
        &format!("/{}", FORMER_APP_ID.replace('.', "/")),
        "org.freedesktop.Application",
        "ActivateAction",
        Some(&request),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        5000,
        gio::Cancellable::NONE,
    )
    .map_err(still_open)?;
    let asked = Instant::now();
    while is_running(&bus)? {
        if asked.elapsed() > PATIENCE {
            return Err(Error::FormerAppOpen);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn is_running(bus: &gio::DBusConnection) -> Result<bool> {
    let answer = bus
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(FORMER_APP_ID,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        )
        .map_err(|_| Error::FormerAppOpen)?;
    answer
        .get::<(bool,)>()
        .map(|(owned,)| owned)
        .ok_or(Error::FormerAppOpen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_moved_over_newer_files() {
        let dir = std::env::temp_dir().join(format!("chainmail-former-{}", std::process::id()));
        let (old, new) = (dir.join("old"), dir.join("new"));
        assert!(!needs_moving(&old, &new));
        std::fs::create_dir_all(&old).unwrap();
        assert!(needs_moving(&old, &new));
        std::fs::create_dir_all(&new).unwrap();
        assert!(!needs_moving(&old, &new));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
