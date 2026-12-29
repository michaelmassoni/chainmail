//! Turning raw mail into what the app shows.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mail_parser::{AddressList, Message, MessageParser, MessagePart};

use crate::compose::File;

/// What the list and threading need, worked out once when a message arrives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub message_id: Option<String>,
    /// Message IDs this one answers, from `References` and `In-Reply-To`.
    pub references: Vec<String>,
    pub subject: String,
    pub from_name: String,
    pub from_address: String,
    pub to: String,
    pub preview: String,
    pub has_attachments: bool,
}

/// What the reading pane needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Body {
    pub text: String,
    /// Only set if the sender included HTML. Embedded images are already filled in.
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// Pass to [`attachment`] to get the contents.
    pub index: usize,
    pub name: String,
    /// Its type, such as `image/png`, as claimed by the sender.
    pub kind: String,
    pub size: usize,
}

const PREVIEW: usize = 160;

pub fn meta(raw: &[u8]) -> Meta {
    let Some(m) = MessageParser::default().parse(raw) else {
        return Meta::default();
    };
    let from = m.from().and_then(|a| a.first());
    let from_address = from.and_then(|a| a.address()).unwrap_or_default();
    let mut references: Vec<String> = Vec::new();
    for list in [m.references(), m.in_reply_to()].into_iter().flatten() {
        references.extend(list.iter().filter(|id| usable(id)).map(str::to_owned));
    }
    references.dedup();
    Meta {
        message_id: m.message_id().filter(|id| usable(id)).map(str::to_owned),
        references,
        subject: one_line(m.subject().unwrap_or_default(), 500),
        from_name: one_line(
            from.and_then(|a| a.name())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(from_address),
            200,
        ),
        from_address: from_address.to_owned(),
        to: m.to().map(names).unwrap_or_default(),
        preview: one_line(&m.body_text(0).unwrap_or_default(), PREVIEW),
        has_attachments: !attachment_parts(&m).is_empty(),
    }
}

/// Broken senders write IDs like `<>` or `<@host>`. Threading on those would join strangers' mail.
pub(crate) fn usable(id: &str) -> bool {
    let id = id.trim();
    !id.is_empty() && !id.starts_with('@') && !id.ends_with('@')
}

fn html_of(m: &Message<'_>) -> Option<String> {
    m.html_body()
        .any(|p| p.is_content_type("text", "html"))
        .then(|| m.html_bodies().collect::<Vec<_>>().join("<hr>"))
}

/// A message's HTML as the sender wrote it, for forwarding, with the pictures it refers to.
pub(crate) struct Original {
    pub html: String,
    /// Each with its `Content-ID`.
    pub images: Vec<(String, File)>,
}

pub(crate) fn original(raw: &[u8]) -> Option<Original> {
    let m = MessageParser::default().parse(raw)?;
    let html = html_of(&m)?;
    let images = m
        .parts()
        .filter_map(|p| Some((bare(p.content_id()?).to_owned(), p)))
        .filter(|(id, _)| {
            !id.is_empty() && !id.contains(|c: char| c.is_whitespace() || "<>".contains(c))
        })
        .filter(|(id, _)| html.contains(&format!("cid:{id}")))
        .map(|(id, p)| {
            let file = File {
                name: file_name(&p),
                kind: kind(&p),
                data: p.decoded().into_owned(),
            };
            (id, file)
        })
        .collect();
    Some(Original { html, images })
}

/// The words to search for a message by: its subject, who it's from and to, and its text along
/// with the names of attachments.
pub(crate) fn searchable(raw: &[u8]) -> (String, String, String) {
    const LIMIT: usize = 200_000;
    let Some(m) = MessageParser::default().parse(raw) else {
        return Default::default();
    };
    let mut people = String::new();
    for list in [m.from(), m.to(), m.cc()].into_iter().flatten() {
        for person in list.mailboxes() {
            for part in [person.name(), person.address()].into_iter().flatten() {
                people.push_str(part);
                people.push(' ');
            }
        }
    }
    let mut text = String::new();
    for part in m.text_bodies() {
        text.extend(part.chars().take(LIMIT));
        text.push('\n');
    }
    for part in attachment_parts(&m) {
        text.push_str(&file_name(&part));
        text.push('\n');
    }
    (m.subject().unwrap_or_default().to_owned(), people, text)
}

