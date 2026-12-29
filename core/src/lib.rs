//! Chainmail's mail engine. Nothing in here knows about GTK.

pub mod accounts;
pub mod actions;
pub mod autoconfig;
pub mod compose;
pub mod engine;
pub mod error;
pub mod google;
pub mod imap;
pub mod keyring;
pub mod message;
mod outbox;
pub mod secret;
pub mod smtp;
pub mod store;
pub mod sync;
mod tls;
pub mod unsubscribe;

pub use error::{Error, Result};
pub use secret::Secret;

pub const APP_ID: &str = "io.github.michaelmassoni.Chainmail";
/// The app was called Satchel until 2026-12-29. Its sign-ins and files are carried over.
pub const FORMER_APP_ID: &str = "io.github.michaelmassoni.Satchel";
