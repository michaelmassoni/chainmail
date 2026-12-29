//! Writing mail: replies, forwards, `mailto:` links, and turning a draft into a message.

use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::{Address, Message};
use mail_parser::{AddressList, MessageParser};
use serde::{Deserialize, Serialize};

use crate::accounts::Account;
use crate::message::{self, header, one_line};
use crate::store::Store;
use crate::{Error, Result};

/// Most servers stop at 25 MB, and attachments grow by a third on the way.
pub const LARGE: u64 = 18_000_000;

const FORWARDED: &str = "---------- Forwarded message ----------";

/// A message being written. The address fields hold whatever has been typed so far.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    /// Just the address. The name comes from the account.
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// Set when the message being answered or forwarded goes along below the text, with its
    /// formatting. This is what introduces it: who it was from, when, and so on.
    #[serde(alias = "forwarded")]
    pub intro: Option<String>,
    /// It's a reply, so the original is shown as a quote.
    pub answers: bool,
}

impl Draft {
    /// Nothing worth keeping, given the signature that was filled in.
    pub fn is_blank(&self, signature: &str) -> bool {
        let typed = [&self.to, &self.cc, &self.bcc, &self.subject];
        typed.iter().all(|t| t.trim().is_empty())
            && self.intro.is_none()
            && [String::new(), signature_block(signature).trim().to_owned()]
                .contains(&self.body.trim().to_owned())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub name: String,
    /// Its type, such as `image/png`.
    pub kind: String,
    pub data: Vec<u8>,
}

/// A finished message and who to deliver it to, including anyone in Bcc.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    pub raw: Vec<u8>,
    pub recipients: Vec<String>,
    pub message_id: String,
}

/// Whether what you wrote speaks of an attachment, for asking when there is none. What you're
/// answering or forwarding doesn't count, and neither does your signature.
pub fn mentions_attachment(body: &str, signature: &str) -> bool {
    const WORDS: [&str; 6] = [
        "attach",
        "attached",
        "attaching",
        "attachment",
        "attachments",
        "enclosed",
    ];
    let written = body.split(FORWARDED).next().unwrap_or_default();
    let signature = signature.trim();
    let end = written.rfind(signature).filter(|_| !signature.is_empty());
    let (before, after) = written.split_at(end.unwrap_or(written.len()));
    let after = after.strip_prefix(signature).unwrap_or(after);
    before
        .lines()
        .chain(after.lines())
        .filter(|line| !line.starts_with('>'))
        .flat_map(|line| line.split(|c: char| !c.is_alphanumeric()))
        .any(|word| WORDS.iter().any(|w| w.eq_ignore_ascii_case(word)))
}

/// Builds the message. `message_id` is reused when sending the same thing again, so that mail
/// servers can recognise a repeat. `original` is the message that `draft.intro` introduces.
pub fn build(
    draft: &Draft,
    name: &str,
    files: Vec<File>,
    original: Option<&[u8]>,
    message_id: Option<String>,
) -> Result<Built> {
    let from: Address = draft
        .from
        .trim()
        .parse()
        .map_err(|_| Error::BadAddress(draft.from.clone()))?;
    let (to, cc, bcc) = (
        recipients(&draft.to)?,
        recipients(&draft.cc)?,
        recipients(&draft.bcc)?,
    );
    let mut everyone: Vec<String> = Vec::new();
    for person in to.iter().chain(&cc).chain(&bcc) {
        let address = person.email.to_string();
        if !everyone.iter().any(|a| a.eq_ignore_ascii_case(&address)) {
            everyone.push(address);
        }
    }
    if everyone.is_empty() {
        return Err(Error::NoRecipients);
    }
    let message_id = match message_id {
        Some(id) => id,
        None => format!("{}@{}", random_id(), from.domain()),
    };
    let name = one_line(name, 200);
    let mut builder = Message::builder()
        .from(Mailbox::new((!name.is_empty()).then_some(name), from))
        .subject(one_line(&draft.subject, 900))
        .message_id(Some(format!("<{message_id}>")))
        .date_now();
    for person in to {
        builder = builder.to(person);
    }
    for person in cc {
        builder = builder.cc(person);
    }
    // For the envelope. The message itself doesn't mention them.
    for person in bcc {
        builder = builder.bcc(person);
    }
    if let Some(id) = &draft.in_reply_to {
        builder = builder.in_reply_to(format!("<{id}>"));
    }
    if !draft.references.is_empty() {
        let ids: Vec<String> = draft
            .references
            .iter()
            .map(|id| format!("<{id}>"))
            .collect();
        builder = builder.references(ids.join(" "));
    }
    let note = draft.body.trim_end();
    let plain = |text: String| SinglePart::plain(text + "\n");
    let included = draft.intro.as_ref().zip(original);
    let rich = included.and_then(|(intro, raw)| Some((intro, raw, message::original(raw)?)));
    let message = if let Some((intro, raw, original)) = rich {
        let answering = draft.answers;
        let text = if answering {
            format!("{note}\n\n{intro}\n{}", quoted(raw).trim_end())
        } else {
            format!("{note}\n\n{intro}\n\n{}", message::body(raw).text.trim())
        };
        let html = SinglePart::html(below(note, intro, &original.html, answering));
        let both = MultiPart::alternative().singlepart(plain(text));
        let both = if original.images.is_empty() {
            both.singlepart(html)
        } else {
            let mut related = MultiPart::related().singlepart(html);
            for (id, image) in original.images {
                let kind = content_type(&image.kind);
                related = related.singlepart(Attachment::new_inline(id).body(image.data, kind));
            }
            both.multipart(related)
        };
        if files.is_empty() {
            builder.multipart(both)
        } else {
            builder.multipart(attach(MultiPart::mixed().multipart(both), files))
        }
    } else if files.is_empty() {
        builder.singlepart(plain(note.to_owned()))
    } else {
        let text = MultiPart::mixed().singlepart(plain(note.to_owned()));
        builder.multipart(attach(text, files))
    };
    let message = message.map_err(|e| Error::Unsendable(e.to_string()))?;
    Ok(Built {
        raw: message.formatted(),
        recipients: everyone,
        message_id,
    })
}

