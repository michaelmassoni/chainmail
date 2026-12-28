//! A thin layer over `async-imap`.
//!
//! `async-imap`'s own `Fetch` type has no accessor for Gmail thread IDs, so [`Imap::uid_fetch`]
//! sends the command itself and reads the attributes from the parsed responses.

use std::fmt::Debug;
use std::future::Future;
use std::time::Duration;

use async_imap::imap_proto::rfc4315::UidSetMember;
use async_imap::imap_proto::{AttributeValue, NameAttribute, Response, ResponseCode, Status};
use async_imap::{Authenticator, Client, Session};
use base64::Engine;
use base64::alphabet::Alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use crate::accounts::{Security, Server};
use crate::store::{FolderState, LEVEL, Role};
use crate::{Error, Result, Secret, tls};

const TIMEOUT: Duration = Duration::from_secs(60);
/// A message only arrives once it's complete, and a large attachment can take a while.
const BODY_TIMEOUT: Duration = Duration::from_secs(600);

/// Where a renamed folder goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Same,
    Top,
    /// Inside the folder with this server name.
    Inside(String),
}

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Debug + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Debug + Send> Stream for T {}

pub struct Imap<S: Stream = TlsStream<TcpStream>> {
    session: Session<S>,
}

/// One message as the server described it. Fields it didn't send are empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub uid: u32,
    pub flags: Vec<String>,
    pub has_flags: bool,
    pub date: Option<i64>,
    pub gmail_message: Option<u64>,
    pub gmail_thread: Option<u64>,
    pub raw: Option<Vec<u8>>,
}

impl Summary {
    pub fn seen(&self) -> bool {
        self.has("\\Seen")
    }

    pub fn flagged(&self) -> bool {
        self.has("\\Flagged")
    }

    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f.eq_ignore_ascii_case(flag))
    }
}

struct Xoauth2 {
    first: Option<String>,
}

impl Authenticator for Xoauth2 {
    type Response = String;

    /// The first reply is the token. If Google refuses it, it sends an error as a second
    /// challenge, which must be answered with an empty line to get the final result.
    fn process(&mut self, _challenge: &[u8]) -> String {
        self.first.take().unwrap_or_default()
    }
}

async fn timed<T, E: Into<Error>>(work: impl Future<Output = Result<T, E>>) -> Result<T> {
    within(TIMEOUT, work).await
}