fn kind(part: &MessagePart<'_>) -> String {
    part.content_type().map_or_else(
        || "application/octet-stream".into(),
        |c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("octet-stream")),
    )
}

pub fn body(raw: &[u8]) -> Body {
    let Some(m) = MessageParser::default().parse(raw) else {
        return Body {
            text: String::from_utf8_lossy(raw).into_owned(),
            ..Body::default()
        };
    };
    let html = html_of(&m).map(|html| embed_images(&m, html));
    Body {
        text: m.text_bodies().collect::<Vec<_>>().join("\n\n"),
        html,
        attachments: attachment_parts(&m)
            .iter()
            .enumerate()
            .map(|(index, part)| Attachment {
                index,
                name: file_name(part),
                kind: kind(part),
                size: part.decoded_len(),
            })
            .collect(),
    }
}

/// The contents of one attachment.
pub fn attachment(raw: &[u8], index: usize) -> Option<Vec<u8>> {
    let m = MessageParser::default().parse(raw)?;
    let parts = attachment_parts(&m);
    Some(parts.get(index)?.decoded().into_owned())
}

/// Attachments, leaving out images that the HTML already shows in place.
fn attachment_parts<'a>(m: &'a Message<'_>) -> Vec<MessagePart<'a>> {
    let html: String = m.html_bodies().collect();
    m.attachments()
        .filter(|p| {
            p.content_id()
                .is_none_or(|id| !html.contains(&format!("cid:{}", bare(id))))
        })
        .collect()
}

fn bare(content_id: &str) -> &str {
    content_id.trim_matches(['<', '>'])
}

/// Swaps `cid:` links for the images themselves, so showing them needs no network or files.
fn embed_images(m: &Message<'_>, mut html: String) -> String {
    let mut images: Vec<_> = m
        .parts()
        .filter_map(|p| Some((format!("cid:{}", bare(p.content_id()?)), p)))
        .filter(|(link, _)| link.len() > 4)
        .collect();
    // Longest first, in case one ID is the start of another.
    images.sort_by_key(|(link, _)| std::cmp::Reverse(link.len()));
    for (link, part) in images {
        let Some(kind) = part.content_type().filter(|c| c.ctype() == "image") else {
            continue;
        };
        if html.contains(&link) {
            let subtype: String = kind
                .subtype()
                .unwrap_or("png")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || "+-.".contains(*c))
                .collect();
            let data = STANDARD.encode(part.decoded());
            html = html.replace(&link, &format!("data:image/{subtype};base64,{data}"));
        }
    }
    html
}

/// Turns every tag that could act outside the content policy into a comment. A `link` can open a
/// connection without loading anything, a `meta` can navigate or turn on early name lookups, and a
/// frame can hide either of them in an attribute. Mail loses nothing: the policy already forbids
/// what else they do. HTML has no other way to write the start of a tag, so text is enough here.
fn without_hints(html: &str) -> String {
    const TAGS: [&str; 7] = ["link", "meta", "base", "iframe", "frame", "object", "embed"];
    let mut safe = String::with_capacity(html.len() + 64);
    let mut pieces = html.split('<');
    safe.push_str(pieces.next().unwrap_or_default());
    for piece in pieces {
        safe.push('<');
        let starts = |tag: &str| {
            piece
                .get(..tag.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(tag))
        };
        if TAGS.iter().any(|tag| starts(tag)) {
            safe.push('!');
        }
        safe.push_str(piece);
    }
    safe
}

