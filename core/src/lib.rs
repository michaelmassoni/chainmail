//! Satchel's mail engine. Nothing in here knows about GTK.

pub mod accounts;
pub mod actions;
pub mod autoconfig;
pub mod engine;
pub mod error;
pub mod google;
pub mod imap;
pub mod keyring;
pub mod message;
pub mod secret;
pub mod smtp;
pub mod store;
pub mod sync;
mod tls;

pub use error::{Error, Result};
pub use secret::Secret;

pub const APP_ID: &str = "io.github.michaelmassoni.Satchel";