async fn within<T, E: Into<Error>>(
    limit: Duration,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T> {
    tokio::time::timeout(limit, work)
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(Into::into)
}

/// A plain "no" from the server means the details are wrong, not that something broke.
fn rejected(error: async_imap::error::Error) -> Error {
    match error {
        async_imap::error::Error::No(why) => {
            // The library wraps what the server said: `code: None, info: Some("…")`.
            let said = why
                .split_once("info: Some(\"")
                .and_then(|(_, rest)| rest.strip_suffix("\")"));
            Error::AuthRejected(said.unwrap_or(&why).replace("\\\"", "\""))
        }
        other => other.into(),
    }
}

impl Imap {
    pub async fn gmail(address: &str, access_token: &Secret) -> Result<Self> {
        let stream = timed(tls::connect("imap.gmail.com", 993)).await?;
        Self::xoauth2(stream, address, access_token).await
    }

    pub async fn password(server: &Server, username: &str, password: &Secret) -> Result<Self> {
        if server.security != Security::Tls {
            return Err(Error::Tls(
                "incoming mail needs TLS, usually port 993".into(),
            ));
        }
        let stream = timed(tls::connect(&server.host, server.port)).await?;
        Self::login(stream, username, password).await
    }
}

impl<S: Stream> Imap<S> {
    async fn greet(stream: S) -> Result<Client<S>> {
        let mut client = Client::new(stream);
        timed(client.read_response())
            .await?
            .ok_or(Error::Disconnected)?;
        Ok(client)
    }

    pub async fn login(stream: S, username: &str, password: &Secret) -> Result<Self> {
        let client = Self::greet(stream).await?;
        let session = tokio::time::timeout(TIMEOUT, client.login(username, password.expose()))
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|(e, _)| rejected(e))?;
        Ok(Self { session })
    }

    pub async fn xoauth2(stream: S, address: &str, access_token: &Secret) -> Result<Self> {
        let client = Self::greet(stream).await?;
        let first = format!(
            "user={address}\x01auth=Bearer {}\x01\x01",
            access_token.expose()
        );
        let auth = Xoauth2 { first: Some(first) };
        let session = tokio::time::timeout(TIMEOUT, client.authenticate("XOAUTH2", auth))
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|(e, _)| rejected(e))?;
        Ok(Self { session })
    }

    pub async fn has(&mut self, capability: &str) -> Result<bool> {
        Ok(timed(self.session.capabilities())
            .await?
            .has_str(capability))
    }

    /// Opens a folder read-only.
    pub async fn open(&mut self, folder: &str) -> Result<FolderState> {
        let mailbox = timed(self.session.examine(folder)).await?;
        Ok(FolderState {
            uid_validity: mailbox.uid_validity,
            uid_next: mailbox.uid_next,
            modseq: mailbox.highest_modseq,
            exists: Some(mailbox.exists),
        })
    }

    /// The folders worth showing, as `(server name, path, role)`. The path is the decoded
    /// name with its levels split by [`LEVEL`].
    pub async fn folders(&mut self) -> Result<Vec<(String, String, Role)>> {
        let id = timed(self.session.run_command("LIST \"\" \"*\"")).await?;
        let mut list = Vec::new();
        self.replies(&id, TIMEOUT, |response| {
            if let Response::MailboxData(async_imap::imap_proto::MailboxDatum::List(entry)) = response
            {
                let (name, name_attributes) = (&entry.name, &entry.name_attributes);
                let has = |a: &NameAttribute<'_>| name_attributes.contains(a);
                let hidden = name_attributes.iter().any(|a| {
                    matches!(a, NameAttribute::Extension(e)
                        if e.eq_ignore_ascii_case("\\NonExistent") || e.eq_ignore_ascii_case("\\Important"))
                });
                if hidden || has(&NameAttribute::NoSelect) {
                    return;
                }
                let role = role(name, &decode_name(name), name_attributes);
                let path = folder_path(name, entry.delimiter.as_deref());
                list.push((name.to_string(), path, role));
            }
        })
        .await?;
        // Two folders can claim one role, for example by name. The first wins.
        let mut taken = Vec::new();
        list.sort_by_key(|(name, _, _): &(String, String, Role)| name.len());
        for (_, _, role) in &mut list {
            if *role != Role::Other && taken.contains(role) {
                *role = Role::Other;
            }
            taken.push(*role);
        }
        Ok(list)
    }

    /// UIDs matching an IMAP search, lowest first.
    pub async fn uid_search(&mut self, query: &str) -> Result<Vec<u32>> {
        let mut uids: Vec<u32> = timed(self.session.uid_search(query))
            .await?
            .into_iter()
            .collect();
        uids.sort_unstable();
        Ok(uids)
    }

    /// Fetches `items`, such as `(UID FLAGS)`, handing messages over one at a time to keep memory
    /// low.
    pub async fn uid_fetch(
        &mut self,
        uids: &str,
        items: &str,
        mut each: impl FnMut(Summary),
    ) -> Result<()> {
        let id = timed(
            self.session
                .run_command(format!("UID FETCH {uids} {items}")),
        )
        .await?;
        self.replies(&id, BODY_TIMEOUT, |response| {
            if let Response::Fetch(_, attributes) = response {
                let summary = summarise(attributes);
                // Servers may slip in flag updates for other messages, without a UID.
                if summary.uid != 0 {
                    each(summary);
                }
            }
        })
        .await
    }

    /// Adds a message you sent to a folder, unless it's already there.
    pub async fn file(&mut self, folder: &str, message_id: &str, raw: &[u8]) -> Result<()> {
        self.open(folder).await?;
        let query = format!("HEADER Message-ID {}", quote(message_id)?);
        if self.uid_search(&query).await?.is_empty() {
            let add = self.session.append(folder, Some("(\\Seen)"), None, raw);
            within(BODY_TIMEOUT, add).await?;
        }
        Ok(())
    }

    /// Adds a message to a folder.
    pub async fn append(&mut self, folder: &str, raw: &[u8]) -> Result<()> {
        within(BODY_TIMEOUT, self.session.append(folder, None, None, raw)).await
    }

    /// Opens a folder to change what's in it.
    pub async fn select(&mut self, folder: &str) -> Result<FolderState> {
        let mailbox = timed(self.session.select(folder)).await?;
        Ok(FolderState {
            uid_validity: mailbox.uid_validity,
            uid_next: mailbox.uid_next,
            modseq: mailbox.highest_modseq,
            exists: Some(mailbox.exists),
        })
    }

    /// Moves messages out of the selected folder. If the server says where they went, returns
    /// the target's UIDVALIDITY and `(old uid, new uid)`.
    ///
    /// Safe to repeat: messages that have already moved are no longer there to move again.
    pub async fn uid_move(
        &mut self,
        uids: &str,
        target: &str,
    ) -> Result<Option<(u32, Vec<(u32, u32)>)>> {
        let can_move = self.has("MOVE").await?;
        if !can_move && !self.has("UIDPLUS").await? {
            // Without these, removing the original would also permanently delete any other
            // message in the folder that happens to be marked as deleted.
            return Err(Error::Refused(
                "this mail server can't move messages safely".into(),
            ));
        }
        let verb = if can_move { "MOVE" } else { "COPY" };
        let command = format!("UID {verb} {uids} {}", quote(target)?);
        let id = timed(self.session.run_command(&command)).await?;
        let mut places = None;
        self.replies(&id, BODY_TIMEOUT, |response| {
            let code = match response {
                Response::Data { outcome, .. } | Response::Done { outcome, .. } => &outcome.code,
                _ => return,
            };
            if let Some(ResponseCode::CopyUid(validity, from, to)) = code {
                let (from, to) = (expand(from), expand(to));
                if from.len() == to.len() {
                    places = Some((*validity, from.into_iter().zip(to).collect()));
                }
            }
        })
        .await?;
        if !can_move {
            self.command(&format!("UID STORE {uids} +FLAGS.SILENT (\\Deleted)"))
                .await?;
            self.command(&format!("UID EXPUNGE {uids}")).await?;
        }
        Ok(places)
    }

    /// Creates a folder, inside `parent` (a server name) if given, and returns its server name.
    pub async fn create(&mut self, parent: Option<&str>, title: &str) -> Result<String> {
        let (name, _) = self.place(parent, title).await?;
        if let Err(e) = self.command(&format!("CREATE {}", quote(&name)?)).await {
            return Err(self.explain(e, &name).await);
        }
        // So other mail apps show it too. Not every server has the idea.
        match self.command(&format!("SUBSCRIBE {}", quote(&name)?)).await {
            Err(e) if !e.is_refusal() => Err(e),
            _ => Ok(name),
        }
    }

    /// Says plainly why a folder couldn't get a name: another has it, or in the server's words.
    async fn explain(&mut self, error: Error, name: &str) -> Error {
        if error.is_refusal()
            && let Ok(folders) = self.folders().await
            && folders.iter().any(|(n, _, _)| n.eq_ignore_ascii_case(name))
        {
            return Error::BadFolderName("There's already a folder with that name");
        }
        match refusal(&error.to_string()) {
            Some(why) => Error::Refused(format!("The mail server refused: {why}")),
            None => error,
        }
    }

    /// The server's name for a folder called `title` inside `parent`, and the separator.
    async fn place(&mut self, parent: Option<&str>, title: &str) -> Result<(String, String)> {
        let title = title.trim();
        if title.is_empty() {
            return Err(Error::BadFolderName("the folder needs a name"));
        }
        let mut delimiter = None;
        let id = timed(self.session.run_command("LIST \"\" \"\"")).await?;
        self.replies(&id, TIMEOUT, |response| {
            if let Response::MailboxData(async_imap::imap_proto::MailboxDatum::List(entry)) =
                response
            {
                delimiter = entry.delimiter.as_deref().map(str::to_owned);
            }
        })
        .await?;
        if title.chars().any(char::is_control)
            || delimiter.as_ref().is_some_and(|d| title.contains(d))
        {
            return Err(Error::BadFolderName(
                "folder names can't contain that character",
            ));
        }
        let separator = delimiter.clone().unwrap_or_default();
        let name = match (parent, delimiter) {
            (Some(parent), Some(d)) => format!("{parent}{d}{}", encode_name(title)),
            (Some(_), None) => {
                return Err(Error::Refused(
                    "this mail server doesn't have nested folders".into(),
                ));
            }
            (None, Some(d)) => {
                // Some servers keep everything inside the inbox.
                let inside = format!("INBOX{d}");
                let mut others = self.folders().await?;
                others.retain(|(_, _, role)| *role != Role::Inbox);
                let all = others.iter().all(|(name, _, _)| name.starts_with(&inside));
                let prefix = if all && !others.is_empty() {
                    &inside
                } else {
                    ""
                };
                format!("{prefix}{}", encode_name(title))
            }
            (None, None) => encode_name(title),
        };
        Ok((name, separator))
    }

    /// Renames a folder or moves it inside another, along with the folders inside it. Returns
    /// its new server name and the separator between levels.
    pub async fn rename(
        &mut self,
        name: &str,
        place: &Place,
        title: &str,
    ) -> Result<(String, String)> {
        let (new, delimiter) = match place {
            Place::Top => self.place(None, title).await?,
            Place::Inside(parent) => self.place(Some(parent), title).await?,
            Place::Same => {
                let (new, d) = self.place(None, title).await?;
                match name.rsplit_once(&d).filter(|_| !d.is_empty()) {
                    Some((parent, _)) => (format!("{parent}{d}{}", encode_name(title.trim())), d),
                    None => (new, d),
                }
            }
        };
        let inside = format!("{name}{delimiter}");
        if new == name {
            return Ok((new, delimiter));
        }
        if !delimiter.is_empty() && new.starts_with(&inside) {
            return Err(Error::BadFolderName("a folder can't go inside itself"));
        }
        let rename = format!("RENAME {} {}", quote(name)?, quote(&new)?);
        if let Err(e) = self.command(&rename).await {
            return Err(self.explain(e, &new).await);
        }
        // Servers should bring the folders inside along. Finish the job for any that don't.
        let mut renamed = vec![(name.to_owned(), new.clone())];
        for (old, _, _) in self.folders().await? {
            if let Some(rest) = old.strip_prefix(&inside).filter(|_| !delimiter.is_empty()) {
                let to = format!("{new}{delimiter}{rest}");
                self.command(&format!("RENAME {} {}", quote(&old)?, quote(&to)?))
                    .await?;
                renamed.push((old.clone(), to));
            }
        }
        for (old, new) in renamed {
            // Which folders other mail apps show. Not every server has the idea.
            for command in [
                format!("SUBSCRIBE {}", quote(&new)?),
                format!("UNSUBSCRIBE {}", quote(&old)?),
            ] {
                match self.command(&command).await {
                    Err(e) if !e.is_refusal() => return Err(e),
                    _ => {}
                }
            }
        }
        Ok((new, delimiter))
    }

    /// Waits until something happens in a folder, `limit` passes, or `stop` finishes. Returns
    /// straight away if the folder has already changed since `known`.
    ///
    /// What `stop` gave is returned even if the connection turns out to be dead.
    pub async fn idle<T>(
        mut self,
        folder: &str,
        known: FolderState,
        limit: Duration,
        stop: impl Future<Output = T>,
    ) -> (Option<T>, Result<Self>) {
        let place = |s: FolderState| (s.uid_validity, s.uid_next, s.exists);
        match self.open(folder).await {
            Err(e) => return (None, Err(e)),
            Ok(now) if place(now) != place(known) => return (None, Ok(self)),
            Ok(_) => {}
        }
        let mut handle = self.session.idle();
        if let Err(e) = timed(handle.init()).await {
            return (None, Err(e));
        }
        let stopped = {
            // Dropping `_keep` would end the wait.
            let (news, _keep) = handle.wait_with_timeout(limit);
            tokio::select! {
                biased;
                value = stop => Some(value),
                _ = news => None,
                // The server's own "still here" messages restart the timeout above.
                () = tokio::time::sleep(limit) => None,
            }
        };
        // After the computer has slept, this is where a dead connection is noticed.
        let session = within(Duration::from_secs(10), handle.done()).await;
        (stopped, session.map(|session| Self { session }))
    }

    /// Runs a command that has no interesting answer.
    pub async fn command(&mut self, command: &str) -> Result<()> {
        timed(self.session.run_command_and_check_ok(command)).await
    }

    async fn replies(
        &mut self,
        id: &async_imap::imap_proto::RequestId,
        limit: Duration,
        mut each: impl FnMut(&Response<'_>),
    ) -> Result<()> {
        loop {
            let reply = within(limit, self.session.read_response())
                .await?
                .ok_or(Error::Disconnected)?;
            match reply.parsed() {
                Response::Done {
                    tag,
                    status,
                    outcome,
                } if tag == id => {
                    if *status == Status::Ok {
                        each(reply.parsed());
                        return Ok(());
                    }
                    let why = outcome.information.as_deref().unwrap_or("command refused");
                    return Err(Error::Refused(why.into()));
                }
                other => each(other),
            }
        }
    }

    pub async fn logout(mut self) -> Result<()> {
        timed(self.session.logout()).await
    }
}

