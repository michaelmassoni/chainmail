//! Satchel's mail engine. Nothing in here knows about GTK.

pub mod error;
pub mod google;
pub mod imap;
pub mod keyring;
pub mod secret;
pub mod smtp;
mod tls;

pub use error::{Error, Result};
pub use secret::Secret;

pub const APP_ID: &str = "io.github.michaelmassoni.Satchel";
