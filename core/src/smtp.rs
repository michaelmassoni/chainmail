use std::time::Duration;

use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::{AsyncSmtpTransport, Tokio1Executor};

use crate::accounts::{Security, Server};
use crate::{Error, Result, Secret, tls};

pub type Mailer = AsyncSmtpTransport<Tokio1Executor>;

const TIMEOUT: Option<Duration> = Some(Duration::from_secs(30));

/// Gmail's server, signing in with an access token.
pub fn gmail(address: &str, access_token: &Secret) -> Result<Mailer> {
    tls::init();
    Ok(Mailer::relay("smtp.gmail.com")?
        .credentials(credentials(address, access_token))
        .authentication(vec![Mechanism::Xoauth2])
        .timeout(TIMEOUT)
        .build())
}

/// Any other server. Both kinds of security refuse to carry on unencrypted.
pub fn password(server: &Server, username: &str, password: &Secret) -> Result<Mailer> {
    tls::init();
    let builder = match server.security {
        Security::Tls => Mailer::relay(&server.host)?,
        Security::StartTls => Mailer::starttls_relay(&server.host)?,
    };
    Ok(builder
        .port(server.port)
        .credentials(credentials(username, password))
        .timeout(TIMEOUT)
        .build())
}

fn credentials(username: &str, secret: &Secret) -> Credentials {
    Credentials::new(username.to_owned(), secret.expose().to_owned())
}

/// Connects and signs in without sending anything.
pub async fn check(mailer: &Mailer) -> Result<()> {
    match mailer.test_connection().await {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::Disconnected),
        Err(e) if e.is_permanent() => Err(Error::AuthRejected(e.to_string())),
        Err(e) => Err(e.into()),
    }
}
