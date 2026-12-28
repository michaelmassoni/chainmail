use std::sync::{Arc, Once};

use rustls_platform_verifier::ConfigVerifierExt;
use tokio::net::TcpStream;
use tokio_rustls::{TlsConnector, client::TlsStream};

use crate::{Error, Result};

/// Everything uses the `aws-lc-rs` provider; reqwest is built without one of its own.
pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // An error means a provider is already installed, which is just as good.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

/// Connects with TLS from the first byte, checked against the system's certificates.
pub async fn connect(host: &str, port: u16) -> Result<TlsStream<TcpStream>> {
    init();
    let config =
        rustls::ClientConfig::with_platform_verifier().map_err(|e| Error::Tls(e.to_string()))?;
    let name = rustls::pki_types::ServerName::try_from(host.to_owned())
        .map_err(|e| Error::Tls(e.to_string()))?;
    let tcp = TcpStream::connect((host, port)).await?;
    tcp.set_nodelay(true)?;
    Ok(TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs the internet: `cargo test -- --ignored`. Signs in to nothing.
    #[tokio::test]
    #[ignore = "needs the internet"]
    async fn trusts_gmail_and_rejects_bad_certificates() {
        connect("imap.gmail.com", 993).await.unwrap();
        assert!(connect("wrong.host.badssl.com", 443).await.is_err());
        assert!(connect("self-signed.badssl.com", 443).await.is_err());
    }
}
