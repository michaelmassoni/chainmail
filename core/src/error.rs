pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("that file isn't a Google desktop app client: {0}")]
    BadClientFile(String),
    #[error("sign-in was cancelled or refused: {0}")]
    SignInRefused(String),
    #[error("sign-in timed out")]
    SignInTimedOut,
    #[error("Google didn't grant access to mail; tick the Gmail permission when signing in")]
    MailScopeMissing,
    /// The saved sign-in no longer works. Local mail is still fine; ask the user to sign in again.
    #[error("the saved sign-in has expired or been revoked; sign in again")]
    SignInExpired,
    #[error("unexpected reply from Google: {0}")]
    Google(String),
    #[error("the server rejected the sign-in: {0}")]
    AuthRejected(String),
    #[error("the server took too long to answer")]
    Timeout,
    #[error("connection closed by the server")]
    Disconnected,
    #[error("network error: {0}")]
    Network(#[from] std::io::Error),
    #[error("web request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("secure connection failed: {0}")]
    Tls(String),
    #[error("IMAP error: {0}")]
    Imap(#[from] async_imap::error::Error),
    #[error("“{0}” isn't an email address")]
    BadAddress(String),
    #[error("add someone to send it to")]
    NoRecipients,
    #[error("the message couldn't be put together: {0}")]
    Unsendable(String),
    /// The connection is fine, but the server won't do this.
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    BadFolderName(&'static str),
    #[error("SMTP error: {0}")]
    Smtp(#[from] lettre::transport::smtp::Error),
    #[error("local storage error: {0}")]
    Store(#[from] rusqlite::Error),
    #[error("couldn't read the settings file: {0}")]
    Settings(String),
    #[error(
        "Satchel, as Chainmail used to be called, is still open. Quit it, then open Chainmail again"
    )]
    FormerAppOpen,
    #[error("couldn't reach the saved passwords: {0}")]
    Vault(String),
    #[cfg(not(target_os = "android"))]
    #[error("keyring error: {0}")]
    Keyring(#[from] oo7::Error),
}

impl Error {
    /// Signing in failed in a way that trying again won't fix.
    pub fn is_sign_in(&self) -> bool {
        #[cfg(not(target_os = "android"))]
        if matches!(self, Self::Keyring(_)) {
            return true;
        }
        matches!(self, Self::SignInExpired | Self::AuthRejected(_))
    }

    /// The server understood and said no, so asking again won't help.
    pub fn is_refusal(&self) -> bool {
        use async_imap::error::Error as Imap;
        matches!(
            self,
            Self::Refused(_) | Self::Imap(Imap::No(_) | Imap::Bad(_))
        )
    }
}
