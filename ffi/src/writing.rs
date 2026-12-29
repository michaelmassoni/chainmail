//! Writing mail. A message is saved as a draft from the start, and stays on this device until it's
//! sent.

use satchel_core::accounts::Account;
use satchel_core::compose::{self, Draft, File};
use satchel_core::store::{Outgoing, OutgoingState, View};
use satchel_core::unsubscribe::{self, Way};
use satchel_core::{Error, message};

use crate::{Place, Problem, Result, Satchel, lock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Answer {
    Reply,
    ReplyAll,
    Forward,
}

/// What the user can change while writing.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Typed {
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
}

/// The message being answered or forwarded, which goes along below the text.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Original {
    /// Ready for a web view, with remote images blocked.
    pub page: String,
    /// Otherwise it's forwarded.
    pub answers: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Enclosed {
    pub id: i64,
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Letter {
    pub id: i64,
    pub typed: Typed,
    pub original: Option<Original>,
    pub files: Vec<Enclosed>,
    /// Why it couldn't be sent.
    pub problem: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Progress {
    Draft,
    /// For its turn, or for a connection.
    Waiting,
    Sending,
    Failed,
    /// It may or may not have gone.
    Unsure,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Unsent {
    pub id: i64,
    pub account: String,
    pub to: String,
    pub subject: String,
    pub date: i64,
    pub progress: Progress,
    pub problem: Option<String>,
    pub has_files: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Senders {
    pub addresses: Vec<String>,
    /// Any other address at these works too.
    pub domains: Vec<String>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Completed {
    pub text: String,
    /// In characters.
    pub cursor: u32,
}

/// Puts a suggested person in place of what's being typed at `cursor`.
#[uniffi::export]
pub fn complete(text: String, cursor: u32, person: String) -> Completed {
    let (text, cursor) = compose::complete(&text, cursor as usize, &person);
    Completed {
        text,
        cursor: cursor as u32,
    }
}

/// Whether attachments of this size in all are more than most servers take.
#[uniffi::export]
pub fn is_large(bytes: u64) -> bool {
    bytes > compose::LARGE
}

fn on_its_way() -> Problem {
    Problem::Failed("It's being sent right now".into())
}

#[uniffi::export]
impl Satchel {
    /// Starts a message from a `mailto:` link, or a blank one from an empty string. It's from the
    /// account of the folder being looked at, if that's just one.
    pub fn write(&self, link: String, place: Place) -> Result<Letter> {
        let shown = self.within(place)?;
        let shown = match View::from(place) {
            View::Folder(_) => shown.first().map(|f| f.account.clone()),
            _ => None,
        };
        let accounts = lock(&self.accounts).clone();
        let account = accounts.iter().find(|a| Some(a.id()) == shown);
        let account = account
            .or(accounts.first())
            .ok_or_else(|| Problem::Failed("Add an account first".into()))?;
        self.start(account, &compose::mailto(account, &link), &[], None)
    }

    /// When a message says it was written.
    pub fn written_at(&self, message: i64) -> Result<Option<i64>> {
        let raw = lock(&self.store).raw(message)?.unwrap_or_default();
        Ok(message::date(&raw))
    }

    /// Starts an answer. `when` is the message's date, as the reader would write it.
    pub fn answer(
        &self,
        account: String,
        message: i64,
        kind: Answer,
        when: String,
    ) -> Result<Letter> {
        let gone = || Problem::Failed("The message is no longer here".into());
        let raw = lock(&self.store).raw(message)?.ok_or_else(gone)?;
        let accounts = lock(&self.accounts).clone();
        let account = accounts
            .iter()
            .find(|a| a.id() == account)
            .ok_or_else(gone)?;
        let (draft, files) = match kind {
            Answer::Forward => (
                compose::forward(account, &raw, &when),
                compose::attachments_of(&raw),
            ),
            _ => {
                let everyone = kind == Answer::ReplyAll;
                (compose::reply(account, &raw, everyone, &when), Vec::new())
            }
        };
        self.start(account, &draft, &files, Some(&raw))
    }

    /// Starts the message that leaves a mailing list, for [`Unsubscribe::Write`].
    ///
    /// [`Unsubscribe::Write`]: crate::Unsubscribe::Write
    pub fn unsubscribe_letter(&self, account: String, message: i64) -> Result<Letter> {
        let gone = || Problem::Failed("The message is no longer here".into());
        let raw = lock(&self.store).raw(message)?.ok_or_else(gone)?;
        let accounts = lock(&self.accounts).clone();
        let account = accounts.iter().find(|a| a.id() == account);
        match (account, unsubscribe::way(&raw)) {
            (Some(account), Some(Way::Write(link))) => {
                let draft = unsubscribe::letter(account, &raw, &link);
                self.start(account, &draft, &[], None)
            }
            _ => Err(gone()),
        }
    }

    /// Opens a draft or unsent message again. If it was waiting to be sent, it no longer is.
    pub fn edit(&self, id: i64) -> Result<Letter> {
        // Read first, because reopening it forgets why it wasn't sent.
        let letter = self.letter(id)?;
        if !lock(&self.store).reopen(id)? {
            return Err(on_its_way());
        }
        Ok(letter)
    }

    /// Saves it as a draft. Does nothing if it's being sent, or was discarded.
    pub fn save(&self, id: i64, typed: Typed) -> Result<()> {
        self.keep(id, typed, |_| {})
    }

    /// Every address that can send: each account's, and for a domain that's all yours the ones
    /// used before.
    pub fn senders(&self, current: String) -> Result<Senders> {
        let accounts = lock(&self.accounts).clone();
        let store = lock(&self.store);
        let (mut addresses, mut domains) = (Vec::<String>::new(), Vec::new());
        for account in &accounts {
            let mut own = vec![account.address.clone()];
            if account.settings.any_address {
                own.extend(store.sent_from(&account.id())?);
                own.push(current.clone());
                domains.extend(account.address.rsplit_once('@').map(|(_, d)| d.to_owned()));
            }
            for address in own {
                let known = addresses.iter().any(|a| a.eq_ignore_ascii_case(&address));
                if !known && compose::can_send_from(account, &address) {
                    addresses.push(address);
                }
            }
        }
        Ok(Senders { addresses, domains })
    }

    /// Sends it from another address, with that account's signature.
    pub fn change_sender(&self, typed: Typed, from: String) -> Result<Typed> {
        let new = self.sender(&from)?;
        let body = match self.sender(&typed.from) {
            Ok(old) if old.id() != new.id() => {
                let (old, new) = (old.settings.signature, new.settings.signature);
                compose::swap_signature(&typed.body, &old, &new)
            }
            _ => typed.body.clone(),
        };
        Ok(Typed {
            from,
            body,
            ..typed
        })
    }

    /// Attaches a copy of the file at `path`, which can be deleted afterwards.
    pub fn attach(&self, id: i64, name: String, kind: String, path: String) -> Result<()> {
        let data = std::fs::read(path).map_err(|e| Problem::Failed(e.to_string()))?;
        lock(&self.store).attach(id, &File { name, kind, data })?;
        Ok(())
    }

    pub fn detach(&self, id: i64, file: i64) -> Result<()> {
        Ok(lock(&self.store).detach(id, file)?)
    }

    pub fn enclosed(&self, id: i64) -> Result<Vec<Enclosed>> {
        let files = lock(&self.store).attached(id)?.into_iter();
        Ok(files
            .map(|(id, name, size)| Enclosed { id, name, size })
            .collect())
    }

    /// Sends it without the original.
    pub fn leave_out(&self, id: i64, typed: Typed) -> Result<()> {
        self.keep(id, typed, |draft| draft.intro = None)?;
        Ok(lock(&self.store).set_original(id, None)?)
    }

    /// Gives up the original's formatting, so it can be answered line by line.
    pub fn quote_as_text(&self, id: i64, mut typed: Typed) -> Result<Typed> {
        let (raw, message) = {
            let store = lock(&self.store);
            (store.original(id)?, store.outgoing(id)?)
        };
        if let (Some(raw), Some(intro)) = (raw, message.and_then(|m| m.draft.intro)) {
            typed.body += &compose::quote_as_text(&intro, &raw);
            self.leave_out(id, typed.clone())?;
        }
        Ok(typed)
    }

    /// There's nothing in it worth keeping.
    pub fn is_blank(&self, id: i64, typed: Typed) -> Result<bool> {
        let signature = self.sender(&typed.from)?.settings.signature;
        let store = lock(&self.store);
        let message = store.outgoing(id)?;
        let draft = message.map(|m| m.draft).unwrap_or_default();
        Ok(filled(draft, typed).is_blank(&signature) && store.attached(id)?.is_empty())
    }

    /// Deletes it, unless it's being sent.
    pub fn discard(&self, id: i64) -> Result<()> {
        lock(&self.store).discard(id)?;
        Ok(())
    }

    /// It speaks of an attachment, and has none.
    pub fn lacks_attachment(&self, id: i64, typed: Typed) -> Result<bool> {
        let signature = self.sender(&typed.from)?.settings.signature;
        Ok(compose::mentions_attachment(&typed.body, &signature)
            && lock(&self.store).attached(id)?.is_empty())
    }

    /// Finishes it. As with `act`, it doesn't go until `settle`, and `undo` makes it a draft again.
    pub fn send(&self, id: i64, typed: Typed) -> Result<u64> {
        let account = self.sender(&typed.from)?;
        self.save(id, typed)?;
        let mut latest = lock(&self.latest);
        let store = lock(&self.store);
        let message = store.outgoing(id)?;
        let message = message
            .filter(|m| m.state == OutgoingState::Draft)
            .ok_or_else(on_its_way)?;
        let built = compose::build(
            &message.draft,
            &account.settings.name,
            store.files(id)?,
            store.original(id)?.as_deref(),
            // Unchanged since an earlier try, it keeps its ID.
            message.message_id,
        )?;
        // Before this one is held, or it would be let go along with the last.
        self.let_go(&mut latest, &store)?;
        if !store.queue(id, &built)? {
            return Err(on_its_way());
        }
        Ok(latest.next(Some(id)))
    }

    /// Drafts, and messages that haven't gone, newest first.
    pub fn unsent(&self) -> Result<Vec<Unsent>> {
        let list = lock(&self.store).unsent()?;
        Ok(list.into_iter().map(unsent).collect())
    }

    /// People who may be meant by what's being typed at `cursor`, in characters.
    pub fn suggest(&self, text: String, cursor: u32) -> Result<Vec<String>> {
        Ok(compose::suggest(
            &lock(&self.store),
            &text,
            cursor as usize,
        )?)
    }
}

impl Satchel {
    /// The account that sends from an address.
    fn sender(&self, address: &str) -> Result<Account> {
        let accounts = lock(&self.accounts);
        let exact = accounts
            .iter()
            .find(|a| a.address.eq_ignore_ascii_case(address));
        exact
            .or_else(|| accounts.iter().find(|a| compose::can_send_from(a, address)))
            .cloned()
            .ok_or_else(|| Error::BadAddress(address.to_owned()).into())
    }

    fn start(
        &self,
        account: &Account,
        draft: &Draft,
        files: &[File],
        original: Option<&[u8]>,
    ) -> Result<Letter> {
        let id = {
            let store = lock(&self.store);
            let (id, _) = store.save_draft(None, &account.id(), draft)?;
            let filled = || {
                for file in files {
                    store.attach(id, file)?;
                }
                match original.filter(|_| draft.intro.is_some()) {
                    Some(raw) => store.set_original(id, Some(raw)),
                    None => Ok(()),
                }
            };
            if let Err(e) = filled() {
                // Half a message mustn't be left behind.
                let _ = store.discard(id);
                return Err(e.into());
            }
            id
        };
        self.letter(id)
    }

    fn letter(&self, id: i64) -> Result<Letter> {
        let (message, raw) = {
            let store = lock(&self.store);
            let gone = || Problem::Failed("The message is no longer here".into());
            (
                store.outgoing(id)?.ok_or_else(gone)?,
                store.original(id)?.unwrap_or_default(),
            )
        };
        let draft = message.draft;
        let html = draft.intro.as_ref().and_then(|_| message::body(&raw).html);
        Ok(Letter {
            id,
            original: html.map(|html| Original {
                page: message::html_page(&html, false),
                answers: draft.answers,
            }),
            files: self.enclosed(id)?,
            problem: message.problem,
            typed: Typed {
                from: draft.from,
                to: draft.to,
                cc: draft.cc,
                bcc: draft.bcc,
                subject: draft.subject,
                body: draft.body,
            },
        })
    }

    fn keep(&self, id: i64, typed: Typed, change: impl FnOnce(&mut Draft)) -> Result<()> {
        let account = self.sender(&typed.from)?;
        let store = lock(&self.store);
        if let Some(message) = store.outgoing(id)? {
            let mut draft = filled(message.draft, typed);
            change(&mut draft);
            store.save_draft(Some(id), &account.id(), &draft)?;
        }
        Ok(())
    }

    /// Forgets messages that were started and left with nothing in them, such as when Android
    /// stopped the app.
    pub(crate) fn forget_blanks(&self) -> Result<()> {
        // In its own statement, so the store isn't still locked inside the loop.
        let unsent = lock(&self.store).unsent()?;
        for message in unsent {
            let signature = self
                .sender(&message.draft.from)
                .map(|a| a.settings.signature);
            if message.state == OutgoingState::Draft
                && !message.has_files
                && message.draft.is_blank(&signature.unwrap_or_default())
            {
                lock(&self.store).discard(message.id)?;
            }
        }
        Ok(())
    }
}

pub(crate) fn unsent(m: Outgoing) -> Unsent {
    Unsent {
        id: m.id,
        account: m.account,
        to: m.draft.to,
        subject: m.draft.subject,
        date: m.updated,
        progress: match m.state {
            OutgoingState::Draft => Progress::Draft,
            OutgoingState::Queued => Progress::Waiting,
            OutgoingState::Sending | OutgoingState::Sent => Progress::Sending,
            OutgoingState::Failed => Progress::Failed,
            OutgoingState::Unsure => Progress::Unsure,
        },
        problem: m.problem,
        has_files: m.has_files,
    }
}

/// The parts that aren't shown, such as what it replies to, stay as they were.
fn filled(draft: Draft, typed: Typed) -> Draft {
    Draft {
        from: typed.from,
        to: typed.to,
        cc: typed.cc,
        bcc: typed.bcc,
        subject: typed.subject,
        body: typed.body,
        ..draft
    }
}
