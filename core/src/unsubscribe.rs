//! Leaving a mailing list, the way its sender offers in the message's headers.

use std::time::Duration;

use url::Url;

use crate::message::{self, headers};
use crate::{Error, Result, tls};

/// How a sender lets you unsubscribe, the easiest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    /// Chainmail can ask by itself (RFC 8058).
    Ask(Url),
    /// A page to open in the browser.
    Page(Url),
}

/// `None` if there's no link to leave by. Many senders only put one in the message itself.
pub fn way(raw: &[u8]) -> Option<Way> {
    let list = headers(raw, "List-Unsubscribe").into_iter().next();
    let is_list = list.is_some();
    let links: Vec<String> = list
        .unwrap_or_default()
        .split('<')
        .skip(1)
        .filter_map(|part| part.split_once('>'))
        // Long links are broken over lines.
        .map(|(link, _)| link.split_whitespace().collect())
        .collect();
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
    secure
        .or_else(|| web("http"))
        .or_else(|| {
            // In an answer or a forward, the link belongs to whoever got the original.
            let meta = message::meta(raw);
            let subject = meta.subject.to_lowercase();
            let passed_on = !meta.references.is_empty()
                || ["re:", "fwd:", "fw:"]
                    .iter()
                    .any(|p| subject.starts_with(p));
            (is_list || !passed_on)
                .then(|| link_in(&message::body(raw)))
                .flatten()
        })
        .map(Way::Page)
}

/// Nothing on your own network.
fn is_public(url: &Url) -> bool {
    url.domain().is_some_and(|d| d.contains('.'))
}

/// The link in the message itself, going by what it says or where it goes. It's usually at the end.
fn link_in(body: &message::Body) -> Option<Url> {
    let leaves = |text: &str| {
        let text = text.to_ascii_lowercase();
        ["unsubscribe", "opt out", "opt-out", "optout"]
            .iter()
            .any(|w| text.contains(w))
    };
    let usable = |link: &str| {
        let url = Url::parse(link.trim()).ok()?;
        (matches!(url.scheme(), "http" | "https") && is_public(&url)).then_some(url)
    };
    let Some(html) = &body.html else {
        let lines = body.text.lines().rev();
        return lines.filter(|line| leaves(line)).find_map(|line| {
            let (start, end) = message::find_link(line)?;
            usable(&line[start..end])
        });
    };
    // Same length as the original, so places in one are places in the other.
    let lower = html.to_ascii_lowercase();
    let mut found = None;
    for (at, _) in lower.match_indices("<a") {
        let Some(tag) = lower[at..].find('>').map(|n| at + n) else {
            break;
        };
        if !lower[at + 2..].starts_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let end = lower[tag..].find("</a").map_or(lower.len(), |n| tag + n);
        let words: String = html[tag..end]
            .split('<')
            .filter_map(|part| part.split_once('>').map(|(_, text)| text))
            .collect::<Vec<_>>()
            .join(" ");
        let link = href(&html[at..tag]).unwrap_or_default();
        if (leaves(&words) || leaves(&link))
            && let Some(url) = usable(&link)
        {
            found = Some(url);
        }
    }
    found
}

/// Where a link's opening tag leads.
fn href(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let at = lower.match_indices("href").find_map(|(at, name)| {
        let apart = lower[..at].ends_with(|c: char| c.is_whitespace() || c == '"' || c == '\'');
        let rest = tag[at + name.len()..].trim_start();
        rest.strip_prefix('=').filter(|_| apart)
    })?;
    let at = at.trim_start();
    let link = match at.chars().next()? {
        quote @ ('"' | '\'') => at[1..].split(quote).next()?,
        _ => at.split_whitespace().next()?,
    };
    Some(link.replace("&amp;", "&").replace("&#38;", "&"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const SIGNED: &str = "Authentication-Results: mx.example.org; dkim=pass header.d=shop.example\r\n\
        DKIM-Signature: v=1; d=shop.example; h=From:Subject:List-Unsubscribe:\r\n List-Unsubscribe-Post; b=x\r\n";
    const POST: &str = "List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n";

    fn found(headers: &str) -> Option<Way> {
        way(format!("{headers}Subject: Sale\r\n\r\nNothing to leave").as_bytes())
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
    fn falls_back_on_the_link_in_the_message() {
        const LIST: &str = "List-Unsubscribe: <mailto:leave@shop.example>\r\n";
        let found_with = |head: &str, kind: &str, body: &str| {
            let raw = format!("{head}Content-Type: text/{kind}\r\n\r\n{body}");
            way(raw.as_bytes()).map(|way| match way {
                Way::Page(url) => url.to_string(),
                Way::Ask(_) => panic!("it can't be asked"),
            })
        };
        let found = |kind: &str, body: &str| {
            // The headers needn't mention a list at all.
            let found = found_with(LIST, kind, body);
            assert_eq!(found, found_with("", kind, body));
            found
        };
        let link = Some("https://shop.example/x?a=1&b=2".to_owned());
        for html in [
            "<abbr>x</abbr><a class=b HREF='https://shop.example/x?a=1&amp;b=2'>\n<b>Unsubscribe</b> here</a>",
            "<a data-href=\"https://no.example\" href=\"https://shop.example/x?a=1&amp;b=2\">É Opt out</a><p>é</p>",
            "<a href=https://shop.example/unsubscribe/old>x</a><a href=https://shop.example/x?a=1&b=2 >Unsubscribe</a><a href=https://shop.example/>Shop</a>",
        ] {
            assert_eq!(found("html", html), link, "{html}");
        }
        let there = Some("https://shop.example/unsubscribe/7".to_owned());
        let html = "<a href=\"https://shop.example/unsubscribe/7\">Click here</a>";
        assert_eq!(found("html", html), there);
        let text = "Shop: https://shop.example\r\nUnsubscribe: https://shop.example/unsubscribe/7.";
        assert_eq!(found("plain", text), there);
        // Passed on by somebody, it would unsubscribe them.
        for head in ["Subject: Fwd: Sale\r\n", "In-Reply-To: <a@b>\r\n"] {
            assert_eq!(found_with(head, "plain", text), None);
            let list = format!("{LIST}{head}");
            assert_eq!(found_with(&list, "plain", text), there);
        }
        // Never an email to write, or a link that isn't a website.
        for html in [
            "Unsubscribe",
            "<a href=\"mailto:leave@shop.example\">Unsubscribe</a>",
            "<a href=\"javascript:x\">Unsubscribe</a><a>Unsubscribe</a><a",
            "<a href=\"https://router/unsubscribe\">Unsubscribe</a>",
        ] {
            assert_eq!(found("html", html), None, "{html}");
        }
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
        for private in ["cookie", "authorization", "referer", "chainmail"] {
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