fn attach(mut parts: MultiPart, files: Vec<File>) -> MultiPart {
    for file in files {
        let kind = content_type(&file.kind);
        parts = parts.singlepart(Attachment::new(one_line(&file.name, 200)).body(file.data, kind));
    }
    parts
}

fn content_type(kind: &str) -> ContentType {
    // Attached messages can't legally be encoded, which breaks long lines on the way.
    Some(kind)
        .filter(|k| !k.starts_with("message/") && !k.starts_with("multipart/"))
        .and_then(|k| ContentType::parse(k).ok())
        .unwrap_or_else(|| ContentType::parse("application/octet-stream").expect("a valid type"))
}

/// Puts your text and the introduction at the top of the original's HTML, with a line down its side
/// if it's being answered.
fn below(note: &str, intro: &str, html: &str, answering: bool) -> String {
    let block = format!(
        "<div style=\"font-family:sans-serif\">{}<br><br>{}</div><br>",
        escape(note),
        escape(intro)
    );
    let at = body_start(html);
    let (head, page) = html.split_at(at);
    if !answering {
        return format!("{head}{block}{page}");
    }
    let end = page
        .to_ascii_lowercase()
        .rfind("</body")
        .unwrap_or(page.len());
    let (page, tail) = page.split_at(end);
    format!(
        "{head}{block}<blockquote type=\"cite\" style=\"margin:0;padding-left:1em;\
         border-left:2px solid #ccc\">{page}</blockquote>{tail}"
    )
}

/// The original's text, with each line marked as quoted.
fn quoted(raw: &[u8]) -> String {
    let text = message::body(raw).text;
    let lines = text.trim().lines().map(|l| {
        let l = l.trim_end();
        if l.starts_with('>') || l.is_empty() {
            format!(">{l}\n")
        } else {
            format!("> {l}\n")
        }
    });
    lines.collect()
}

/// What to add to the text of a reply to quote the original there, in place of keeping its
/// formatting.
pub fn quote_as_text(intro: &str, raw: &[u8]) -> String {
    format!("\n\n{intro}\n{}", quoted(raw))
}

fn escape(text: &str) -> String {
    text.trim_start_matches(['\r', '\n'])
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace("  ", "&nbsp; ")
        .replace('\n', "<br>\n")
}