fn summarise(attributes: &[AttributeValue<'_>]) -> Summary {
    let mut s = Summary::default();
    for attribute in attributes {
        match attribute {
            AttributeValue::Uid(uid) => s.uid = *uid,
            AttributeValue::Flags(flags) => {
                s.has_flags = true;
                s.flags = flags.iter().map(ToString::to_string).collect();
            }
            AttributeValue::InternalDate(date) => {
                s.date = chrono::DateTime::parse_from_str(date.trim(), "%d-%b-%Y %H:%M:%S %z")
                    .ok()
                    .map(|d| d.timestamp());
            }
            AttributeValue::GmailMsgId(id) => s.gmail_message = Some(*id),
            AttributeValue::GmailThrId(id) => s.gmail_thread = Some(*id),
            AttributeValue::BodySection {
                data: Some(data), ..
            } => s.raw = Some(data.to_vec()),
            _ => {}
        }
    }
    s
}

/// Splits a server's folder name into its levels.
fn folder_path(name: &str, delimiter: Option<&str>) -> String {
    let mut levels: Vec<String> = match delimiter.filter(|d| !d.is_empty()) {
        Some(d) => name.split(d).map(decode_name).collect(),
        None => vec![decode_name(name)],
    };
    if levels[0].eq_ignore_ascii_case("INBOX") {
        levels[0] = "Inbox".into();
    }
    // Gmail's own folders sit under a container that means nothing to people.
    if levels.len() > 1 && ["[Gmail]", "[Google Mail]"].contains(&levels[0].as_str()) {
        levels.remove(0);
    }
    levels.retain(|l| !l.is_empty());
    levels.join(LEVEL)
}

/// Uses the server's own labels for special folders, falling back to common names.
fn role(name: &str, title: &str, attributes: &[NameAttribute<'_>]) -> Role {
    if name.eq_ignore_ascii_case("INBOX") {
        return Role::Inbox;
    }
    for attribute in attributes {
        match attribute {
            NameAttribute::All | NameAttribute::Archive => return Role::Archive,
            NameAttribute::Drafts => return Role::Drafts,
            NameAttribute::Junk => return Role::Junk,
            NameAttribute::Sent => return Role::Sent,
            NameAttribute::Trash => return Role::Trash,
            _ => {}
        }
    }
    let title = title.to_lowercase();
    let last = title.strip_prefix("inbox.").unwrap_or(&title);
    match last.strip_prefix("inbox/").unwrap_or(last) {
        "archive" | "archives" => Role::Archive,
        "drafts" => Role::Drafts,
        "junk" | "spam" | "junk email" | "junk e-mail" | "junk mail" | "bulk mail" => Role::Junk,
        "sent" | "sent items" | "sent messages" | "sent mail" => Role::Sent,
        "trash" | "deleted items" | "deleted messages" | "bin" => Role::Trash,
        _ => Role::Other,
    }
}

fn quote(name: &str) -> Result<String> {
    if name.contains(['\r', '\n', '\0']) {
        return Err(Error::BadFolderName(
            "folder names can't contain that character",
        ));
    }
    let name = name.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("\"{name}\""))
}

fn expand(set: &[UidSetMember]) -> Vec<u32> {
    let mut uids = Vec::new();
    for member in set {
        match member {
            UidSetMember::Uid(uid) => uids.push(*uid),
            UidSetMember::UidRange(range) => uids.extend(range.clone()),
        }
    }
    uids
}

fn name_engine() -> GeneralPurpose {
    let alphabet =
        Alphabet::new("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,")
            .expect("64 characters");
    let config = GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true);
    GeneralPurpose::new(&alphabet, config)
}

