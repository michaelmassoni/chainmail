//! Finds a domain's mail servers from the email address.
//!
//! The answers are only suggestions. The setup screen shows them before any password is sent,
//! because DNS replies can be forged.

use std::time::Duration;

use hickory_resolver::Resolver;
use hickory_resolver::proto::rr::RecordType;

use crate::accounts::{Security, Server};
use crate::tls;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub username: String,
    pub imap: Server,
    pub smtp: Server,
}

/// Tries the domain's own settings, then DNS records, then Mozilla's public list. Mozilla is
/// sent only a domain, never the address. `None` means the user has to type the servers in.
pub async fn find(address: &str) -> Option<Found> {
    let (_, domain) = address.rsplit_once('@')?;
    let domain = domain.to_lowercase();
    tls::init();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .https_only(true)
        .build()
        .ok()?;
    let own = [
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml"),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
    ];
    for url in own {
        if let Some(found) = fetch(&http, &url, address).await {
            return Some(found);
        }
    }
    if let Some(found) = from_srv(address, &domain).await {
        return Some(found);
    }
    // A custom domain is rarely listed itself, but whoever runs its mail server often is.
    let mut domains = vec![domain.clone()];
    if let Some(host) = lowest(&lookup(&domain, RecordType::MX).await, 2) {
        let labels: Vec<&str> = host.split('.').collect();
        for keep in [3, 2] {
            if labels.len() >= keep {
                domains.push(labels[labels.len() - keep..].join("."));
            }
        }
    }
    domains.dedup();
    for domain in domains {
        let url = format!("https://autoconfig.thunderbird.net/v1.1/{domain}");
        if let Some(found) = fetch(&http, &url, address).await {
            return Some(found);
        }
    }
    None
}

async fn fetch(http: &reqwest::Client, url: &str, address: &str) -> Option<Found> {
    let reply = http.get(url).send().await.ok()?.error_for_status().ok()?;
    if reply.content_length().is_some_and(|n| n > 256 * 1024) {
        return None;
    }
    parse(&reply.text().await.ok()?, address)
}

/// Reads Mozilla's autoconfig format, skipping unencrypted servers.
fn parse(xml: &str, address: &str) -> Option<Found> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let pick = |tag: &str, kind: &str, allow_starttls: bool| {
        doc.descendants()
            .filter(|n| n.has_tag_name(tag) && n.attribute("type") == Some(kind))
            .find_map(|n| {
                let text = |name: &str| {
                    n.children()
                        .find(|c| c.has_tag_name(name))
                        .and_then(|c| c.text())
                        .map(str::trim)
                };
                let security = match text("socketType")? {
                    "SSL" => Security::Tls,
                    "STARTTLS" if allow_starttls => Security::StartTls,
                    _ => return None,
                };
                let server = Server {
                    host: fill(text("hostname")?, address),
                    port: text("port")?.parse().ok()?,
                    security,
                };
                let username = fill(text("username").unwrap_or("%EMAILADDRESS%"), address);
                Some((server, username))
            })
    };
    let (imap, username) = pick("incomingServer", "imap", false)?;
    let (smtp, _) = pick("outgoingServer", "smtp", true)?;
    Some(Found {
        username,
        imap,
        smtp,
    })
}

fn fill(template: &str, address: &str) -> String {
    let (local, domain) = address.rsplit_once('@').unwrap_or((address, ""));
    template
        .replace("%EMAILADDRESS%", address)
        .replace("%EMAILLOCALPART%", local)
        .replace("%EMAILDOMAIN%", domain)
}