/// Where a page's visible part begins: after `<body>`, or after the head if there's no such tag.
fn body_start(html: &str) -> usize {
    let lower = html.to_ascii_lowercase();
    let (mut at, mut start) = (0, 0);
    while let Some(open) = lower[at..].find('<').map(|n| at + n) {
        let rest = &lower[open..];
        let is = |tag: &str| {
            rest.strip_prefix(tag)
                .is_some_and(|r| r.starts_with(|c: char| c == '>' || c.is_whitespace()))
        };
        // Tags in comments, styles and so on aren't real.
        let skip = |until: &str| {
            rest.find(until)
                .map_or(lower.len(), |n| open + n + until.len())
        };
        if rest.starts_with("<!--") {
            at = skip("-->");
            continue;
        }
        if let Some(end) = [
            ("<style", "</style>"),
            ("<script", "</script>"),
            ("<title", "</title>"),
        ]
        .iter()
        .find_map(|(tag, end)| is(tag).then(|| skip(end)))
        {
            at = end;
            continue;
        }
        let mut quote = None;
        let end = rest.char_indices().find(|(_, c)| match quote {
            Some(q) => {
                if *c == q {
                    quote = None;
                }
                false
            }
            None => {
                if matches!(c, '"' | '\'') {
                    quote = Some(*c);
                }
                *c == '>'
            }
        });
        let Some((end, _)) = end else { break };
        at = open + end + 1;
        if is("<body") {
            return at;
        }
        if is("<html") || is("</head") || rest.starts_with("<!doctype") {
            start = at;
        }
    }
    start
}

fn random_id() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("the system's random numbers");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Splits what's typed in an address field at its commas, leaving quoted names whole.
pub fn split(text: &str) -> Vec<&str> {
    let (mut parts, mut start, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    for (i, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ',' | ';' | '\n' if !quoted => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

fn recipients(text: &str) -> Result<Vec<Mailbox>> {
    split(text)
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|part| {
            let bad = || Error::BadAddress(part.to_owned());
            let (name, address) = match part.strip_suffix('>').and_then(|p| p.rsplit_once('<')) {
                Some((name, address)) => (unquote(name.trim()), address),
                None => (String::new(), part),
            };
            let address: Address = address.trim().parse().map_err(|_| bad())?;
            let name = one_line(&name, 200);
            Ok(Mailbox::new((!name.is_empty()).then_some(name), address))
        })
        .collect()
}

/// Every address in a field that can be read, for comparing.
fn addresses(text: &str) -> Vec<String> {
    split(text)
        .into_iter()
        .filter_map(|p| recipients(p).ok()?.pop())
        .map(|m| m.email.to_string().to_lowercase())
        .collect()
}

fn unquote(name: &str) -> String {
    match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(inner) => {
            let (mut out, mut escaped) = (String::new(), false);
            for c in inner.chars() {
                if c == '\\' && !escaped {
                    escaped = true;
                } else {
                    out.push(c);
                    escaped = false;
                }
            }
            out
        }
        None => name.to_owned(),
    }
}

/// `Name <address>`, quoted where the name would otherwise be misread.
pub fn person(name: &str, address: &str) -> String {
    let name = one_line(name, 200);
    if name.is_empty() || name == address {
        address.to_owned()
    } else if name.contains(['"', '\\', ',', ';', '<', '>', '@', '(', ')', ':']) {
        let name = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{name}\" <{address}>")
    } else {
        format!("{name} <{address}>")
    }
}

fn people(list: Option<AddressList<'_>>) -> Vec<(String, String)> {
    let list = list.into_iter().flat_map(|l| {
        l.mailboxes()
            .filter_map(|m| {
                let address = m.address()?.to_owned();
                address
                    .parse::<Address>()
                    .is_ok()
                    .then(|| (m.name().unwrap_or_default().to_owned(), address))
            })
            .collect::<Vec<_>>()
    });
    list.collect()
}

/// Everyone in To and Cc.
pub fn recipients_of(raw: &[u8]) -> Vec<(String, String)> {
    let Some(m) = MessageParser::default().parse(raw) else {
        return Vec::new();
    };
    let mut all = people(m.to());
    all.extend(people(m.cc()));
    all
}

fn domain(address: &str) -> &str {
    address.rsplit_once('@').map_or("", |(_, d)| d)
}

/// Whether mail to `address` comes to this account.
fn is_mine(account: &Account, address: &str) -> bool {
    address.eq_ignore_ascii_case(&account.address)
        || (account.settings.any_address
            && domain(address).eq_ignore_ascii_case(domain(&account.address)))
}

/// The address a message was sent to, if the account can send from it; otherwise the account's.
/// With a catch-all domain this is how a reply comes from the address the other person knows.
pub(crate) fn sent_to(account: &Account, raw: &[u8]) -> String {
    let mine = |list: Vec<String>| {
        let mut list = list.into_iter();
        let mut found = list.find(|a| is_mine(account, a) && a.parse::<Address>().is_ok())?;
        // The main address comes first if it's among them.
        if list.any(|a| a.eq_ignore_ascii_case(&account.address)) {
            found = account.address.clone();
        }
        Some(found)
    };
    let written = recipients_of(raw).into_iter().map(|(_, a)| a).collect();
    // Blind copies and mailing lists only show up in what the mail server noted. That comes
    // second: with a catch-all it can name the mailbox instead of the address that was used.
    let noted = || {
        ["X-Original-To", "Envelope-To", "Delivered-To"]
            .iter()
            .filter_map(|name| header(raw, name))
            .map(|v| v.trim().trim_matches(['<', '>']).to_owned())
            .find(|a| is_mine(account, a) && !a.eq_ignore_ascii_case(&account.address))
    };
    mine(written)
        .or_else(|| mine(noted().into_iter().collect()))
        .unwrap_or_else(|| account.address.clone())
}