/// Wraps a sender's HTML with a policy that forbids everything except inline styles and embedded
/// images, plus remote images if the user asked for them. The policy comes first, so nothing in
/// the message can load before it applies.
pub fn html_page(html: &str, remote_images: bool) -> String {
    let html = without_hints(html);
    let images = if remote_images {
        "data: https: http:"
    } else {
        "data:"
    };
    format!(
        "<!doctype html><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; \
         style-src 'unsafe-inline'; img-src {images}; form-action 'none'; base-uri 'none'\">\
         <meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><style>:root{{color-scheme:light}}\
         body{{font-family:sans-serif;margin:16px;overflow-wrap:break-word}}\
         img{{max-width:100%}}</style>{html}"
    )
}

/// Whether "Load images" would do anything.
pub fn has_remote_images(html: &str) -> bool {
    let html = html.to_ascii_lowercase();
    let after = |start: &str| {
        html.match_indices(start).any(|(i, _)| {
            let rest = html[i + start.len()..].trim_start_matches([' ', '"', '\'', '=', '(']);
            rest.starts_with("http:") || rest.starts_with("https:") || rest.starts_with("//")
        })
    };
    after("src") || after("srcset") || after("url") || after("background")
}

/// The first header with this name, unfolded but otherwise as written.
pub(crate) fn header(raw: &[u8], name: &str) -> Option<String> {
    headers(raw, name).into_iter().next()
}

/// Every header with this name, the topmost first.
pub(crate) fn headers(raw: &[u8], name: &str) -> Vec<String> {
    let (mut found, mut wanted) = (Vec::<String>::new(), false);
    for line in raw.split(|b| *b == b'\n') {
        let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line));
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if let Some(value) = found.last_mut().filter(|_| wanted) {
                value.push_str(&line);
            }
            continue;
        }
        let value = line
            .split_once(':')
            .filter(|(key, _)| key.eq_ignore_ascii_case(name));
        wanted = value.is_some();
        found.extend(value.map(|(_, rest)| rest.to_owned()));
    }
    found
}

/// When the sender says it was written.
pub fn date(raw: &[u8]) -> Option<i64> {
    let message = MessageParser::default().parse(raw)?;
    Some(message.date()?.to_timestamp())
}

/// Your mail server found that the sender's address is probably forged. The first result is the
/// one it added; any others came with the message.
pub fn looks_forged(raw: &[u8]) -> bool {
    header(raw, "Authentication-Results").is_some_and(|r| r.to_lowercase().contains("dmarc=fail"))
}

/// A stretch of plain text that looks or acts differently from what's around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    pub quoted: bool,
    pub link: bool,
}

/// Splits plain text into quotes, links and the rest.
pub fn pieces(text: &str) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut add = |text: &str, quoted: bool, link: bool| match pieces.last_mut() {
        _ if text.is_empty() => {}
        Some(last) if !link && !last.link && last.quoted == quoted => last.text.push_str(text),
        _ => pieces.push(Piece {
            text: text.to_owned(),
            quoted,
            link,
        }),
    };
    for line in text.split_inclusive('\n') {
        let quoted = line.starts_with('>');
        let mut rest = line;
        while let Some((start, end)) = find_link(rest) {
            add(&rest[..start], quoted, false);
            add(&rest[start..end], quoted, true);
            rest = &rest[end..];
        }
        add(rest, quoted, false);
    }
    pieces
}

/// The byte range of the first web address in `text`.
pub fn find_link(text: &str) -> Option<(usize, usize)> {
    let start = ["https://", "http://"]
        .iter()
        .filter_map(|s| text.find(s))
        .min()?;
    let stop = |c: char| c.is_whitespace() || "<>\"".contains(c);
    let link = &text[start..];
    let link = &link[..link.find(stop).unwrap_or(link.len())];
    // Punctuation at the end belongs to the sentence, unless it closes a bracket in the link.
    let mut link = link.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
    if link.ends_with(')') && !link.contains('(') {
        link = link.trim_end_matches(')');
    }
    Some((start, start + link.len()))
}

