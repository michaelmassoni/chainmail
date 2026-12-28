//! Writing mail: replies, forwards, `mailto:` links, and turning a draft into a message.

use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::{Address, Message};
use mail_parser::{AddressList, MessageParser};
use serde::{Deserialize, Serialize};

use crate::accounts::Account;
use crate::message::{self, header, one_line};
use crate::{Error, Result};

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
}

impl Draft {
    /// Nothing worth keeping, given the signature that was filled in.
    pub fn is_blank(&self, signature: &str) -> bool {
        let typed = [&self.to, &self.cc, &self.bcc, &self.subject];
        typed.iter().all(|t| t.trim().is_empty())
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

/// Builds the message. `message_id` is reused when sending the same thing again, so that mail
/// servers can recognise a repeat.
pub fn build(
    draft: &Draft,
    name: &str,
    files: Vec<File>,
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
    let text = SinglePart::plain(draft.body.trim_end().to_owned() + "\n");
    let message = if files.is_empty() {
        builder.singlepart(text)
    } else {
        let mut parts = MultiPart::mixed().singlepart(text);
        for file in files {
            // Attached messages can't legally be encoded, which breaks long lines on the way.
            let kind = Some(file.kind.as_str())
                .filter(|k| !k.starts_with("message/") && !k.starts_with("multipart/"))
                .and_then(|k| ContentType::parse(k).ok())
                .unwrap_or_else(|| {
                    ContentType::parse("application/octet-stream").expect("a valid type")
                });
            parts =
                parts.singlepart(Attachment::new(one_line(&file.name, 200)).body(file.data, kind));
        }
        builder.multipart(parts)
    };
    let message = message.map_err(|e| Error::Unsendable(e.to_string()))?;
    Ok(Built {
        raw: message.formatted(),
        recipients: everyone,
        message_id,
    })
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
fn sent_to(account: &Account, raw: &[u8]) -> String {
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

/// Starts a reply. `when` is the original's date, as the user would read it.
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
    let quoted: String = message::body(raw)
        .text
        .trim()
        .lines()
        .map(|l| {
            let l = l.trim_end();
            if l.starts_with('>') || l.is_empty() {
                format!(">{l}\n")
            } else {
                format!("> {l}\n")
            }
        })
        .collect();
    Draft {
        from: own.unwrap_or_else(|| sent_to(account, raw)),
        to: join(&to),
        cc: join(&cc),
        subject: prefixed("Re:", &["re:"], &meta.subject),
        body: with_signature(
            &account.settings.signature,
            &format!(
                "On {when}, {} wrote:\n{quoted}",
                person(&meta.from_name, &meta.from_address)
            ),
        ),
        in_reply_to: meta.message_id,
        references,
        bcc: String::new(),
    }
}

/// Starts a forward. The original's attachments come from [`attachments_of`].
pub fn forward(account: &Account, raw: &[u8], when: &str) -> Draft {
    let meta = message::meta(raw);
    let to = MessageParser::default()
        .parse(raw)
        .map(|m| join(&people(m.to())))
        .unwrap_or_default();
    Draft {
        from: sent_to(account, raw),
        subject: prefixed("Fwd:", &["fwd:", "fw:"], &meta.subject),
        body: with_signature(
            &account.settings.signature,
            &format!(
                "---------- Forwarded message ----------\nFrom: {}\nDate: {when}\nSubject: {}\nTo: {to}\n\n{}\n",
                person(&meta.from_name, &meta.from_address),
                meta.subject,
                message::body(raw).text.trim()
            ),
        ),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{Login, Settings};

    fn account(any_address: bool) -> Account {
        Account {
            address: "ann@example.org".into(),
            login: Login::Google,
            settings: Settings {
                name: "Ann".into(),
                signature: "Ann E.".into(),
                any_address,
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
        let built = build(&draft, "Ann", vec![file.clone()], None).unwrap();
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
    fn says_which_address_is_wrong() {
        let mut draft = Draft {
            from: "ann@example.org".into(),
            to: "bob@example.com, Carol".into(),
            ..Draft::default()
        };
        let error = build(&draft, "", vec![], None).unwrap_err();
        assert!(matches!(error, Error::BadAddress(a) if a == "Carol"));
        draft.to = " , ".into();
        let error = build(&draft, "", vec![], None).unwrap_err();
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
}