fn join(people: &[(String, String)]) -> String {
    let list: Vec<String> = people.iter().map(|(n, a)| person(n, a)).collect();
    list.join(", ")
}

fn prefixed(prefix: &str, others: &[&str], subject: &str) -> String {
    let lower = subject.to_lowercase();
    if others.iter().any(|p| lower.starts_with(p)) {
        subject.to_owned()
    } else {
        format!("{prefix} {subject}").trim_end().to_owned()
    }
}

/// Starts a reply. `when` is the original's date, as the user would read it. As with [`forward`],
/// `intro` is set if the original has formatting to keep.
pub fn reply(account: &Account, raw: &[u8], everyone: bool, when: &str) -> Draft {
    let meta = message::meta(raw);
    let parsed = MessageParser::default().parse(raw);
    let list = |get: fn(&mail_parser::Message<'_>) -> Vec<(String, String)>| {
        parsed.as_ref().map(get).unwrap_or_default()
    };
    let from = list(|m| people(m.from()));
    let original_to = list(|m| people(m.to()));
    // From one of your addresses to another, you answer as the one it was sent to.
    let to_self = !original_to.is_empty()
        && original_to.iter().all(|(_, a)| {
            is_mine(account, a) && !from.iter().any(|(_, f)| f.eq_ignore_ascii_case(a))
        });
    let mine = !to_self && from.iter().any(|(_, a)| is_mine(account, a));
    let mut to = list(|m| people(m.reply_to()));
    if mine {
        // Following up on your own message goes to the people it was for.
        to = original_to.clone();
    } else if to.is_empty() {
        to = from.clone();
    }
    let mut cc = Vec::new();
    if everyone {
        cc = if mine { Vec::new() } else { original_to };
        cc.extend(list(|m| people(m.cc())));
        let mut seen: Vec<String> = to.iter().map(|(_, a)| a.to_lowercase()).collect();
        cc.retain(|(_, a)| {
            let new = !is_mine(account, a) && !seen.contains(&a.to_lowercase());
            seen.push(a.to_lowercase());
            new
        });
    }
    let mut references = meta.references.clone();
    references.extend(meta.message_id.clone());
    // Long threads can outgrow what servers accept. The first and the latest matter most.
    if references.len() > 20 {
        references.drain(1..references.len() - 19);
    }
    let own = from.first().filter(|_| mine).map(|(_, a)| a.clone());
    let who = person(&meta.from_name, &meta.from_address);
    let intro = format!("On {when}, {who} wrote:");
    let signature = &account.settings.signature;
    let (body, intro) = if message::body(raw).html.is_some() {
        (with_signature(signature, ""), Some(intro))
    } else {
        let quote = format!("{intro}\n{}", quoted(raw));
        (with_signature(signature, &quote), None)
    };
    Draft {
        from: own.unwrap_or_else(|| sent_to(account, raw)),
        to: join(&to),
        cc: join(&cc),
        subject: prefixed("Re:", &["re:"], &meta.subject),
        body,
        in_reply_to: meta.message_id,
        references,
        bcc: String::new(),
        intro,
        answers: true,
    }
}

/// Starts a forward. The original's attachments come from [`attachments_of`]. If it has formatting,
/// `intro` is set and the original itself is to be passed to [`build`]; otherwise its text is
/// part of the body.
pub fn forward(account: &Account, raw: &[u8], when: &str) -> Draft {
    let meta = message::meta(raw);
    let to = MessageParser::default()
        .parse(raw)
        .map(|m| join(&people(m.to())))
        .unwrap_or_default();
    let intro = format!(
        "{FORWARDED}\nFrom: {}\nDate: {when}\nSubject: {}\nTo: {to}",
        person(&meta.from_name, &meta.from_address),
        meta.subject,
    );
    let body = message::body(raw);
    let signature = &account.settings.signature;
    let (body, intro) = if body.html.is_some() {
        (with_signature(signature, ""), Some(intro))
    } else {
        let quoted = format!("{intro}\n\n{}\n", body.text.trim());
        (with_signature(signature, &quoted), None)
    };
    Draft {
        from: sent_to(account, raw),
        subject: prefixed("Fwd:", &["fwd:", "fw:"], &meta.subject),
        body,
        intro,
        ..Draft::default()
    }
}

