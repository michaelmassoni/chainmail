//! Leaving a mailing list, the way its sender offers in the message's headers.

use std::time::Duration;

use url::Url;

use crate::accounts::Account;
use crate::compose::{self, Draft};
use crate::message::headers;
use crate::{Error, Result, tls};

/// How a sender lets you unsubscribe, the easiest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    /// Satchel can ask by itself (RFC 8058).
    Ask(Url),
    /// A page to open in the browser.
    Page(Url),
    /// A `mailto:` link for a message to send.
    Write(String),
}

/// `None` if the sender offers nothing that Satchel can use.
pub fn way(raw: &[u8]) -> Option<Way> {
    let list = headers(raw, "List-Unsubscribe").into_iter().next()?;
    let links: Vec<String> = list
        .split('<')
        .skip(1)
        .filter_map(|part| part.split_once('>'))
        // Long links are broken over lines.
        .map(|(link, _)| link.split_whitespace().collect())
        .collect();
    let is_public = |url: &Url| url.domain().is_some_and(|d| d.contains('.'));
    let web = |scheme: &str| {
        let urls = links.iter().filter_map(|l| Url::parse(l).ok());
        urls.filter(is_public).find(|url| url.scheme() == scheme)
    };
    let secure = web("https");
    if let Some(url) = &secure
        && is_signed(raw)
        && headers(raw, "List-Unsubscribe-Post")
            .iter()
            .any(|v| v.trim().eq_ignore_ascii_case("List-Unsubscribe=One-Click"))
    {
        return Some(Way::Ask(url.clone()));
    }
    let letter = links
        .iter()
        .find(|l| l.to_ascii_lowercase().starts_with("mailto:"));
    secure
        .or_else(|| web("http"))
        .map(Way::Page)
        .or_else(|| letter.cloned().map(Way::Write))
}

/// The standard asks for this before anything is sent: otherwise somebody else could have added the
/// link to the message.
fn is_signed(raw: &[u8]) -> bool {
    let checked = headers(raw, "Authentication-Results");
    let passed = checked
        .first()
        .is_some_and(|r| r.to_lowercase().contains("dkim=pass"));
    let covered = |signature: &String| {
        let signature: String = signature.to_lowercase().split_whitespace().collect();
        signature
            .split(';')
            .filter_map(|tag| tag.strip_prefix("h="))
            .any(|names| {
                ["list-unsubscribe", "list-unsubscribe-post"]
                    .iter()
                    .all(|wanted| names.split(':').any(|name| name == *wanted))
            })
    };
    passed && headers(raw, "DKIM-Signature").iter().any(covered)
}

/// Asks the sender's website to stop. Only after the user has said yes, and only once.
pub(crate) async fn ask(url: Url) -> Result<()> {
    if url.scheme() != "https" {
        return Err(Error::Refused("the link isn't secure".into()));
    }
    post(url).await
}

async fn post(url: Url) -> Result<()> {
    tls::init();
    // A new client each time has no cookies, and says nothing about who's asking.
    let reply = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(url)
        .form(&[("List-Unsubscribe", "One-Click")])
        .send()
        .await
        // The link can identify you, so it stays out of messages.
        .map_err(reqwest::Error::without_url)?;
    if reply.status().is_success() {
        return Ok(());
    }
    Err(Error::Refused(format!(
        "the site refused ({}). Use the link in the message",
        reply.status().as_u16()
    )))
}