fn names(list: AddressList<'_>) -> String {
    list.mailboxes()
        .filter_map(|a| a.name().filter(|n| !n.trim().is_empty()).or(a.address()))
        .map(|n| one_line(n, 100))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A safe file name: no folders, no hidden files, no control characters.
fn file_name(part: &MessagePart<'_>) -> String {
    let name = part.attachment_name().unwrap_or_default();
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name.chars().filter(|c| !unprintable(*c)).collect();
    let name = name.trim().trim_start_matches('.');
    match (name.is_empty(), part.is_message()) {
        (false, _) => name.to_owned(),
        (true, true) => "message.eml".into(),
        (true, false) => "attachment".into(),
    }
}

/// Control characters, and the invisible ones that can disguise a name (`exe.pdf` tricks).
fn unprintable(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{34f}' | '\u{ad}')
}

/// The start of what a message says, a few lines for a notification. Quoted lines are left out.
pub fn opening(raw: &[u8]) -> String {
    const MOST: usize = 500;
    let parsed = MessageParser::default().parse(raw);
    let text = parsed.as_ref().and_then(|m| m.body_text(0));
    let mut out = String::new();
    let mut left = MOST;
    for line in text.unwrap_or_default().lines() {
        // One more than fits, to tell whether something is cut off.
        let line = one_line(line, left + 1);
        if line.is_empty() || line.starts_with('>') {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        let length = line.chars().count();
        if length > left {
            out.extend(line.chars().take(left));
            return out + "…";
        }
        out.push_str(&line);
        left -= length;
    }
    out
}

/// Collapses whitespace and invisible padding, and cuts to `limit` characters.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    for word in text
        .split(|c: char| c.is_whitespace() || unprintable(c))
        .filter(|w| !w.is_empty())
    {
        if count > 0 {
            out.push(' ');
            count += 1;
        }
        for c in word.chars() {
            if count >= limit {
                return out;
            }
            out.push(c);
            count += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_shows_the_start_of_a_message() {
        let raw = |kind: &str, text: &str| {
            format!("Subject: Hi\r\nContent-Type: {kind}; charset=utf-8\r\n\r\n{text}").into_bytes()
        };
        let plain = raw(
            "text/plain",
            "Hello  Ann,\r\n\r\nSee you.\r\n> Old\r\n\r\nBob",
        );
        assert_eq!(opening(&plain), "Hello Ann,\nSee you.\nBob");
        let html = raw(
            "text/html",
            "<style>p{}</style><p>Your <b>bill</b></p><p>$10</p>",
        );
        assert_eq!(opening(&html), "Your bill\n$10");
        let long = opening(&raw("text/plain", &"é".repeat(2000)));
        assert_eq!(long.chars().count(), 501);
        assert!(long.ends_with('…'));
        assert_eq!(opening(b""), "");
    }

    #[test]
    fn links_end_where_people_expect() {
        let link = |t: &'static str| find_link(t).map(|(a, b)| &t[a..b]);
        assert_eq!(
            link("See https://a.example/x."),
            Some("https://a.example/x")
        );
        assert_eq!(link("(http://a.example)"), Some("http://a.example"));
        assert_eq!(
            link("<https://a.example/B_(c)>"),
            Some("https://a.example/B_(c)")
        );
        assert_eq!(link("no links"), None);
    }

    #[test]
    fn tags_that_act_outside_the_policy_become_comments() {
        let html = "<p>a<LINK rel=preconnect href=x><Meta http-equiv=refresh>é<b>b</b></p><";
        assert_eq!(
            without_hints(html),
            "<p>a<!LINK rel=preconnect href=x><!Meta http-equiv=refresh>é<b>b</b></p><"
        );
        let nested = "<iframe srcdoc=\"<link rel=preconnect>\">";
        assert_eq!(
            without_hints(nested),
            "<!iframe srcdoc=\"<!link rel=preconnect>\">"
        );
    }

    #[test]
    fn plain_text_is_split_into_quotes_and_links() {
        let text = "Hi\nsee https://a.example.\n> old\n> older http://b.example\nbye";
        let pieces = pieces(text);
        let joined: String = pieces.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(joined, text, "nothing is lost");
        let short: Vec<_> = pieces
            .iter()
            .map(|p| (p.text.as_str(), p.quoted, p.link))
            .collect();
        assert_eq!(
            short,
            [
                ("Hi\nsee ", false, false),
                ("https://a.example", false, true),
                (".\n", false, false),
                ("> old\n> older ", true, false),
                ("http://b.example", true, true),
                ("\n", true, false),
                ("bye", false, false),
            ]
        );
    }

    const MIXED: &str = "From: Ann Example <ann@example.com>\r\n\
To: Bob <bob@example.com>, carol@example.com\r\n\
Subject: =?utf-8?q?Caf=C3=A9?= plans\r\n\
Message-ID: <2@example.com>\r\nIn-Reply-To: <1@example.com>\r\nReferences: <0@example.com> <1@example.com>\r\n\
MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hello   there</p><img src=\"cid:pic\"><img src=\"https://t.example/x\">\r\n\
--b\r\nContent-Type: image/png\r\nContent-ID: <pic>\r\nContent-Transfer-Encoding: base64\r\n\r\nAAAA\r\n\
--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"../../.evil.pdf\"\r\n\r\nPDF\r\n--b--\r\n";

    #[test]
    fn reads_the_headers() {
        let m = meta(MIXED.as_bytes());
        assert_eq!(m.subject, "Café plans");
        assert_eq!(m.from_name, "Ann Example");
        assert_eq!(m.to, "Bob, carol@example.com");
        assert_eq!(m.message_id.as_deref(), Some("2@example.com"));
        assert_eq!(m.references, ["0@example.com", "1@example.com"]);
        assert!(m.preview.starts_with("Hello there"), "{}", m.preview);
        assert!(m.has_attachments);
    }

    #[test]
    fn embeds_images_and_lists_real_attachments_safely() {
        let b = body(MIXED.as_bytes());
        let html = b.html.unwrap();
        assert!(html.contains("data:image/png;base64,AAAA"));
        assert!(has_remote_images(&html));
        assert_eq!(b.attachments.len(), 1);
        assert_eq!(b.attachments[0].name, "evil.pdf");
        assert_eq!(attachment(MIXED.as_bytes(), 0).unwrap(), b"PDF");
    }

    #[test]
    fn plain_text_has_no_html() {
        let b = body(b"Subject: x\r\n\r\nJust text\r\n");
        assert_eq!(b.html, None);
        assert_eq!(b.text.trim(), "Just text");
    }

    #[test]
    fn policy_comes_before_the_message() {
        let page = html_page("<img src=https://t.example/x>", false);
        assert!(page.find("img-src data:;").unwrap() < page.find("t.example").unwrap());
        assert!(html_page("", true).contains("https:"));
    }

    #[test]
    fn blank_ids_never_thread_mail_together() {
        let m =
            meta(b"Message-ID: <@x>\r\nIn-Reply-To: <>\r\nReferences: <@demo> <1@demo>\r\n\r\nx");
        assert_eq!(m.message_id, None);
        assert_eq!(m.references, ["1@demo"]);
    }

    #[test]
    fn notices_forged_senders() {
        let good = "Authentication-Results: mx;\r\n dkim=pass;\r\n\tdmarc=pass\r\n";
        let bad = "Authentication-Results: mx;\r\n dkim=pass;\r\n\tdmarc=fail\r\n";
        let mail = |a: &str, b: &str| format!("{a}{b}From: x@example.com\r\n\r\ndmarc=fail");
        assert!(!looks_forged(mail(good, bad).as_bytes()));
        assert!(looks_forged(mail(bad, good).as_bytes()));
        assert!(!looks_forged(mail("", "").as_bytes()));
    }

    #[test]
    fn rubbish_does_not_panic() {
        for raw in [
            &b""[..],
            b"\0\xff\xfe",
            b"Content-Type: multipart/mixed\r\n\r\n--",
        ] {
            meta(raw);
            body(raw);
        }
    }
}