pub fn attachments_of(raw: &[u8]) -> Vec<File> {
    message::body(raw)
        .attachments
        .into_iter()
        .filter_map(|a| {
            Some(File {
                data: message::attachment(raw, a.index)?,
                name: a.name,
                kind: a.kind,
            })
        })
        .collect()
}

/// A new message, from the account's main address.
pub fn blank(account: &Account) -> Draft {
    Draft {
        from: account.address.clone(),
        body: with_signature(&account.settings.signature, ""),
        ..Draft::default()
    }
}

/// Fills in a `mailto:` link. Only plain fields are used: a link must not be able to attach
/// files or set other headers.
pub fn mailto(account: &Account, link: &str) -> Draft {
    let mut draft = blank(account);
    let Some(rest) = link
        .get(..7)
        .filter(|s| s.eq_ignore_ascii_case("mailto:"))
        .map(|_| &link[7..])
    else {
        return draft;
    };
    // Unlike in web forms, a plus is just a plus.
    let rest = rest.replace('+', "%2B");
    let (to, query) = rest.split_once('?').unwrap_or((&rest, ""));
    let to = format!("to={}", to.replace('&', "%26"));
    let add = |field: &mut String, value: &str| {
        if !field.is_empty() && !value.is_empty() {
            field.push_str(", ");
        }
        field.push_str(&one_line(value, 2000));
    };
    for part in [to.as_str(), query] {
        for (key, value) in url::form_urlencoded::parse(part.as_bytes()) {
            match key.to_lowercase().as_str() {
                "to" => add(&mut draft.to, &value),
                "cc" => add(&mut draft.cc, &value),
                "bcc" => add(&mut draft.bcc, &value),
                "subject" => draft.subject = one_line(&value, 900),
                "body" => {
                    let text = value.replace("\r\n", "\n");
                    draft.body = text + &signature_block(&account.settings.signature);
                }
                _ => {}
            }
        }
    }
    draft
}

fn signature_block(signature: &str) -> String {
    let signature = signature.trim_end();
    if signature.is_empty() {
        String::new()
    } else {
        format!("\n\n-- \n{signature}")
    }
}

/// Room to write, then the signature, then what's being answered.
fn with_signature(signature: &str, quoted: &str) -> String {
    let mut body = signature_block(signature);
    if !quoted.is_empty() {
        body.push_str("\n\n");
        body.push_str(quoted);
    }
    body
}

/// Changes the signature after switching accounts. If you've edited the old one, it stays.
pub fn swap_signature(body: &str, old: &str, new: &str) -> String {
    let (old, new) = (signature_block(old), signature_block(new));
    if old.is_empty() {
        // There's no telling where it would belong once there's quoted text.
        return if body.lines().any(|l| l.starts_with('>')) {
            body.to_owned()
        } else {
            body.to_owned() + &new
        };
    }
    body.replacen(&old, &new, 1)
}

/// Whether an address typed by hand would work for sending from this account.
pub fn can_send_from(account: &Account, address: &str) -> bool {
    address.parse::<Address>().is_ok() && is_mine(account, address)
}

/// Whether `typed` already includes this address.
pub fn includes(typed: &str, address: &str) -> bool {
    addresses(typed).contains(&address.to_lowercase())
}

/// People who may be meant by what's being typed at `cursor`, ready to go in the field.
pub fn suggest(store: &Store, text: &str, cursor: usize) -> Result<Vec<String>> {
    let typed = around(text, cursor).1.trim();
    if typed.is_empty() {
        return Ok(Vec::new());
    }
    let mut people = store.people(typed)?;
    people.retain(|(_, address)| !includes(text, address));
    Ok(people.iter().map(|(n, a)| person(n, a)).collect())
}

/// The address being typed at `cursor` (in characters), with what's before and after it.
fn around(text: &str, cursor: usize) -> (&str, &str, &str) {
    let at = text
        .char_indices()
        .nth(cursor)
        .map_or(text.len(), |(i, _)| i);
    let start = at - split(&text[..at]).last().map_or(0, |t| t.len());
    let end = start + split(&text[start..]).first().map_or(0, |t| t.len());
    (&text[..start], &text[start..end], &text[end..])
}

