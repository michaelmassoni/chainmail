use std::time::Duration;

use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::{AsyncSmtpTransport, Tokio1Executor};

use crate::{Error, Result, Secret, tls};

pub type Mailer = AsyncSmtpTransport<Tokio1Executor>;

/// Gmail's server, signing in with an access token.
pub fn gmail(address: &str, access_token: &Secret) -> Result<Mailer> {
    tls::init();
    Ok(Mailer::relay("smtp.gmail.com")?
        .credentials(Credentials::new(
            address.to_owned(),
            access_token.expose().to_owned(),
        ))
        .authentication(vec![Mechanism::Xoauth2])
        .timeout(Some(Duration::from_secs(30)))
        .build())
}

/// Connects and signs in without sending anything.
pub async fn check(mailer: &Mailer) -> Result<()> {
    if mailer.test_connection().await? {
        Ok(())
    } else {
        Err(Error::Disconnected)
    }
}