async fn from_srv(address: &str, domain: &str) -> Option<Found> {
    let server = async |service: &str, security| {
        let records = lookup(&format!("_{service}._tcp.{domain}"), RecordType::SRV).await;
        let host = lowest(&records, 4)?;
        let record = records
            .iter()
            .find(|r| r[3].trim_end_matches('.') == host)?;
        Some(Server {
            host,
            port: record[2].parse().ok()?,
            security,
        })
    };
    let imap = server("imaps", Security::Tls).await?;
    let smtp = match server("submissions", Security::Tls).await {
        Some(found) => found,
        None => server("submission", Security::StartTls).await?,
    };
    Some(Found {
        username: address.to_owned(),
        imap,
        smtp,
    })
}

/// The records' fields as text, for example `["10", "mail.example.com."]` for an MX record.
async fn lookup(name: &str, kind: RecordType) -> Vec<Vec<String>> {
    let Ok(Ok(resolver)) = Resolver::builder_tokio().map(|b| b.build()) else {
        return Vec::new();
    };
    // The final dot stops the machine's search domains being tried.
    let Ok(reply) = resolver.lookup(format!("{name}."), kind).await else {
        return Vec::new();
    };
    reply
        .answers()
        .iter()
        .filter(|r| r.record_type() == kind)
        .map(|r| {
            r.data
                .to_string()
                .split_whitespace()
                .map(str::to_owned)
                .collect()
        })
        .collect()
}

/// The host of the record with the lowest priority number. A bare `.` means "no such service".
fn lowest(records: &[Vec<String>], fields: usize) -> Option<String> {
    records
        .iter()
        .filter(|r| r.len() == fields)
        .min_by_key(|r| r[0].parse::<u16>().unwrap_or(u16::MAX))
        .map(|r| r[fields - 1].trim_end_matches('.').to_lowercase())
        .filter(|host| !host.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<clientConfig version="1.1"><emailProvider id="x">
      <incomingServer type="pop3"><hostname>pop.example.com</hostname><port>995</port>
        <socketType>SSL</socketType><username>%EMAILADDRESS%</username></incomingServer>
      <incomingServer type="imap"><hostname>plain.example.com</hostname><port>143</port>
        <socketType>plain</socketType></incomingServer>
      <incomingServer type="imap"><hostname>imap.%EMAILDOMAIN%</hostname><port>993</port>
        <socketType>SSL</socketType><username>%EMAILLOCALPART%</username></incomingServer>
      <outgoingServer type="smtp"><hostname>smtp.example.com</hostname><port>587</port>
        <socketType>STARTTLS</socketType></outgoingServer>
    </emailProvider></clientConfig>"#;

    #[test]
    fn picks_encrypted_imap_and_fills_in_the_address() {
        let found = parse(XML, "ann@example.org").unwrap();
        assert_eq!(found.imap.host, "imap.example.org");
        assert_eq!(found.username, "ann");
        assert_eq!(found.smtp.security, Security::StartTls);
    }

    #[test]
    fn never_suggests_an_unencrypted_server() {
        let xml = XML.replace(
            "<socketType>SSL</socketType>",
            "<socketType>plain</socketType>",
        );
        assert_eq!(parse(&xml, "ann@example.org"), None);
    }

    /// Looks up real providers, by their public domains only.
    #[tokio::test]
    #[ignore = "needs the internet"]
    async fn finds_real_providers() {
        let (srv, listed, none) = tokio::join!(
            find("someone@fastmail.com"),
            find("someone@gmx.net"),
            find("someone@nothing.invalid")
        );
        assert_eq!(srv.unwrap().imap.host, "imap.fastmail.com");
        assert_eq!(listed.unwrap().imap.host, "imap.gmx.net");
        assert_eq!(none, None);
        let mx = lookup("fastmail.com", RecordType::MX).await;
        assert!(lowest(&mx, 2).unwrap().contains('.'), "{mx:?}");
    }

    #[test]
    fn prefers_the_lowest_priority_number() {
        let row = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let records = [row("20 b.example."), row("5 A.example.")];
        assert_eq!(lowest(&records, 2).unwrap(), "a.example");
        assert_eq!(lowest(&[row("0 0 0 .")], 4), None);
    }
}