/// Puts a chosen person in place of what was typed. Returns the text and cursor position.
pub fn complete(text: &str, cursor: usize, person: &str) -> (String, usize) {
    let (before, _, after) = around(text, cursor);
    let mut out = before.trim_end().to_owned();
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(person);
    out.push_str(", ");
    let cursor = out.chars().count();
    out.push_str(after.trim_start_matches([',', ';', ' ']));
    (out, cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_a_forgotten_attachment() {
        let signature = "Ann\nSee the attached terms";
        let quote = "On Monday, Bob wrote:\n> It's attached.";
        let signed = |text: &str| format!("{text}\n\n-- \n{signature}\n\n{quote}");
        for text in [
            "I've attached the plan.",
            "See ATTACHMENT",
            "Enclosed: two forms",
        ] {
            assert!(mentions_attachment(&signed(text), signature), "{text}");
            assert!(mentions_attachment(text, ""));
        }
        for text in ["", "See you at nine", "Detached, reattached"] {
            assert!(!mentions_attachment(&signed(text), signature), "{text}");
        }
        let forwarded = format!("FYI\n\n{FORWARDED}\nSubject: Attached\n\nIt's attached.");
        assert!(!mentions_attachment(&forwarded, signature));
    }
    use crate::accounts::{Login, Settings};

    fn account(any_address: bool) -> Account {
        Account {
            address: "ann@example.org".into(),
            login: Login::Google,
            settings: Settings {
                name: "Ann".into(),
                signature: "Ann E.".into(),
                any_address,
                colour: None,
            },
        }
    }

    const MAIL: &str = "From: Bob B <bob@example.com>\r\nTo: Shop <shop@Example.org>, carol@example.com\r\n\
Cc: \"Dee, Dan\" <dan@example.com>, bob@example.com\r\nSubject: Boots\r\nMessage-ID: <2@example.com>\r\n\
References: <1@example.com>\r\n\r\nHello\r\n> earlier\r\n";

    #[test]
    fn replies_come_from_the_address_it_was_sent_to() {
        let d = reply(&account(true), MAIL.as_bytes(), false, "Monday");
        assert_eq!(d.from, "shop@Example.org");
        assert_eq!(d.to, "Bob B <bob@example.com>");
        assert_eq!((d.cc.as_str(), d.subject.as_str()), ("", "Re: Boots"));
        assert_eq!(
            d.body,
            "\n\n-- \nAnn E.\n\nOn Monday, Bob B <bob@example.com> wrote:\n> Hello\n>> earlier\n"
        );
        assert_eq!(d.references, ["1@example.com", "2@example.com"]);
        // Without a catch-all, that address belongs to someone else.
        assert_eq!(
            reply(&account(false), MAIL.as_bytes(), false, "").from,
            "ann@example.org"
        );
        // A blind copy is only visible in what the server noted.
        let hidden = "From: a@example.com\r\nTo: list@example.net\r\nDelivered-To: <news@example.org>\r\n\r\nx";
        assert_eq!(
            reply(&account(true), hidden.as_bytes(), false, "").from,
            "news@example.org"
        );
        assert_eq!(
            reply(
                &account(true),
                b"Delivered-To: x@evil.example\r\n\r\nx",
                false,
                ""
            )
            .from,
            "ann@example.org"
        );
    }

    #[test]
    fn a_catch_all_mailbox_doesnt_hide_the_address_that_was_used() {
        let from = |raw: &str| reply(&account(true), raw.as_bytes(), false, "").from;
        let noted = "Delivered-To: ann@example.org\r\nEnvelope-To: ann@example.org\r\n";
        let mail = "From: bob@example.com\r\nTo: testing@example.org\r\n\r\nx";
        assert_eq!(from(&format!("{noted}{mail}")), "testing@example.org");
        let hidden = "X-Original-To: testing@example.org\r\nFrom: bob@example.com\r\n\r\nx";
        assert_eq!(from(&format!("{noted}{hidden}")), "testing@example.org");
        let both = "From: bob@example.com\r\nTo: x@example.org, ann@example.org\r\n\r\nx";
        assert_eq!(from(both), "ann@example.org");
        // Trying it out by writing to yourself.
        let own = "From: ann@example.org\r\nTo: testing@example.org\r\n\r\nx";
        let d = reply(&account(true), own.as_bytes(), false, "");
        assert_eq!(
            (d.from.as_str(), d.to.as_str()),
            ("testing@example.org", "ann@example.org")
        );
    }

    #[test]
    fn reply_all_leaves_out_you_and_repeats() {
        let d = reply(&account(true), MAIL.as_bytes(), true, "");
        assert_eq!(d.cc, "carol@example.com, \"Dee, Dan\" <dan@example.com>");
        let own = "From: shop@example.org\r\nTo: bob@example.com\r\nSubject: RE: Boots\r\n\r\nx";
        let d = reply(&account(true), own.as_bytes(), true, "");
        assert_eq!((d.to.as_str(), d.cc.as_str()), ("bob@example.com", ""));
        assert_eq!(d.from, "shop@example.org");
        assert_eq!(d.subject, "RE: Boots");
    }

    #[test]
    fn builds_a_message_others_can_read() {
        let draft = Draft {
            from: "shop@example.org".into(),
            to: "Zoë <zoe@example.com>, \"Dee, Dan\" <dan@example.com>, ".into(),
            bcc: "secret@example.com; DAN@example.com".into(),
            subject: "Café\r\nBcc: injected@example.com".into(),
            body: "Hi 🌻\n\nBye".into(),
            in_reply_to: Some("1@example.com".into()),
            references: vec!["1@example.com".into()],
            ..Draft::default()
        };
        let file = File {
            name: "naïve plan.pdf".into(),
            kind: "application/pdf".into(),
            data: vec![0, 255, 10, 13],
        };
        let built = build(&draft, "Ann", vec![file.clone()], None, None).unwrap();
        let text = String::from_utf8(built.raw.clone()).unwrap();
        assert!(text.is_ascii());
        assert!(!text.contains("secret@example.com"), "Bcc stays secret");
        assert!(!text.contains("\r\nBcc:"));
        assert_eq!(
            built.recipients,
            ["zoe@example.com", "dan@example.com", "secret@example.com"]
        );
        let meta = message::meta(&built.raw);
        assert_eq!(meta.subject, "Café Bcc: injected@example.com");
        assert_eq!(meta.from_name, "Ann");
        assert_eq!(meta.to, "Zoë, Dee, Dan");
        assert_eq!(meta.message_id, Some(built.message_id));
        assert_eq!(meta.references[0], "1@example.com");
        assert_eq!(attachments_of(&built.raw), [file]);
        let body = message::body(&built.raw);
        assert_eq!(body.text.replace("\r\n", "\n").trim(), "Hi 🌻\n\nBye");
    }

    #[test]
    fn forwards_keep_formatting_and_pictures() {
        let raw = "From: Shop <shop@example.com>\r\nTo: ann@example.org\r\nSubject: Sale\r\n\
MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=b\r\n\r\n--b\r\n\
Content-Type: text/html; charset=utf-8\r\n\r\n<html><head><style>p>b{color:red}</style></head>\
<BODY title=\"a>b\"><p><b>Half price</b> \u{2013} caf\u{e9}</p><img src=\"cid:logo@x\"></BODY></html>\r\n--b\r\n\
Content-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--b--\r\n";
        let mut draft = forward(&account(false), raw.as_bytes(), "Monday");
        assert_eq!(draft.body, "\n\n-- \nAnn E.");
        assert!(!draft.is_blank("Ann E."));
        draft.to = "bob@example.com".into();
        draft.body = "Look <here> & now\nBye".into();
        let file = File {
            name: "a.txt".into(),
            kind: "text/plain".into(),
            data: b"hello".to_vec(),
        };
        let send = |draft: &Draft, files| {
            build(draft, "", files, Some(raw.as_bytes()), None)
                .unwrap()
                .raw
        };
        for files in [vec![], vec![file]] {
            let sent = send(&draft, files.clone());
            let shown = message::body(&sent);
            let html = shown.html.unwrap();
            assert!(html.contains(
                "<BODY title=\"a>b\"><div style=\"font-family:sans-serif\">Look &lt;here&gt; &amp; now<br>"
            ));
            assert!(html.contains("From: Shop &lt;shop@example.com&gt;<br>"));
            assert!(html.contains("<b>Half price</b> \u{2013} caf\u{e9}"));
            assert!(html.contains("data:image/png;base64,AAEC"), "{html}");
            assert!(html.contains("p>b{color:red}"));
            assert!(shown.text.starts_with("Look <here> & now"));
            assert!(shown.text.contains("Half price"));
            assert_eq!(attachments_of(&sent), files, "the picture isn't one");
        }
        // Left out, only your own text goes.
        draft.intro = None;
        let sent = send(&draft, vec![]);
        assert!(message::body(&sent).html.is_none());
        assert!(!String::from_utf8(sent).unwrap().contains("Half"));

        // Without formatting, the text can be edited like the rest.
        let d = forward(&account(false), MAIL.as_bytes(), "Monday");
        assert!(d.intro.is_none() && d.body.contains("Subject: Boots"));
    }

    #[test]
    fn replies_keep_formatting_unless_told_otherwise() {
        let raw = "From: Shop <shop@example.com>\r\nTo: ann@example.org\r\nSubject: Sale\r\n\
Content-Type: text/html\r\n\r\n<html><body bgcolor=red><p><b>Half</b> price</p></body></html>";
        let mut draft = reply(&account(false), raw.as_bytes(), false, "Monday");
        assert_eq!(draft.body, "\n\n-- \nAnn E.");
        let intro = draft.intro.clone().unwrap();
        assert_eq!(intro, "On Monday, Shop <shop@example.com> wrote:");
        draft.body = "Two, please".into();
        let sent = build(&draft, "", vec![], Some(raw.as_bytes()), None).unwrap();
        let shown = message::body(&sent.raw);
        let html = shown.html.unwrap();
        let order = [
            "bgcolor=red",
            "Two, please",
            "wrote:",
            "<blockquote",
            "<b>Half</b>",
        ];
        let places: Vec<_> = order.iter().map(|t| html.find(t).unwrap()).collect();
        assert!(places.is_sorted(), "{html}");
        assert!(html.contains("</blockquote></body>"));
        let text = shown.text.replace("\r\n", "\n");
        assert!(
            text.contains(&format!("Two, please\n\n{intro}\n> Half price")),
            "{text}"
        );

        draft.body += &quote_as_text(&intro, raw.as_bytes());
        draft.intro = None;
        let sent = build(&draft, "", vec![], None, None).unwrap();
        let shown = message::body(&sent.raw);
        assert!(shown.html.is_none());
        assert_eq!(shown.text.replace("\r\n", "\n").trim_end(), text.trim_end());
    }

    #[test]
    fn finds_where_a_page_begins() {
        let split = |html: &str| html[body_start(html)..].to_owned();
        assert_eq!(split("<!--[if x]><body><![endif]--><body>x"), "x");
        assert_eq!(split("<!DOCTYPE html><html lang=en><p>x"), "<p>x");
        assert_eq!(split("<head><title><body></title></head>x"), "x");
        assert_eq!(split("caf\u{e9} <b>x</b>"), "caf\u{e9} <b>x</b>");
        assert_eq!(split("<bodyguard>x <"), "<bodyguard>x <");
    }

    #[test]
    fn says_which_address_is_wrong() {
        let mut draft = Draft {
            from: "ann@example.org".into(),
            to: "bob@example.com, Carol".into(),
            ..Draft::default()
        };
        let error = build(&draft, "", vec![], None, None).unwrap_err();
        assert!(matches!(error, Error::BadAddress(a) if a == "Carol"));
        draft.to = " , ".into();
        let error = build(&draft, "", vec![], None, None).unwrap_err();
        assert!(matches!(error, Error::NoRecipients));
    }

    #[test]
    fn mail_links_fill_in_only_plain_fields() {
        let link = "mailto:a+b@example.com?subject=Hi%20there&cc=c%40example.com&body=One%0D%0ATwo&attach=/etc/passwd&from=x@example.com";
        let d = mailto(&account(false), link);
        assert_eq!(d.to, "a+b@example.com");
        assert_eq!(d.cc, "c@example.com");
        assert_eq!(d.subject, "Hi there");
        assert_eq!(d.body, "One\nTwo\n\n-- \nAnn E.");
        assert_eq!(d.from, "ann@example.org");
    }

    #[test]
    fn signatures_follow_the_account() {
        let body = "Hello\n\n-- \nAnn E.\n\nOn Monday";
        assert_eq!(
            swap_signature(body, "Ann E.", "A"),
            "Hello\n\n-- \nA\n\nOn Monday"
        );
        assert_eq!(swap_signature(body, "Ann E.", ""), "Hello\n\nOn Monday");
        assert_eq!(swap_signature("Hello", "", "A"), "Hello\n\n-- \nA");
        assert_eq!(swap_signature("Edited", "Ann E.", "A"), "Edited");
        assert!(blank(&account(false)).is_blank("Ann E."));
    }

    #[test]
    fn completing_replaces_only_what_is_being_typed() {
        let bob = "Bob <bob@example.com>";
        assert_eq!(
            complete("bo", 2, bob),
            ("Bob <bob@example.com>, ".into(), 23)
        );
        assert_eq!(
            complete("\"Dee, D\" <d@example.com>, bo, é@example.com", 27, bob).0,
            "\"Dee, D\" <d@example.com>, Bob <bob@example.com>, é@example.com"
        );
        assert_eq!(around("é, zo", 5), ("é,", " zo", ""));
    }
}
