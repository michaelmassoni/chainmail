//! Sends finished messages. Once a message may have reached the server, it's never sent again
//! without asking: a repeat is worse than a question.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lettre::AsyncTransport;
use lettre::address::Envelope;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::engine::Event;
use crate::smtp::{self, Mailer};
use crate::store::{Sending, Store};
use crate::sync::lock;
use crate::{Error, Result};

pub(crate) struct Outbox<C> {
    pub account: String,
    /// Gmail files its own copy of sent mail. For other servers we add one.
    pub files_itself: bool,
    /// Signs in to the outgoing server.
    pub connect: C,
    pub store: Arc<Mutex<Store>>,
    pub events: UnboundedSender<Event>,
}

impl<F, C> Outbox<C>
where
    F: Future<Output = Result<Mailer>> + Send,
    C: Fn() -> F + Send + Sync,
{
    /// `wake` says there may be something to send; `sent` is told after each success.
    pub async fn run(self, mut wake: UnboundedReceiver<()>, sent: impl Fn()) {
        let mut failures = 0;
        loop {
            let wait = match self.send_all(&sent).await {
                Ok(()) => {
                    failures = 0;
                    Duration::MAX
                }
                Err(_) => {
                    // Offline. Nothing was handed over, so trying again is safe.
                    failures += 1;
                    Duration::from_secs(10 << failures.min(5))
                }
            };
            if let Ok(None) = tokio::time::timeout(wait, wake.recv()).await {
                return;
            }
            while wake.try_recv().is_ok() {}
        }
    }

    async fn send_all(&self, sent: &impl Fn()) -> Result<()> {
        loop {
            let next = lock(&self.store).next_to_send(&self.account)?;
            let Some(next) = next else { return Ok(()) };
            // Up to and including signing in, nothing has been handed over.
            let ready = async {
                let mailer = (self.connect)().await?;
                smtp::check(&mailer).await?;
                Ok(mailer)
            };
            let mailer = match ready.await {
                Ok(mailer) => mailer,
                Err(e @ (Error::SignInExpired | Error::AuthRejected(_) | Error::Keyring(_))) => {
                    // Repeating a wrong password can lock an account, so wait to be asked.
                    self.stopped(&next, "failed", &e.to_string())?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let envelope = match envelope(&next) {
                Ok(envelope) => envelope,
                Err(e) => {
                    self.stopped(&next, "failed", &e.to_string())?;
                    continue;
                }
            };
            // Written down first: if Satchel dies now, it will know not to send this again. If
            // it was just reopened for editing, leave it.
            if !lock(&self.store).start_sending(next.id)? {
                continue;
            }
            match mailer.send_raw(&envelope, &next.raw).await {
                Ok(_) => {
                    lock(&self.store).sent(next.id, !self.files_itself)?;
                    let _ = self.events.send(Event::Sent(self.account.clone()));
                    sent();
                }
                // A clear "no", or a message lettre wouldn't send: it can't have gone.
                Err(e) if e.is_permanent() || e.is_transient() || e.is_client() => {
                    self.stopped(&next, "failed", &e.to_string())?;
                }
                Err(e) => self.stopped(&next, "unsure", &e.to_string())?,
            }
        }
    }

    fn stopped(&self, message: &Sending, state: &str, why: &str) -> Result<()> {
        let why = match state {
            "unsure" => {
                format!("This may already have been sent: the connection was lost ({why}).")
            }
            _ => format!("Not sent: {why}."),
        };
        lock(&self.store).not_sent(message.id, state, &why)?;
        let _ = self.events.send(Event::NotSent(self.account.clone()));
        Ok(())
    }
}

fn envelope(message: &Sending) -> Result<Envelope> {
    let parse = |a: &String| a.parse().map_err(|_| Error::BadAddress(a.clone()));
    let to = message
        .recipients
        .iter()
        .map(parse)
        .collect::<Result<_>>()?;
    Envelope::new(Some(parse(&message.from)?), to).map_err(|_| Error::NoRecipients)
}