/// The message to send for [`Way::Write`], from the address that's on the list.
pub fn letter(account: &Account, raw: &[u8], link: &str) -> Draft {
    let mut unsigned = account.clone();
    unsigned.settings.signature.clear();
    let mut draft = compose::mailto(&unsigned, link);
    draft.from = compose::sent_to(account, raw);
    if draft.subject.is_empty() {
        draft.subject = "Unsubscribe".into();
    }
    draft
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{Login, Settings};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const SIGNED: &str = "Authentication-Results: mx.example.org; dkim=pass header.d=shop.example\r\n\
        DKIM-Signature: v=1; d=shop.example; h=From:Subject:List-Unsubscribe:\r\n List-Unsubscribe-Post; b=x\r\n";
    const POST: &str = "List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n";

    fn found(headers: &str) -> Option<Way> {
        way(
            format!("{headers}Subject: Sale\r\n\r\nList-Unsubscribe: <https://no.example>")
                .as_bytes(),
        )
    }

    #[test]
    fn finds_the_easiest_way_that_is_safe() {
        let both = "List-Unsubscribe: <mailto:leave@shop.example>,\r\n <https://shop.example/u?id=\r\n 1>\r\n";
        let url = || Url::parse("https://shop.example/u?id=1").unwrap();
        assert_eq!(
            found(&format!("{SIGNED}{both}{POST}")),
            Some(Way::Ask(url()))
        );
        // Not signed, signed without the links, or not offered: you decide on the website.
        let partly = SIGNED.replace("\r\n List-Unsubscribe-Post", "Date");
        let failed = SIGNED.replace("dkim=pass", "dkim=fail");
        for start in [String::new(), partly, failed] {
            let way = found(&format!("{start}{both}{POST}"));
            assert_eq!(way, Some(Way::Page(url())), "{start}");
        }
        assert_eq!(found(&format!("{SIGNED}{both}")), Some(Way::Page(url())));
        let mail = "List-Unsubscribe: <MAILTO:leave@shop.example?subject=Stop>\r\n";
        let link = "MAILTO:leave@shop.example?subject=Stop".to_owned();
        assert_eq!(
            found(&format!("{SIGNED}{mail}{POST}")),
            Some(Way::Write(link))
        );
        for bad in [
            "",
            "List-Unsubscribe: none\r\n",
            "List-Unsubscribe: <javascript:alert(1)>, <file:///etc/passwd>\r\n",
            // Nothing on your own network.
            "List-Unsubscribe: <https://192.168.1.1/off>, <https://router/off>\r\n",
        ] {
            assert_eq!(found(&format!("{SIGNED}{bad}{POST}")), None, "{bad}");
        }
    }

    #[test]
    fn writes_from_the_address_on_the_list() {
        let account = Account {
            address: "ann@example.org".into(),
            login: Login::Google,
            settings: Settings {
                signature: "Ann".into(),
                any_address: true,
                ..Settings::default()
            },
        };
        let raw = b"To: shop@example.org\r\n\r\nSale";
        let draft = letter(&account, raw, "mailto:leave@shop.example");
        assert_eq!(draft.from, "shop@example.org");
        assert_eq!(draft.to, "leave@shop.example");
        assert_eq!(
            (draft.subject.as_str(), draft.body.trim()),
            ("Unsubscribe", "")
        );
    }

    #[tokio::test]
    async fn asks_once_and_says_nothing_else() {
        let ask_with = async |reply: &'static str| {
            let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/u?id=1", server.local_addr().unwrap());
            let serve = tokio::spawn(async move {
                let (mut stream, _) = server.accept().await.unwrap();
                let (mut seen, mut part) = (Vec::new(), [0; 1024]);
                while !seen.ends_with(b"=One-Click") {
                    let n = stream.read(&mut part).await.unwrap();
                    assert!(n > 0, "it stopped early");
                    seen.extend(&part[..n]);
                }
                stream.write_all(reply.as_bytes()).await.unwrap();
                drop(stream);
                // Neither a redirect nor a failure leads to another request.
                let again = tokio::time::timeout(Duration::from_millis(200), server.accept());
                assert!(again.await.is_err());
                String::from_utf8(seen).unwrap().to_lowercase()
            });
            let result = post(Url::parse(&url).unwrap()).await;
            (result, serve.await.unwrap())
        };
        let (result, seen) = ask_with("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
        result.unwrap();
        assert!(seen.starts_with("post /u?id=1 "), "{seen}");
        assert!(
            seen.ends_with("\r\n\r\nlist-unsubscribe=one-click"),
            "{seen}"
        );
        for private in ["cookie", "authorization", "referer", "satchel"] {
            assert!(!seen.contains(private), "{private}");
        }
        for reply in [
            "HTTP/1.1 302 Found\r\nlocation: /again\r\ncontent-length: 0\r\n\r\n",
            "HTTP/1.1 500 Oops\r\ncontent-length: 0\r\n\r\n",
        ] {
            assert!(ask_with(reply).await.0.is_err());
        }
        let plain = Url::parse("http://shop.example/u").unwrap();
        assert!(ask(plain).await.is_err());
    }
}