fn encode_name(name: &str) -> String {
    let engine = name_engine();
    let mut out = String::new();
    let mut run = Vec::new();
    let flush = |run: &mut Vec<u8>, out: &mut String| {
        if !run.is_empty() {
            out.push('&');
            out.push_str(&engine.encode(&*run));
            out.push('-');
            run.clear();
        }
    };
    for c in name.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut run, &mut out);
            out.push(c);
            if c == '&' {
                out.push('-');
            }
        } else {
            let mut units = [0; 2];
            run.extend(
                c.encode_utf16(&mut units)
                    .iter()
                    .flat_map(|u| u.to_be_bytes()),
            );
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Folder names travel in "modified UTF-7": `&` starts a base64 run of UTF-16, ended by `-`.
fn decode_name(name: &str) -> String {
    let engine = name_engine();
    let mut out = String::new();
    let mut rest = name;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let Some((run, tail)) = after.split_once('-') else {
            return name.to_owned();
        };
        if run.is_empty() {
            out.push('&');
        } else {
            let Ok(bytes) = engine.decode(run) else {
                return name.to_owned();
            };
            let units = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_be_bytes(*b));
            out.extend(char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')));
        }
        rest = tail;
    }
    out + rest
}

/// The server's sentence, out of how the library prints a refusal: `info: Some("[CODE] Sentence")`.
fn refusal(printed: &str) -> Option<&str> {
    let (_, info) = printed.split_once("info: Some(\"")?;
    let info = info.rsplit_once("\")")?.0;
    let code = info
        .starts_with('[')
        .then(|| info.split_once("] "))
        .flatten();
    Some(code.map_or(info, |(_, rest)| rest)).filter(|why| !why.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_put_in_the_servers_words() {
        let no = |info: &str| {
            let printed = format!("code: None, info: Some({info:?})");
            Error::from(async_imap::error::Error::No(printed)).to_string()
        };
        assert_eq!(refusal(&no("[CANNOT] Not here")), Some("Not here"));
        assert_eq!(
            refusal(&no("Too long (Failure)")),
            Some("Too long (Failure)")
        );
        assert_eq!(refusal("the connection was lost"), None);
    }
    use base64::engine::general_purpose::STANDARD;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

    /// Plays a fixed conversation: greeting, then one reply per line received.
    /// `{tag}` in a reply becomes the tag of the most recent tagged command.
    fn server(
        replies: &'static [&'static str],
    ) -> (DuplexStream, tokio::task::JoinHandle<Vec<String>>) {
        let (client, server) = tokio::io::duplex(4096);
        let task = tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(server);
            let mut lines = BufReader::new(read).lines();
            write.write_all(b"* OK ready\r\n").await.unwrap();
            let (mut heard, mut tag) = (Vec::new(), String::new());
            for reply in replies {
                let line = lines.next_line().await.unwrap().unwrap();
                if let Some((first, _)) = line.split_once(' ') {
                    tag = first.to_owned();
                }
                heard.push(line);
                write
                    .write_all(reply.replace("{tag}", &tag).as_bytes())
                    .await
                    .unwrap();
            }
            heard
        });
        (client, task)
    }

    #[tokio::test]
    async fn signs_in_and_reads_gmail_thread_ids() {
        let (stream, task) = server(&[
            "+ \r\n",
            "{tag} OK welcome\r\n",
            "* 1 FETCH (X-GM-THRID 1278455344230334865 X-GM-MSGID 1278455344230334866 X-GM-LABELS (\"\\\\Inbox\" Work) UID 7 FLAGS (\\Seen))\r\n* 2 FETCH (FLAGS (\\Seen))\r\n{tag} OK done\r\n",
        ]);
        let mut imap = Imap::xoauth2(stream, "ann@example.com", &Secret::new("tok"))
            .await
            .unwrap();
        let mut found = Vec::new();
        imap.uid_fetch("7", "(UID FLAGS X-GM-THRID)", |m| found.push(m))
            .await
            .unwrap();
        assert_eq!(
            found.len(),
            1,
            "a flag update without a UID is not a result"
        );
        assert_eq!(found[0].uid, 7);
        assert_eq!(found[0].gmail_thread, Some(1278455344230334865));
        assert_eq!(found[0].gmail_message, Some(1278455344230334866));
        assert!(found[0].seen());

        let heard = task.await.unwrap();
        assert!(heard[0].ends_with("AUTHENTICATE XOAUTH2"));
        assert_eq!(
            STANDARD.decode(&heard[1]).unwrap(),
            b"user=ann@example.com\x01auth=Bearer tok\x01\x01"
        );
    }

    #[tokio::test]
    async fn refused_token_is_reported_as_rejected() {
        let (stream, task) = server(&[
            "+ \r\n",
            "+ eyJzdGF0dXMiOiI0MDAifQ==\r\n",
            "{tag} NO Invalid credentials\r\n",
        ]);
        let result = Imap::xoauth2(stream, "ann@example.com", &Secret::new("old")).await;
        let Err(Error::AuthRejected(why)) = result else {
            panic!("it was refused");
        };
        assert_eq!(why, "Invalid credentials");
        assert_eq!(
            task.await.unwrap()[2],
            "",
            "the error challenge gets an empty reply"
        );
    }

    #[tokio::test]
    async fn failed_fetch_is_an_error() {
        let (stream, _task) = server(&["+ \r\n", "{tag} OK hi\r\n", "{tag} BAD nope\r\n"]);
        let mut imap = Imap::xoauth2(stream, "a@example.com", &Secret::new("t"))
            .await
            .unwrap();
        assert!(imap.uid_fetch("1", "(UID)", |_| ()).await.is_err());
    }

    #[test]
    fn folder_names_and_roles() {
        assert_eq!(decode_name("Entw&APw-rfe"), "Entwürfe");
        assert_eq!(decode_name("R&-D"), "R&D");
        assert_eq!(decode_name("broken&"), "broken&");
        for name in ["R&D", "Entwürfe", "日本語 & more", "📬 Post"] {
            assert_eq!(decode_name(&encode_name(name)), name);
        }
        assert_eq!(encode_name("Entwürfe"), "Entw&APw-rfe");
        let levels = |n, d| folder_path(n, d).replace(LEVEL, ">");
        assert_eq!(levels("Personal/R&-D", Some("/")), "Personal>R&D");
        assert_eq!(levels("[Gmail]/Sent Mail", Some("/")), "Sent Mail");
        assert_eq!(levels("INBOX.a/b", Some(".")), "Inbox>a/b");
        assert_eq!(levels("a/b", None), "a/b");
        assert_eq!(role("x", "x", &[NameAttribute::Trash]), Role::Trash);
        assert_eq!(role("INBOX.Sent", "INBOX.Sent", &[]), Role::Sent);
        assert_eq!(role("Sent things", "Sent things", &[]), Role::Other);
    }
}
