//! A thin layer over `async-imap`.
//!
//! `async-imap`'s own `Fetch` type has no accessor for Gmail thread IDs, so [`Imap::uid_fetch`]
//! sends the command itself and reads the attributes from the parsed responses.

use std::fmt::Debug;
use std::future::Future;
use std::time::Duration;

use async_imap::imap_proto::{AttributeValue, Response, Status};
use async_imap::{Authenticator, Client, Session};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use crate::{Error, Result, Secret, tls};

const TIMEOUT: Duration = Duration::from_secs(60);

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Debug + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Debug + Send> Stream for T {}

pub struct Imap<S: Stream = TlsStream<TcpStream>> {
    session: Session<S>,
}

/// What the message list needs. Fields the server didn't send are empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub uid: u32,
    pub flags: Vec<String>,
    pub modseq: Option<u64>,
    pub gmail_message: Option<u64>,
    pub gmail_thread: Option<u64>,
    pub gmail_labels: Vec<String>,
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
    tokio::time::timeout(TIMEOUT, work)
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(Into::into)
}

impl Imap {
    pub async fn gmail(address: &str, access_token: &Secret) -> Result<Self> {
        let stream = timed(tls::connect("imap.gmail.com", 993)).await?;
        Self::xoauth2(stream, address, access_token).await
    }
}

impl<S: Stream> Imap<S> {
    pub async fn xoauth2(stream: S, address: &str, access_token: &Secret) -> Result<Self> {
        let mut client = Client::new(stream);
        timed(client.read_response())
            .await?
            .ok_or(Error::Disconnected)?;
        let first = format!(
            "user={address}\x01auth=Bearer {}\x01\x01",
            access_token.expose()
        );
        let auth = Xoauth2 { first: Some(first) };
        let session = tokio::time::timeout(TIMEOUT, client.authenticate("XOAUTH2", auth))
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|(e, _)| match e {
                async_imap::error::Error::No(why) => Error::AuthRejected(why.to_string()),
                other => other.into(),
            })?;
        Ok(Self { session })
    }

    pub async fn has(&mut self, capability: &str) -> Result<bool> {
        Ok(timed(self.session.capabilities())
            .await?
            .has_str(capability))
    }

    /// Opens a folder read-only and returns how many messages it holds.
    pub async fn examine(&mut self, folder: &str) -> Result<u32> {
        Ok(timed(self.session.examine(folder)).await?.exists)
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

    /// Fetches flags, plus Gmail's IDs and labels when `gmail` is set. Never marks mail as read.
    pub async fn uid_fetch(&mut self, uids: &str, gmail: bool) -> Result<Vec<Summary>> {
        let items = if gmail {
            "UID FLAGS X-GM-MSGID X-GM-THRID X-GM-LABELS"
        } else {
            "UID FLAGS"
        };
        let id = timed(
            self.session
                .run_command(format!("UID FETCH {uids} ({items})")),
        )
        .await?;
        let mut found = Vec::new();
        loop {
            let reply = timed(self.session.read_response())
                .await?
                .ok_or(Error::Disconnected)?;
            match reply.parsed() {
                Response::Fetch(_, attributes) => {
                    let summary = summarise(attributes);
                    // Servers may slip in flag updates for other messages, without a UID.
                    if summary.uid != 0 {
                        found.push(summary);
                    }
                }
                Response::Done {
                    tag,
                    status,
                    outcome,
                } if *tag == id => {
                    if *status == Status::Ok {
                        return Ok(found);
                    }
                    let why = outcome.information.as_deref().unwrap_or("fetch refused");
                    return Err(async_imap::error::Error::Bad(why.into()).into());
                }
                _ => {}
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
            AttributeValue::ModSeq(n) => s.modseq = Some(*n),
            AttributeValue::Flags(flags) => {
                s.flags = flags.iter().map(ToString::to_string).collect();
            }
            AttributeValue::GmailMsgId(id) => s.gmail_message = Some(*id),
            AttributeValue::GmailThrId(id) => s.gmail_thread = Some(*id),
            AttributeValue::GmailLabels(labels) => {
                s.gmail_labels = labels.iter().map(ToString::to_string).collect();
            }
            _ => {}
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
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
        let found = imap.uid_fetch("7", true).await.unwrap();
        assert_eq!(
            found.len(),
            1,
            "a flag update without a UID is not a result"
        );
        assert_eq!(found[0].uid, 7);
        assert_eq!(found[0].gmail_thread, Some(1278455344230334865));
        assert_eq!(found[0].gmail_message, Some(1278455344230334866));
        assert_eq!(found[0].gmail_labels.len(), 2);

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
        assert!(matches!(result, Err(Error::AuthRejected(_))));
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
        assert!(imap.uid_fetch("1", false).await.is_err());
    }
}
