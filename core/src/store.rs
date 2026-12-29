//! The local copy of your mail, in SQLite. It can always be rebuilt from the servers.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::Result;
use crate::compose::{Built, Draft, File, recipients_of};
use crate::message::{Meta, searchable};

/// One entry per version of the database, each building on the last. Only ever add to the end.
const SCHEMA: [&str; 5] = [
    "
CREATE TABLE folders (
    id INTEGER PRIMARY KEY,
    account TEXT NOT NULL,
    name TEXT NOT NULL,
    title TEXT NOT NULL,
    role TEXT NOT NULL,
    uid_validity INTEGER,
    uid_next INTEGER,
    modseq INTEGER,
    exist INTEGER,
    extra INTEGER NOT NULL DEFAULT 0,
    more INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account, name)
);
CREATE TABLE messages (
    id INTEGER PRIMARY KEY,
    account TEXT NOT NULL,
    key TEXT NOT NULL,
    thread TEXT NOT NULL,
    date INTEGER NOT NULL,
    subject TEXT NOT NULL,
    from_name TEXT NOT NULL,
    from_address TEXT NOT NULL,
    recipients TEXT NOT NULL,
    preview TEXT NOT NULL,
    attachments INTEGER NOT NULL,
    seen INTEGER NOT NULL,
    flagged INTEGER NOT NULL,
    UNIQUE (account, key)
);
CREATE INDEX messages_thread ON messages (account, thread);
CREATE TABLE raw (
    message INTEGER PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
    data BLOB NOT NULL
);
-- Which folders a message is in. Gmail shows one message in several.
CREATE TABLE locations (
    folder INTEGER NOT NULL REFERENCES folders (id) ON DELETE CASCADE,
    uid INTEGER NOT NULL,
    message INTEGER NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    PRIMARY KEY (folder, uid)
) WITHOUT ROWID;
CREATE INDEX locations_message ON locations (message);
-- Every message ID a thread has mentioned, so replies can arrive in any order.
CREATE TABLE mentions (
    account TEXT NOT NULL,
    message_id TEXT NOT NULL,
    thread TEXT NOT NULL,
    PRIMARY KEY (account, message_id)
) WITHOUT ROWID;
CREATE INDEX mentions_thread ON mentions (account, thread);
",
    "
-- What you've done that the server doesn't know about yet.
CREATE TABLE actions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    folder INTEGER NOT NULL REFERENCES folders (id) ON DELETE CASCADE,
    uid INTEGER NOT NULL,
    message INTEGER NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    -- seen or unseen; archive, trash or move
    kind TEXT NOT NULL,
    target INTEGER REFERENCES folders (id) ON DELETE CASCADE,
    -- Still waiting in case you press Undo.
    held INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX actions_location ON actions (folder, uid);
CREATE INDEX actions_message ON actions (message);
-- `locations` always matches the server. This is what you should see: the same, without
-- anything on its way out.
CREATE VIEW shown AS SELECT folder, uid, message FROM locations l
    WHERE NOT EXISTS (SELECT 1 FROM actions a WHERE a.folder = l.folder AND a.uid = l.uid
                      AND a.kind NOT IN ('seen', 'unseen'));
",
    "
-- Messages you're writing or sending.
CREATE TABLE outgoing (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account TEXT NOT NULL,
    -- draft; queued; sending; sent (still to be copied to Sent); failed; or unsure, when the
    -- connection was lost at a moment when it may or may not have gone
    state TEXT NOT NULL,
    draft TEXT NOT NULL,
    updated INTEGER NOT NULL,
    held INTEGER NOT NULL DEFAULT 0,
    problem TEXT,
    message_id TEXT,
    recipients TEXT,
    raw BLOB
);
CREATE TABLE files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    outgoing INTEGER NOT NULL REFERENCES outgoing (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    data BLOB NOT NULL
);
CREATE INDEX files_outgoing ON files (outgoing);
-- For suggesting addresses.
CREATE TABLE people (
    account TEXT NOT NULL,
    address TEXT NOT NULL,
    name TEXT NOT NULL,
    -- How often you've written to them, and they to you.
    sent INTEGER NOT NULL DEFAULT 0,
    seen INTEGER NOT NULL DEFAULT 0,
    last INTEGER NOT NULL,
    PRIMARY KEY (account, address)
) WITHOUT ROWID;
",
    "
-- The message being forwarded, if its formatting goes along.
ALTER TABLE outgoing ADD COLUMN original BLOB;
CREATE VIRTUAL TABLE search USING fts5(subject, people, body,
    tokenize = 'unicode61 remove_diacritics 2', prefix = '2 3');
-- Deleted mail shouldn't linger here either.
INSERT INTO search (search, rank) VALUES ('secure-delete', 1);
ALTER TABLE messages ADD COLUMN indexed INTEGER NOT NULL DEFAULT 0;
CREATE INDEX messages_unindexed ON messages (id) WHERE NOT indexed;
CREATE TRIGGER messages_deleted AFTER DELETE ON messages BEGIN
    DELETE FROM search WHERE rowid = old.id;
END;
",
    "
-- Stars wait to be sent as read marks do, and don't take a message out of its folder either.
DROP VIEW shown;
CREATE VIEW shown AS SELECT folder, uid, message FROM locations l
    WHERE NOT EXISTS (SELECT 1 FROM actions a WHERE a.folder = l.folder AND a.uid = l.uid
                      AND a.kind NOT IN ('seen', 'unseen', 'star', 'unstar'));
",
];

/// Separates the levels of a nested folder's path. No folder name can contain it.
pub const LEVEL: &str = "\u{1f}";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Inbox,
    Drafts,
    Sent,
    Archive,
    Junk,
    Trash,
    Other,
}

impl Role {
    const ALL: [(Role, &str); 7] = [
        (Role::Inbox, "inbox"),
        (Role::Drafts, "drafts"),
        (Role::Sent, "sent"),
        (Role::Archive, "archive"),
        (Role::Junk, "junk"),
        (Role::Trash, "trash"),
        (Role::Other, "other"),
    ];

    fn id(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(r, _)| *r == self)
            .expect("listed")
            .1
    }

    /// On Gmail, archiving from a label would quietly remove the label, so it's only for inboxes.
    pub fn can_archive(self) -> bool {
        self == Role::Inbox
    }

    /// Deleting means moving to the trash, so there's nowhere to go from there.
    pub fn can_delete(self) -> bool {
        self != Role::Trash
    }

    /// Whether its mail can be marked as spam.
    pub fn can_be_spam(self) -> bool {
        matches!(self, Role::Inbox | Role::Archive | Role::Other)
    }

    /// Whether mail can be moved here by hand. Drafts and Sent hold what you wrote.
    pub fn takes_mail(self) -> bool {
        !matches!(self, Role::Drafts | Role::Sent)
    }

    fn from_id(id: &str) -> Self {
        Self::ALL
            .iter()
            .find(|(_, i)| *i == id)
            .map_or(Role::Other, |(r, _)| *r)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub id: i64,
    pub account: String,
    /// The server's name for it, exactly as sent.
    pub name: String,
    pub title: String,
    /// How far to indent it: 0 at the top, 1 inside another folder, and so on.
    pub depth: u32,
    pub role: Role,
    pub unread: u32,
    /// There is older mail on the server that isn't stored here.
    pub more: bool,
    /// And how much, as of the last sync.
    pub missing: u32,
    /// It hasn't been downloaded yet, or older mail has been asked for and hasn't all come.
    pub pending: bool,
}

/// What the server last said about a folder. If it says the same again, nothing has changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FolderState {
    pub uid_validity: Option<u32>,
    pub uid_next: Option<u32>,
    pub modseq: Option<u64>,
    pub exists: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// One kind of folder across every account.
    All(Role),
    Folder(i64),
    /// Drafts and messages that haven't gone. These come from [`Store::unsent`].
    Unsent,
}

impl View {
    /// For queries: the role it means across accounts, and the one folder. One of them matches
    /// nothing.
    fn ids(self) -> (&'static str, i64) {
        match self {
            View::All(role) => (role.id(), 0),
            View::Folder(id) => ("", id),
            View::Unsent => ("", 0),
        }
    }

    pub fn includes(self, folder: &Folder) -> bool {
        match self {
            View::All(role) => folder.role == role,
            View::Folder(id) => folder.id == id,
            View::Unsent => false,
        }
    }
}

/// Narrows a search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Only this folder, instead of everywhere.
    pub within: Option<View>,
    pub unread: bool,
    pub starred: bool,
    pub files: bool,
    /// Spam and trash as well, when looking everywhere.
    pub hidden: bool,
    /// The conversation being read. It stays among the unread or starred ones until you leave it.
    pub keep: Option<(String, String)>,
}

impl Filter {
    /// Whether it says something without any words to look for.
    pub fn is_enough(&self, text: &str) -> bool {
        text.trim().is_empty() && (self.unread || self.starred || self.files)
    }
}

/// Where to move mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The account's archive or trash, created if it doesn't have one.
    Archive,
    Trash,
    /// Only for filing copies of what you send.
    Sent,
    /// Spam is created if missing as well. Many servers learn from what's moved in and out.
    Spam,
    Inbox,
    Folder(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Seen(bool),
    Starred(bool),
    Move(Target),
}

/// Messages in one folder waiting for the same change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub change: Change,
    pub folder: i64,
    /// The server's name for the folder.
    pub name: String,
    pub uid_validity: Option<u32>,
    /// `(action, uid)`
    pub items: Vec<(i64, u32)>,
}

/// One row of the message list.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Thread {
    pub account: String,
    pub thread: String,
    pub date: i64,
    pub subject: String,
    pub from_name: String,
    pub recipients: String,
    pub preview: String,
    pub unread: bool,
    pub has_attachments: bool,
    pub count: u32,
    pub starred: bool,
}

/// Of the folders a conversation is in, which one to call its place.
const MAIN_FIRST: &str = "CASE f.role WHEN 'inbox' THEN 0 WHEN 'other' THEN 1 WHEN 'archive' THEN 2
    ELSE 3 END, m.date DESC, f.id";

fn thread_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Thread> {
    Ok(Thread {
        account: r.get(0)?,
        thread: r.get(1)?,
        date: r.get(2)?,
        subject: r.get(3)?,
        from_name: r.get(4)?,
        recipients: r.get(5)?,
        preview: r.get(6)?,
        unread: r.get(7)?,
        has_attachments: r.get(8)?,
        count: r.get(9)?,
        starred: r.get(10)?,
    })
}

/// A message that has just come in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub account: String,
    pub thread: String,
    pub from_name: String,
    pub subject: String,
    /// The first lines of what it says.
    pub opening: String,
    pub date: i64,
}

/// One message in an open conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredMessage {
    pub id: i64,
    pub date: i64,
    pub subject: String,
    pub from_name: String,
    pub from_address: String,
    pub recipients: String,
    pub preview: String,
    pub seen: bool,
    pub starred: bool,
}

/// A message to be stored.
pub struct Incoming<'a> {
    pub uid: u32,
    /// Identifies the same message in different folders.
    pub key: &'a str,
    /// The server's own thread ID, if it has them.
    pub thread: Option<String>,
    pub date: i64,
    pub seen: bool,
    pub flagged: bool,
    pub meta: &'a Meta,
    pub raw: &'a [u8],
}

/// A message you're writing or sending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub id: i64,
    pub account: String,
    pub state: OutgoingState,
    pub draft: Draft,
    pub updated: i64,
    /// Why it hasn't been sent.
    pub problem: Option<String>,
    pub message_id: Option<String>,
    pub has_files: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutgoingState {
    Draft,
    /// Waiting for its turn, or for a connection.
    Queued,
    Sending,
    Sent,
    /// It definitely didn't go.
    Failed,
    /// It may or may not have gone.
    Unsure,
}

/// A finished message, ready to hand over.
pub(crate) struct Sending {
    pub id: i64,
    pub from: String,
    pub recipients: Vec<String>,
    pub raw: Vec<u8>,
}

pub(crate) struct Unfiled {
    pub id: i64,
    pub message_id: String,
    pub raw: Vec<u8>,
}

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::prepare(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(mut db: Connection) -> Result<Self> {
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        // Deleted mail shouldn't linger in the file.
        db.pragma_update(None, "secure_delete", true)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        for step in SCHEMA.iter().skip(version as usize) {
            tx.execute_batch(step)?;
        }
        if (1..3).contains(&version) {
            gather_people(&tx)?;
        }
        if version < SCHEMA.len() as i64 {
            tx.pragma_update(None, "user_version", SCHEMA.len() as i64)?;
        }
        tx.commit()?;
        Ok(Self { db })
    }

    /// Takes `(server name, path, role)`, with [`LEVEL`] between the path's levels.
    /// Makes the stored folders match the server's list, dropping any that have gone.
    pub fn set_folders(&mut self, account: &str, list: &[(String, String, Role)]) -> Result<()> {
        let tx = self.db.transaction()?;
        for (name, title, role) in list {
            tx.execute(
                "INSERT INTO folders (account, name, title, role) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (account, name) DO UPDATE SET title = ?3, role = ?4",
                params![account, name, title, role.id()],
            )?;
        }
        let known: Vec<(i64, String)> = tx
            .prepare("SELECT id, name FROM folders WHERE account = ?1")?
            .query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, name) in known {
            if !list.iter().any(|(n, _, _)| *n == name) {
                tx.execute("DELETE FROM folders WHERE id = ?1", [id])?;
            }
        }
        drop_orphans(&tx, account)?;
        tx.commit()?;
        Ok(())
    }

    /// Folders in display order: the usual ones first, then the rest by name, with nested
    /// folders straight after the one they're in.
    pub fn folders(&self, account: &str) -> Result<Vec<Folder>> {
        let folders = self
            .db
            .prepare_cached(
                "SELECT id, name, title, role, more,
                    (SELECT COUNT(*) FROM shown l JOIN messages m ON m.id = l.message
                     WHERE l.folder = folders.id AND m.seen = 0),
                    MAX(0, IFNULL(exist, 0)
                        - (SELECT COUNT(*) FROM locations WHERE folder = folders.id)),
                    exist IS NULL
                 FROM folders WHERE account = ?1",
            )?
            .query_map([account], |r| {
                Ok(Folder {
                    id: r.get(0)?,
                    account: account.to_owned(),
                    name: r.get(1)?,
                    title: r.get(2)?,
                    depth: 0,
                    role: Role::from_id(&r.get::<_, String>(3)?),
                    more: r.get(4)?,
                    unread: r.get(5)?,
                    missing: r.get(6)?,
                    pending: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(arrange(folders))
    }

    pub fn state(&self, folder: i64) -> Result<FolderState> {
        Ok(self.db.query_row(
            "SELECT uid_validity, uid_next, modseq, exist FROM folders WHERE id = ?1",
            [folder],
            |r| {
                Ok(FolderState {
                    uid_validity: r.get(0)?,
                    uid_next: r.get(1)?,
                    modseq: r.get::<_, Option<i64>>(2)?.map(|n| n as u64),
                    exists: r.get(3)?,
                })
            },
        )?)
    }

    /// Recorded before a folder's first messages, so their numbers can always be checked.
    pub fn set_uid_validity(&self, folder: i64, uid_validity: Option<u32>) -> Result<()> {
        self.db.execute(
            "UPDATE folders SET uid_validity = ?2 WHERE id = ?1",
            params![folder, uid_validity],
        )?;
        Ok(())
    }

    pub fn set_state(&self, folder: i64, state: FolderState, more: bool) -> Result<()> {
        self.db.execute(
            "UPDATE folders SET uid_validity = ?2, uid_next = ?3, modseq = ?4, exist = ?5, more = ?6
             WHERE id = ?1",
            params![
                folder,
                state.uid_validity,
                state.uid_next,
                state.modseq.map(|n| n as i64),
                state.exists,
                more
            ],
        )?;
        Ok(())
    }

    /// Has the next sync look at every folder in full, even if nothing seems to have changed there.
    pub fn recheck(&self) -> Result<()> {
        self.db.execute("UPDATE folders SET modseq = NULL", [])?;
        Ok(())
    }

    /// Forgets a folder's contents, for when the server has renumbered it.
    pub fn reset_folder(&mut self, folder: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM locations WHERE folder = ?1", [folder])?;
        // The old numbers could now mean different messages.
        tx.execute("DELETE FROM actions WHERE folder = ?1", [folder])?;
        tx.execute(
            "UPDATE folders SET uid_validity = NULL, uid_next = NULL, modseq = NULL, exist = NULL
             WHERE id = ?1",
            [folder],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// How many messages beyond the usual window the user has asked for.
    pub fn extra(&self, folder: i64) -> Result<usize> {
        let extra: i64 =
            self.db
                .query_row("SELECT extra FROM folders WHERE id = ?1", [folder], |r| {
                    r.get(0)
                })?;
        Ok(extra.max(0) as usize)
    }

    /// Asks for more old mail at the next sync.
    pub fn want_older(&self, folder: i64, count: usize) -> Result<()> {
        self.db.execute(
            "UPDATE folders SET extra = extra + ?2, exist = NULL WHERE id = ?1",
            params![folder, count as i64],
        )?;
        Ok(())
    }

    pub fn uids(&self, folder: i64) -> Result<BTreeSet<u32>> {
        Ok(self
            .db
            .prepare_cached("SELECT uid FROM locations WHERE folder = ?1")?
            .query_map([folder], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Records that an already stored message is in this folder too. False if it isn't stored.
    pub fn link(&self, account: &str, folder: i64, uid: u32, key: &str) -> Result<bool> {
        let changed = self.db.execute(
            "INSERT OR REPLACE INTO locations (folder, uid, message)
             SELECT ?1, ?2, id FROM messages WHERE account = ?3 AND key = ?4",
            params![folder, uid, account, key],
        )?;
        Ok(changed > 0)
    }

    pub fn add(&mut self, account: &str, folder: i64, new: &Incoming<'_>) -> Result<()> {
        let tx = self.db.transaction()?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT id FROM messages WHERE account = ?1 AND key = ?2",
                params![account, new.key],
                |r| r.get(0),
            )
            .optional()?;
        let id = match existing {
            Some(id) => id,
            None => {
                let thread = match &new.thread {
                    Some(thread) => thread.clone(),
                    None => join_thread(&tx, account, new)?,
                };
                tx.execute(
                    "INSERT INTO messages (account, key, thread, date, subject, from_name,
                        from_address, recipients, preview, attachments, seen, flagged)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        account,
                        new.key,
                        thread,
                        new.date,
                        new.meta.subject,
                        new.meta.from_name,
                        new.meta.from_address,
                        new.meta.to,
                        new.meta.preview,
                        new.meta.has_attachments,
                        new.seen,
                        new.flagged
                    ],
                )?;
                let id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO raw (message, data) VALUES (?1, ?2)",
                    params![id, new.raw],
                )?;
                remember_people(&tx, account, folder, new)?;
                make_searchable(&tx, id, new.raw)?;
                id
            }
        };
        tx.execute(
            "INSERT OR REPLACE INTO locations (folder, uid, message) VALUES (?1, ?2, ?3)",
            params![folder, new.uid, id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Updates read and flagged marks, given as `(uid, seen, flagged)`. Your own changes win
    /// until the server has them.
    pub fn set_flags(&mut self, folder: i64, flags: &[(u32, bool, bool)]) -> Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut update = tx.prepare_cached(
                "UPDATE messages SET
                    seen = CASE WHEN EXISTS (SELECT 1 FROM actions WHERE message = messages.id
                        AND kind IN ('seen', 'unseen')) THEN seen ELSE ?3 END,
                    flagged = CASE WHEN EXISTS (SELECT 1 FROM actions WHERE message = messages.id
                        AND kind IN ('star', 'unstar')) THEN flagged ELSE ?4 END
                 WHERE id = (SELECT message FROM locations WHERE folder = ?1 AND uid = ?2)
                   AND (seen != ?3 OR flagged != ?4)",
            )?;
            for (uid, seen, flagged) in flags {
                update.execute(params![folder, uid, seen, flagged])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Removes messages from a folder, and altogether if they're in no other.
    pub fn remove(&mut self, account: &str, folder: i64, uids: &BTreeSet<u32>) -> Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut delete =
                tx.prepare_cached("DELETE FROM locations WHERE folder = ?1 AND uid = ?2")?;
            for uid in uids {
                delete.execute(params![folder, uid])?;
            }
        }
        drop_orphans(&tx, account)?;
        tx.commit()?;
        Ok(())
    }

    /// Clears out messages that are no longer in any folder.
    pub fn tidy(&mut self, account: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        drop_orphans(&tx, account)?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_account(&mut self, account: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        for table in ["messages", "folders", "mentions", "outgoing", "people"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE account = ?1"),
                [account],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Conversations with at least one message in the view, newest first.
    pub fn threads(&self, view: View) -> Result<Vec<Thread>> {
        let (all, folder) = view.ids();
        // With a single MAX(), SQLite takes the other columns from that newest row.
        Ok(self
            .db
            .prepare_cached(
                "SELECT m.account, m.thread, MAX(m.date), m.subject, m.from_name, m.recipients,
                    m.preview, SUM(m.seen = 0) > 0, SUM(m.attachments) > 0,
                    (SELECT COUNT(*) FROM messages x
                     WHERE x.account = m.account AND x.thread = m.thread
                       AND EXISTS (SELECT 1 FROM shown s JOIN folders f ON f.id = s.folder
                                   WHERE s.message = x.id
                                     AND (f.role NOT IN ('trash', 'junk')
                                          OR f.role = ?1 OR f.id = ?2))),
                    EXISTS (SELECT 1 FROM messages x
                     WHERE x.account = m.account AND x.thread = m.thread AND x.flagged
                       AND EXISTS (SELECT 1 FROM shown s JOIN folders f ON f.id = s.folder
                                   WHERE s.message = x.id
                                     AND (f.role NOT IN ('trash', 'junk')
                                          OR f.role = ?1 OR f.id = ?2)))
                 FROM shown l JOIN messages m ON m.id = l.message
                 WHERE l.folder IN (SELECT id FROM folders
                                    WHERE role = ?1 OR id = ?2)
                 GROUP BY m.account, m.thread ORDER BY 3 DESC, m.thread",
            )?
            .query_map(params![all, folder], thread_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Conversations with a message that has all of these words, or words that start with them,
    /// and passes the filter. Each comes with the folder it was found in. That's where the
    /// conversation mainly is, unless only a deleted or spam message matches.
    pub fn search(&self, text: &str, filter: &Filter) -> Result<Vec<(Thread, i64)>> {
        let words: Vec<String> = words(text).iter().map(|w| format!("\"{w}\"*")).collect();
        if words.is_empty() && !filter.is_enough(text) {
            return Ok(Vec::new());
        }
        let matching = if words.is_empty() {
            "?1 = ''"
        } else {
            "id IN (SELECT rowid FROM search WHERE search MATCH ?1)"
        };
        // With a single MAX(), SQLite takes the other columns from that newest row.
        let query = format!(
            "SELECT account, thread, newest, subject, from_name, recipients, preview, unread, files,
                (SELECT COUNT(*) FROM messages x
                 WHERE x.account = found.account AND x.thread = found.thread
                   AND EXISTS (SELECT 1 FROM shown s JOIN folders f ON f.id = s.folder
                               WHERE s.message = x.id
                                 AND (f.role NOT IN ('trash', 'junk') OR f.id = found.place))),
                EXISTS (SELECT 1 FROM messages x
                 WHERE x.account = found.account AND x.thread = found.thread AND x.flagged
                   AND EXISTS (SELECT 1 FROM shown s JOIN folders f ON f.id = s.folder
                               WHERE s.message = x.id
                                 AND (f.role NOT IN ('trash', 'junk') OR f.id = found.place))),
                place
             FROM (
                SELECT hits.*,
                    (SELECT f.id FROM shown s JOIN folders f ON f.id = s.folder
                     JOIN messages m ON m.id = s.message
                     WHERE m.account = hits.account AND m.thread = hits.thread
                       AND CASE WHEN ?2 THEN f.role = ?3 OR f.id = ?4
                           ELSE (f.role IN ('trash', 'junk')) = (hits.kept = 0) END
                     ORDER BY {MAIN_FIRST} LIMIT 1) AS place
                FROM (
                    SELECT account, thread, MAX(date) AS newest, subject, from_name, recipients,
                        preview, SUM(seen = 0) > 0 AS unread, SUM(attachments) > 0 AS files,
                        SUM(EXISTS (SELECT 1 FROM shown s JOIN folders f ON f.id = s.folder
                                    WHERE s.message = messages.id
                                      AND f.role NOT IN ('trash', 'junk'))) AS kept
                    FROM messages
                    WHERE {matching}
                      AND EXISTS (SELECT 1 FROM shown s JOIN folders f ON f.id = s.folder
                                  WHERE s.message = messages.id
                                    AND CASE WHEN ?2 THEN f.role = ?3 OR f.id = ?4
                                        ELSE ?5 OR f.role NOT IN ('trash', 'junk') END)
                      AND (NOT ?6 OR seen = 0 OR (account = ?8 AND thread = ?9))
                      AND (NOT ?7 OR attachments > 0)
                      AND (NOT ?10 OR flagged OR (account = ?8 AND thread = ?9))
                      -- On Gmail it's in All Mail as well, until the server hears about it.
                      AND NOT EXISTS (SELECT 1 FROM actions
                                      WHERE message = messages.id AND kind IN ('trash', 'spam'))
                    GROUP BY account, thread ORDER BY newest DESC, thread LIMIT 200
                ) hits
             ) found
             ORDER BY newest DESC, thread"
        );
        let (role, folder) = filter.within.map_or(("", 0), View::ids);
        let (account, thread) = filter.keep.clone().unwrap_or_default();
        let values = params![
            words.join(" "),
            filter.within.is_some(),
            role,
            folder,
            filter.hidden,
            filter.unread,
            filter.files,
            account,
            thread,
            filter.starred
        ];
        Ok(self
            .db
            .prepare_cached(&query)?
            .query_map(values, |r| Ok((thread_row(r)?, r.get(11)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Drafts and unsent messages with all of these words, or words that start with them.
    pub fn search_unsent(&self, text: &str, filter: &Filter) -> Result<Vec<Outgoing>> {
        let elsewhere = filter.within.is_some_and(|w| w != View::Unsent);
        if elsewhere || filter.unread || filter.starred {
            return Ok(Vec::new());
        }
        let wanted: Vec<String> = words(text).iter().map(|w| w.to_lowercase()).collect();
        let mut found = self.unsent()?;
        found.retain(|m| {
            let d = &m.draft;
            let all = [&d.to, &d.cc, &d.bcc, &d.subject, &d.body].map(|t| t.to_lowercase());
            let starts = |word: &String| {
                all.iter().any(|t| {
                    t.match_indices(word.as_str())
                        .any(|(n, _)| !t[..n].ends_with(char::is_alphanumeric))
                })
            };
            (!wanted.is_empty() || filter.is_enough(text))
                && wanted.iter().all(starts)
                && (!filter.files || m.has_files)
        });
        Ok(found)
    }

    /// The folder a conversation is mainly in, leaving out trash and spam: the inbox if it's
    /// there.
    pub fn home(&self, account: &str, thread: &str) -> Result<Option<Folder>> {
        let id: Option<i64> = self
            .db
            .query_row(
                &format!(
                    "SELECT f.id FROM shown s JOIN folders f ON f.id = s.folder
                     JOIN messages m ON m.id = s.message
                     WHERE m.account = ?1 AND m.thread = ?2 AND f.role NOT IN ('trash', 'junk')
                     ORDER BY {MAIN_FIRST} LIMIT 1"
                ),
                params![account, thread],
                |r| r.get(0),
            )
            .optional()?;
        let folders = self.folders(account)?;
        Ok(folders.into_iter().find(|f| Some(f.id) == id))
    }

    /// Unread mail in a folder from this UID on, newest first.
    pub fn arrived(&self, folder: i64, since: u32) -> Result<Vec<Arrival>> {
        Ok(self
            .db
            .prepare(
                "SELECT m.account, m.thread, m.from_name, m.subject, raw.data, m.date
                 FROM shown l JOIN messages m ON m.id = l.message
                 LEFT JOIN raw ON raw.message = m.id
                 WHERE l.folder = ?1 AND l.uid >= ?2 AND NOT m.seen ORDER BY m.date DESC",
            )?
            .query_map(params![folder, since], |r| {
                Ok(Arrival {
                    account: r.get(0)?,
                    thread: r.get(1)?,
                    from_name: r.get(2)?,
                    subject: r.get(3)?,
                    opening: crate::message::opening(
                        &r.get::<_, Option<Vec<u8>>>(4)?.unwrap_or_default(),
                    ),
                    date: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Makes some older mail searchable. False once there's none left.
    pub(crate) fn index(&mut self, count: usize) -> Result<bool> {
        let tx = self.db.transaction()?;
        let left: Vec<(i64, Vec<u8>)> = tx
            .prepare(
                "SELECT m.id, raw.data FROM messages m JOIN raw ON raw.message = m.id
                 WHERE NOT m.indexed ORDER BY m.id DESC LIMIT ?1",
            )?
            .query_map([count as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, raw) in &left {
            make_searchable(&tx, *id, raw)?;
        }
        tx.commit()?;
        Ok(!left.is_empty())
    }

    /// Keeps the message a draft forwards, or lets go of it.
    pub fn set_original(&self, id: i64, raw: Option<&[u8]>) -> Result<()> {
        self.db.execute(
            "UPDATE outgoing SET original = ?2, message_id = NULL WHERE id = ?1",
            params![id, raw],
        )?;
        Ok(())
    }

    pub fn original(&self, id: i64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .query_row("SELECT original FROM outgoing WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten())
    }

    /// Everything in a conversation, oldest first. Deleted mail and spam only show up when
    /// looking in those folders.
    pub fn thread(&self, account: &str, thread: &str, view: View) -> Result<Vec<StoredMessage>> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT id, date, subject, from_name, from_address, recipients, preview, seen, flagged
                 FROM messages WHERE account = ?1 AND thread = ?2
                   AND EXISTS (SELECT 1 FROM shown s JOIN folders f ON f.id = s.folder
                               WHERE s.message = messages.id
                                 AND (f.role NOT IN ('trash', 'junk')
                                      OR f.role = ?3 OR f.id = ?4))
                 ORDER BY date, id",
            )?
            .query_map(params![account, thread, view.ids().0, view.ids().1], |r| {
                Ok(StoredMessage {
                    id: r.get(0)?,
                    date: r.get(1)?,
                    subject: r.get(2)?,
                    from_name: r.get(3)?,
                    from_address: r.get(4)?,
                    recipients: r.get(5)?,
                    preview: r.get(6)?,
                    seen: r.get(7)?,
                    starred: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Marks a whole conversation read, or its newest message in the view unread. False if
    /// there was nothing to change.
    pub fn set_seen(&self, account: &str, thread: &str, view: View, seen: bool) -> Result<bool> {
        let messages = if seen {
            self.messages_where(account, thread, "seen = 0")?
        } else {
            self.newest_in(account, thread, view)?
        };
        self.mark(&messages, "seen", seen, ["seen", "unseen"])
    }

    /// Stars a conversation's newest message in the view, or takes the star off all of it. False if
    /// there was nothing to change.
    pub fn set_starred(
        &self,
        account: &str,
        thread: &str,
        view: View,
        starred: bool,
    ) -> Result<bool> {
        let messages = if starred {
            self.newest_in(account, thread, view)?
        } else {
            self.messages_where(account, thread, "flagged")?
        };
        self.mark(&messages, "flagged", starred, ["star", "unstar"])
    }

    fn messages_where(&self, account: &str, thread: &str, condition: &str) -> Result<Vec<i64>> {
        Ok(self
            .db
            .prepare_cached(&format!(
                "SELECT id FROM messages WHERE account = ?1 AND thread = ?2 AND {condition}"
            ))?
            .query_map([account, thread], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn newest_in(&self, account: &str, thread: &str, view: View) -> Result<Vec<i64>> {
        let (all, folder) = view.ids();
        Ok(self
            .db
            .prepare_cached(
                "SELECT m.id FROM shown l JOIN messages m ON m.id = l.message
                 JOIN folders f ON f.id = l.folder
                 WHERE m.account = ?1 AND m.thread = ?2 AND (f.role = ?3 OR f.id = ?4)
                 ORDER BY m.date DESC, m.id DESC LIMIT 1",
            )?
            .query_map(params![account, thread, all, folder], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Changes a mark here, and queues it for the server under one of `kinds`, for on and off.
    fn mark(&self, messages: &[i64], column: &str, on: bool, kinds: [&str; 2]) -> Result<bool> {
        let tx = self.db.unchecked_transaction()?;
        for message in messages {
            tx.execute(
                &format!("UPDATE messages SET {column} = ?2 WHERE id = ?1"),
                params![message, on],
            )?;
            // Only the latest choice matters.
            tx.execute(
                "DELETE FROM actions WHERE message = ?1 AND kind IN (?2, ?3)",
                params![message, kinds[0], kinds[1]],
            )?;
            tx.execute(
                "INSERT INTO actions (folder, uid, message, kind)
                 SELECT folder, uid, message, ?2 FROM shown WHERE message = ?1",
                params![message, kinds[usize::from(!on)]],
            )?;
        }
        tx.commit()?;
        Ok(!messages.is_empty())
    }

    /// Moves the conversation's messages out of the view, leaving any in other folders (such as
    /// your replies in Sent). Nothing reaches the server until [`Store::release`].
    pub fn move_thread(
        &self,
        account: &str,
        thread: &str,
        view: View,
        target: Target,
    ) -> Result<bool> {
        let (all, folder) = view.ids();
        let (kind, to) = match target {
            Target::Archive => ("archive", None),
            Target::Trash | Target::Sent => ("trash", None),
            Target::Spam => ("spam", None),
            Target::Inbox => ("inbox", None),
            Target::Folder(id) => ("move", Some(id)),
        };
        let moved = self.db.execute(
            "INSERT INTO actions (folder, uid, message, kind, target, held)
             SELECT l.folder, l.uid, l.message, ?5, ?6, 1
             FROM shown l JOIN messages m ON m.id = l.message JOIN folders f ON f.id = l.folder
             WHERE m.account = ?1 AND m.thread = ?2 AND (f.role = ?3 OR f.id = ?4)
               AND f.id IS NOT ?6",
            params![account, thread, all, folder, kind, to],
        )?;
        Ok(moved > 0)
    }

    /// Moves everything stored of a folder to the trash, like [`Store::move_thread`]. Returns how
    /// many conversations that is.
    pub fn empty(&self, view: View) -> Result<usize> {
        let count = self.threads(view)?.len();
        let (all, folder) = view.ids();
        self.db.execute(
            "INSERT INTO actions (folder, uid, message, kind, held)
             SELECT l.folder, l.uid, l.message, 'trash', 1
             FROM shown l JOIN folders f ON f.id = l.folder WHERE f.role = ?1 OR f.id = ?2",
            params![all, folder],
        )?;
        Ok(count)
    }

    /// Takes back moves that haven't been released.
    pub fn undo(&self) -> Result<()> {
        self.db.execute("DELETE FROM actions WHERE held", [])?;
        Ok(())
    }

    /// Lets held moves and messages go to the server.
    pub fn release(&self) -> Result<()> {
        for table in ["actions", "outgoing"] {
            self.db
                .execute(&format!("UPDATE {table} SET held = 0 WHERE held"), [])?;
        }
        Ok(())
    }

    /// Tidies up after last time, before anything is sent.
    pub fn recover(&self) -> Result<()> {
        // Nobody can press Undo any more.
        self.release()?;
        self.db.execute(
            "UPDATE outgoing SET state = 'unsure', problem = 'This may already have been sent: Chainmail stopped part-way.'
             WHERE state = 'sending'",
            [],
        )?;
        Ok(())
    }

    /// How many changes and messages the servers haven't been told about.
    pub fn waiting(&self) -> Result<u32> {
        Ok(self.db.query_row(
            "SELECT (SELECT COUNT(*) FROM actions)
                  + (SELECT COUNT(*) FROM outgoing WHERE state IN ('queued', 'sending', 'sent'))",
            [],
            |r| r.get(0),
        )?)
    }

    /// Whether a message is on its way right now, when stopping would leave its fate unknown.
    pub fn is_sending(&self) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM outgoing WHERE state = 'sending')",
            [],
            |r| r.get(0),
        )?)
    }

    /// Saves a message being written, as a new draft if `id` is `None`. False in the pair if
    /// it's no longer a draft, because it's being sent.
    pub fn save_draft(&self, id: Option<i64>, account: &str, draft: &Draft) -> Result<(i64, bool)> {
        let text = serde_json::to_string(draft).expect("plain data");
        let now = chrono::Utc::now().timestamp();
        let Some(id) = id else {
            self.db.execute(
                "INSERT INTO outgoing (account, state, draft, updated) VALUES (?1, 'draft', ?2, ?3)",
                params![account, text, now],
            )?;
            return Ok((self.db.last_insert_rowid(), true));
        };
        // A changed message is a new one: with its old ID, a server that already has the first
        // version could throw this one away.
        let saved = self.db.execute(
            "UPDATE outgoing SET updated = CASE WHEN draft = ?3 AND account = ?2 THEN updated ELSE ?4 END,
                message_id = CASE WHEN draft = ?3 AND account = ?2 THEN message_id END,
                account = ?2, draft = ?3
             WHERE id = ?1 AND state = 'draft'",
            params![id, account, text, now],
        )?;
        Ok((id, saved > 0))
    }

    pub fn outgoing(&self, id: i64) -> Result<Option<Outgoing>> {
        Ok(self.outgoing_where("id = ?1", id)?.pop())
    }

    /// Drafts, and messages that haven't gone, newest first.
    pub fn unsent(&self) -> Result<Vec<Outgoing>> {
        self.outgoing_where("state != 'sent' AND ?1 = 0", 0)
    }

    fn outgoing_where(&self, condition: &str, value: i64) -> Result<Vec<Outgoing>> {
        Ok(self
            .db
            .prepare_cached(&format!(
                "SELECT id, account, state, draft, updated, problem, message_id,
                    EXISTS (SELECT 1 FROM files WHERE outgoing = outgoing.id)
                 FROM outgoing WHERE {condition} ORDER BY updated DESC, id DESC"
            ))?
            .query_map([value], |r| {
                Ok(Outgoing {
                    id: r.get(0)?,
                    account: r.get(1)?,
                    state: match r.get::<_, String>(2)?.as_str() {
                        "queued" => OutgoingState::Queued,
                        "sending" => OutgoingState::Sending,
                        "sent" => OutgoingState::Sent,
                        "failed" => OutgoingState::Failed,
                        "unsure" => OutgoingState::Unsure,
                        _ => OutgoingState::Draft,
                    },
                    draft: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                    updated: r.get(4)?,
                    problem: r.get(5)?,
                    message_id: r.get(6)?,
                    has_files: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Takes a message back for editing. False if it's too late.
    pub fn reopen(&self, id: i64) -> Result<bool> {
        let done = self.db.execute(
            "UPDATE outgoing SET state = 'draft', held = 0, raw = NULL
             WHERE id = ?1 AND state IN ('draft', 'queued', 'failed', 'unsure')",
            [id],
        )?;
        Ok(done > 0)
    }

    /// Finishes a draft. It waits for [`Store::release`], in case you press Undo.
    pub fn queue(&self, id: i64, built: &Built) -> Result<bool> {
        let done = self.db.execute(
            "UPDATE outgoing SET state = 'queued', held = 1, problem = NULL, raw = ?2,
                recipients = ?3, message_id = ?4
             WHERE id = ?1 AND state = 'draft'",
            params![
                id,
                built.raw,
                serde_json::to_string(&built.recipients).expect("plain data"),
                built.message_id
            ],
        )?;
        Ok(done > 0)
    }

    /// Deletes a draft or unsent message. False if it's being sent or has gone.
    pub fn discard(&self, id: i64) -> Result<bool> {
        let done = self.db.execute(
            "DELETE FROM outgoing WHERE id = ?1 AND state IN ('draft', 'queued', 'failed', 'unsure')",
            [id],
        )?;
        Ok(done > 0)
    }

    pub fn attach(&self, id: i64, file: &File) -> Result<i64> {
        self.db.execute(
            "INSERT INTO files (outgoing, name, kind, data) VALUES (?1, ?2, ?3, ?4)",
            params![id, file.name, file.kind, file.data],
        )?;
        let file = self.db.last_insert_rowid();
        // As with changed text, it's now a different message.
        self.db
            .execute("UPDATE outgoing SET message_id = NULL WHERE id = ?1", [id])?;
        Ok(file)
    }

    pub fn detach(&self, id: i64, file: i64) -> Result<()> {
        self.db.execute(
            "DELETE FROM files WHERE id = ?1 AND outgoing = ?2",
            [file, id],
        )?;
        self.db
            .execute("UPDATE outgoing SET message_id = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    /// An outgoing message's attachments, as `(id, name, size)`.
    pub fn attached(&self, id: i64) -> Result<Vec<(i64, String, u64)>> {
        Ok(self
            .db
            .prepare("SELECT id, name, LENGTH(data) FROM files WHERE outgoing = ?1 ORDER BY id")?
            .query_map([id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn files(&self, id: i64) -> Result<Vec<File>> {
        Ok(self
            .db
            .prepare("SELECT name, kind, data FROM files WHERE outgoing = ?1 ORDER BY id")?
            .query_map([id], |r| {
                Ok(File {
                    name: r.get(0)?,
                    kind: r.get(1)?,
                    data: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn next_to_send(&self, account: &str) -> Result<Option<Sending>> {
        Ok(self
            .db
            .query_row(
                "SELECT id, draft, recipients, raw FROM outgoing
                 WHERE account = ?1 AND state = 'queued' AND NOT held ORDER BY id LIMIT 1",
                [account],
                |r| {
                    let draft: Draft =
                        serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default();
                    Ok(Sending {
                        id: r.get(0)?,
                        from: draft.from.trim().to_owned(),
                        recipients: serde_json::from_str(&r.get::<_, String>(2)?)
                            .unwrap_or_default(),
                        raw: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Claims a message just before handing it over. False if it was taken back meanwhile.
    pub(crate) fn start_sending(&self, id: i64) -> Result<bool> {
        // This must survive even a power cut, or the message could be sent twice.
        self.db.pragma_update(None, "synchronous", "FULL")?;
        let done = self.db.execute(
            "UPDATE outgoing SET state = 'sending' WHERE id = ?1 AND state = 'queued' AND NOT held",
            [id],
        );
        self.db.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(done? > 0)
    }

    pub(crate) fn sent(&self, id: i64, keep_copy: bool) -> Result<()> {
        self.db.execute(
            if keep_copy {
                "UPDATE outgoing SET state = 'sent' WHERE id = ?1"
            } else {
                "DELETE FROM outgoing WHERE id = ?1"
            },
            [id],
        )?;
        Ok(())
    }

    pub(crate) fn not_sent(&self, id: i64, state: &str, why: &str) -> Result<()> {
        self.db.execute(
            "UPDATE outgoing SET state = ?2, problem = ?3
             WHERE id = ?1 AND state IN ('queued', 'sending')",
            params![id, state, why],
        )?;
        Ok(())
    }

    /// Sent messages that still need copying to Sent.
    pub(crate) fn unfiled(&self, account: &str) -> Result<Vec<Unfiled>> {
        Ok(self
            .db
            .prepare(
                "SELECT id, message_id, raw FROM outgoing WHERE account = ?1 AND state = 'sent'",
            )?
            .query_map([account], |r| {
                Ok(Unfiled {
                    id: r.get(0)?,
                    message_id: r.get(1)?,
                    raw: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn filed(&self, id: i64) -> Result<()> {
        self.db
            .execute("DELETE FROM outgoing WHERE id = ?1", [id])?;
        Ok(())
    }

    /// True the first time.
    pub(crate) fn mention_unfiled(&self, id: i64, why: &str) -> Result<bool> {
        Ok(self.db.execute(
            "UPDATE outgoing SET problem = ?2 WHERE id = ?1 AND problem IS NULL",
            params![id, why],
        )? > 0)
    }

    /// People whose name or address contains `text`, as `(name, address)`: those you write to
    /// most come first.
    pub fn people(&self, text: &str) -> Result<Vec<(String, String)>> {
        let escaped = text
            .to_lowercase()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        Ok(self
            .db
            .prepare_cached(
                "SELECT name, address, MAX(last) FROM people
                 WHERE (address LIKE ?1 ESCAPE '\\' OR name LIKE ?1 ESCAPE '\\'
                        OR address LIKE ?2 ESCAPE '\\' OR name LIKE ?2 ESCAPE '\\')
                   AND (sent > 0 OR (address NOT LIKE '%noreply%' AND address NOT LIKE '%no-reply%'
                        AND address NOT LIKE '%donotreply%' AND address NOT LIKE '%do-not-reply%'))
                 GROUP BY address
                 -- A match at the start is likelier what you meant than one in the middle.
                 ORDER BY MAX(sent > 0) DESC,
                    (address LIKE ?1 ESCAPE '\\' OR name LIKE ?1 ESCAPE '\\') DESC,
                    SUM(sent) DESC, SUM(seen) DESC, 3 DESC LIMIT 6",
            )?
            .query_map([format!("{escaped}%"), format!("%{escaped}%")], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Addresses you've sent from at this account's domain, most used first.
    pub fn sent_from(&self, account: &str) -> Result<Vec<String>> {
        let domain = account.rsplit_once('@').map_or("", |(_, d)| d);
        Ok(self
            .db
            .prepare(
                "SELECT LOWER(m.from_address) FROM messages m JOIN locations l ON l.message = m.id
                 JOIN folders f ON f.id = l.folder
                 WHERE m.account = ?1 AND f.role = 'sent' AND LOWER(m.from_address) LIKE ?2
                 GROUP BY 1 ORDER BY COUNT(*) DESC LIMIT 20",
            )?
            .query_map([account, &format!("%@{domain}")], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn is_spam(&self, message: i64) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM shown s JOIN folders f ON f.id = s.folder
                            WHERE s.message = ?1 AND f.role = 'junk')",
            [message],
            |r| r.get(0),
        )?)
    }

    /// Keeps a renamed folder's mail, and that of the folders inside it. If a sync has already
    /// noticed the new name, there's nothing left to do.
    pub fn rename_folder(
        &mut self,
        account: &str,
        old: &str,
        new: &str,
        separator: &str,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        let folders: Vec<(i64, String)> = tx
            .prepare("SELECT id, name FROM folders WHERE account = ?1")?
            .query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, name) in folders {
            let Some(rest) = name
                .strip_prefix(old)
                .filter(|r| r.is_empty() || (!separator.is_empty() && r.starts_with(separator)))
            else {
                continue;
            };
            tx.execute(
                "UPDATE OR IGNORE folders SET name = ?2 WHERE id = ?1",
                params![id, format!("{new}{rest}")],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The next changes to send. Read marks go first, because moving gives a message a new number.
    pub fn next_batch(&self, account: &str) -> Result<Option<Batch>> {
        let first = self
            .db
            .query_row(
                "SELECT a.folder, a.kind, a.target, f.name, f.uid_validity
                 FROM actions a JOIN folders f ON f.id = a.folder
                 WHERE f.account = ?1 AND NOT a.held
                 ORDER BY a.kind NOT IN ('seen', 'unseen', 'star', 'unstar'), a.id LIMIT 1",
                [account],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<u32>>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((folder, kind, target, name, uid_validity)) = first else {
            return Ok(None);
        };
        let change = match (kind.as_str(), target) {
            ("seen", _) => Change::Seen(true),
            ("unseen", _) => Change::Seen(false),
            ("star", _) => Change::Starred(true),
            ("unstar", _) => Change::Starred(false),
            ("archive", _) => Change::Move(Target::Archive),
            ("spam", _) => Change::Move(Target::Spam),
            ("inbox", _) => Change::Move(Target::Inbox),
            (_, Some(id)) => Change::Move(Target::Folder(id)),
            _ => Change::Move(Target::Trash),
        };
        let items = self
            .db
            .prepare(
                "SELECT id, uid FROM actions WHERE folder = ?1 AND kind = ?2 AND target IS ?3
                 AND NOT held ORDER BY id LIMIT 500",
            )?
            .query_map(params![folder, kind, target], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(Batch {
            change,
            folder,
            name,
            uid_validity,
            items,
        }))
    }

    /// Forgets changes the server has made.
    pub fn finish(&self, batch: &Batch) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        for (action, _) in &batch.items {
            tx.execute("DELETE FROM actions WHERE id = ?1", [action])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets changes the server won't make. The next sync checks the folder in full, so what's
    /// shown goes back to matching the server.
    pub fn refused(&self, batch: &Batch) -> Result<()> {
        self.finish(batch)?;
        self.db.execute(
            "UPDATE folders SET modseq = NULL, exist = NULL WHERE id = ?1",
            [batch.folder],
        )?;
        Ok(())
    }

    /// Records a finished move. `places` says where each message went, if the server told us:
    /// the target's UIDVALIDITY, then `(old uid, new uid)`.
    pub fn moved(
        &self,
        batch: &Batch,
        target: i64,
        places: Option<(u32, Vec<(u32, u32)>)>,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if let Some((uid_validity, uids)) = places {
            tx.execute(
                "UPDATE folders SET uid_validity = ?2 WHERE id = ?1 AND uid_validity IS NULL",
                params![target, uid_validity],
            )?;
            for (old, new) in uids {
                tx.execute(
                    "INSERT OR REPLACE INTO locations (folder, uid, message)
                     SELECT f.id, ?4, l.message FROM locations l, folders f
                     WHERE l.folder = ?1 AND l.uid = ?2 AND f.id = ?3 AND f.uid_validity = ?5",
                    params![batch.folder, old, target, new, uid_validity],
                )?;
            }
        }
        for (_, uid) in &batch.items {
            for table in ["locations", "actions"] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE folder = ?1 AND uid = ?2"),
                    params![batch.folder, uid],
                )?;
            }
        }
        // Have the next sync look, in case the server kept a copy here, as Gmail can.
        tx.execute(
            "UPDATE folders SET exist = NULL WHERE id = ?1",
            [batch.folder],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn raw(&self, message: i64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .query_row("SELECT data FROM raw WHERE message = ?1", [message], |r| {
                r.get(0)
            })
            .optional()?)
    }
}

/// Puts folders in display order and works out their nesting. A folder whose parent isn't in the
/// list keeps the missing part in its title.
fn arrange(folders: Vec<Folder>) -> Vec<Folder> {
    let paths: Vec<Vec<String>> = folders
        .iter()
        .map(|f| f.title.split(LEVEL).map(str::to_owned).collect())
        .collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); folders.len()];
    let mut top = Vec::new();
    let mut titles = Vec::new();
    for (n, path) in paths.iter().enumerate() {
        // The usual folders always go at the top, wherever the server keeps them.
        let special = folders[n].role != Role::Other;
        let parent = (1..path.len())
            .rev()
            .filter(|_| !special)
            .find_map(|len| Some((paths.iter().position(|p| *p == path[..len])?, len)));
        match parent {
            Some((parent, _)) => children[parent].push(n),
            None => top.push(n),
        }
        let skip = if special {
            path.len() - 1
        } else {
            parent.map_or(0, |(_, len)| len)
        };
        titles.push(path[skip..].join("/"));
    }
    let sort = |list: &mut Vec<usize>| {
        list.sort_by_cached_key(|n| (folders[*n].role, titles[*n].to_lowercase()));
        list.reverse(); // the next one to show is popped off the end
    };
    children.iter_mut().for_each(sort);
    sort(&mut top);
    let mut waiting: Vec<(usize, u32)> = top.into_iter().map(|n| (n, 0)).collect();
    let mut order = Vec::new();
    while let Some((n, depth)) = waiting.pop() {
        order.push((n, depth));
        waiting.extend(children[n].iter().map(|c| (*c, depth + 1)));
    }
    order
        .into_iter()
        .map(|(n, depth)| Folder {
            title: titles[n].clone(),
            depth,
            ..folders[n].clone()
        })
        .collect()
}

/// Notes who a new message is from and, if you sent it, who it's to.
fn remember_people(
    tx: &Transaction<'_>,
    account: &str,
    folder: i64,
    new: &Incoming<'_>,
) -> Result<()> {
    let role: String = tx.query_row("SELECT role FROM folders WHERE id = ?1", [folder], |r| {
        r.get(0)
    })?;
    match Role::from_id(&role) {
        Role::Junk | Role::Trash | Role::Drafts => Ok(()),
        Role::Sent => remember_recipients(tx, account, new.date, new.raw),
        _ => remember(
            tx,
            account,
            (&new.meta.from_name, &new.meta.from_address),
            (0, 1),
            new.date,
        ),
    }
}

fn remember_recipients(tx: &Transaction<'_>, account: &str, date: i64, raw: &[u8]) -> Result<()> {
    for (name, address) in recipients_of(raw) {
        remember(tx, account, (&name, &address), (1, 0), date)?;
    }
    Ok(())
}

fn remember(
    tx: &Transaction<'_>,
    account: &str,
    (name, address): (&str, &str),
    (sent, seen): (u32, u32),
    date: i64,
) -> Result<()> {
    if !address.contains('@') {
        return Ok(());
    }
    let name = if name.eq_ignore_ascii_case(address) {
        ""
    } else {
        name
    };
    tx.prepare_cached(
        "INSERT INTO people (account, address, name, sent, seen, last)
         VALUES (?1, LOWER(?2), ?3, ?4, ?5, ?6)
         ON CONFLICT DO UPDATE SET sent = sent + ?4, seen = seen + ?5, last = MAX(last, ?6),
            name = CASE WHEN ?3 != '' AND (name = '' OR ?6 >= last) THEN ?3 ELSE name END",
    )?
    .execute(params![account, address, name, sent, seen, date])?;
    Ok(())
}

/// Fills in people from mail stored by earlier versions.
fn gather_people(tx: &Transaction<'_>) -> Result<()> {
    let mut known = tx.prepare(
        "SELECT m.account, m.from_name, m.from_address, m.date FROM messages m
         WHERE NOT EXISTS (SELECT 1 FROM locations l JOIN folders f ON f.id = l.folder
                           WHERE l.message = m.id AND f.role IN ('junk', 'trash', 'drafts', 'sent'))",
    )?;
    let mut rows = known.query([])?;
    while let Some(r) = rows.next()? {
        let (account, name, address): (String, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
        remember(tx, &account, (&name, &address), (0, 1), r.get(3)?)?;
    }
    let mut sent = tx.prepare(
        "SELECT m.account, m.date, raw.data FROM messages m JOIN raw ON raw.message = m.id
         WHERE EXISTS (SELECT 1 FROM locations l JOIN folders f ON f.id = l.folder
                       WHERE l.message = m.id AND f.role = 'sent')",
    )?;
    let mut rows = sent.query([])?;
    while let Some(r) = rows.next()? {
        let (account, raw): (String, Vec<u8>) = (r.get(0)?, r.get(2)?);
        // The addresses are at the top, so there's no need to read through attachments.
        let end = raw.windows(4).position(|w| w == b"\r\n\r\n");
        let head = &raw[..end.map_or(raw.len(), |e| e + 4)];
        remember_recipients(tx, &account, r.get(1)?, head)?;
    }
    Ok(())
}

fn make_searchable(tx: &Transaction<'_>, id: i64, raw: &[u8]) -> Result<()> {
    let (subject, people, body) = searchable(raw);
    tx.prepare_cached("INSERT INTO search (rowid, subject, people, body) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![id, subject, people, body])?;
    tx.prepare_cached("UPDATE messages SET indexed = 1 WHERE id = ?1")?
        .execute([id])?;
    Ok(())
}

/// What to look for, one word at a time. Quotes and lone punctuation are left out.
pub(crate) fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| w.replace(|c: char| c == '"' || c == '\\' || c.is_control(), ""))
        .filter(|w| w.contains(char::is_alphanumeric))
        .collect()
}

fn drop_orphans(tx: &Transaction<'_>, account: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM messages WHERE account = ?1
         AND NOT EXISTS (SELECT 1 FROM locations WHERE message = messages.id)",
        [account],
    )?;
    Ok(())
}

/// Finds the thread for a message from its references, merging threads it turns out to connect.
fn join_thread(tx: &Transaction<'_>, account: &str, new: &Incoming<'_>) -> Result<String> {
    let ids: Vec<&String> = new
        .meta
        .references
        .iter()
        .chain(&new.meta.message_id)
        .collect();
    let mut threads = BTreeSet::new();
    for id in &ids {
        let found: Option<String> = tx
            .prepare_cached("SELECT thread FROM mentions WHERE account = ?1 AND message_id = ?2")?
            .query_row(params![account, id], |r| r.get(0))
            .optional()?;
        threads.extend(found);
    }
    let mut threads = threads.into_iter();
    let thread = threads.next().unwrap_or_else(|| new.key.to_owned());
    for other in threads {
        for table in ["messages", "mentions"] {
            tx.execute(
                &format!("UPDATE {table} SET thread = ?3 WHERE account = ?1 AND thread = ?2"),
                params![account, other, thread],
            )?;
        }
    }
    for id in ids {
        tx.prepare_cached(
            "INSERT OR REPLACE INTO mentions (account, message_id, thread) VALUES (?1, ?2, ?3)",
        )?
        .execute(params![account, id, thread])?;
    }
    Ok(thread)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANN: &str = "ann@example.com";

    fn store() -> (Store, i64, i64) {
        let mut s = Store::in_memory().unwrap();
        let folder = |n: &str, r| (n.to_owned(), n.to_owned(), r);
        s.set_folders(
            ANN,
            &[folder("Work", Role::Other), folder("INBOX", Role::Inbox)],
        )
        .unwrap();
        let f = s.folders(ANN).unwrap();
        assert_eq!(f[0].role, Role::Inbox, "the inbox comes first");
        (s, f[0].id, f[1].id)
    }

    fn add(s: &mut Store, folder: i64, uid: u32, id: &str, refs: &[&str]) {
        let meta = Meta {
            message_id: Some(id.into()),
            references: refs.iter().map(|r| r.to_string()).collect(),
            subject: format!("subject {id}"),
            ..Meta::default()
        };
        s.add(
            ANN,
            folder,
            &Incoming {
                uid,
                key: id,
                thread: None,
                date: uid.into(),
                seen: uid.is_multiple_of(2),
                flagged: false,
                meta: &meta,
                raw: b"raw",
            },
        )
        .unwrap();
    }

    #[test]
    fn changes_show_at_once_and_wait_for_the_server() {
        let (mut s, inbox, work) = store();
        let all = View::All(Role::Inbox);
        add(&mut s, inbox, 1, "a", &[]);
        add(&mut s, inbox, 2, "b", &["a"]);
        let thread = s.threads(all).unwrap()[0].thread.clone();
        assert!(s.set_seen(ANN, &thread, all, true).unwrap());
        assert!(!s.set_seen(ANN, &thread, all, true).unwrap(), "no change");
        assert!(!s.threads(all).unwrap()[0].unread);
        // A sync that started earlier still thinks the first is unread.
        s.set_flags(inbox, &[(1, false, false), (2, true, false)])
            .unwrap();
        assert!(!s.threads(all).unwrap()[0].unread);

        // Undo puts everything back, and nothing was ever offered to the server.
        assert!(s.move_thread(ANN, &thread, all, Target::Archive).unwrap());
        assert!(s.threads(all).unwrap().is_empty());
        let batch = s.next_batch(ANN).unwrap().unwrap();
        assert_eq!(batch.change, Change::Seen(true));
        assert_eq!(batch.items.len(), 1);
        s.finish(&batch).unwrap();
        assert_eq!(s.next_batch(ANN).unwrap(), None);
        s.undo().unwrap();
        assert_eq!(s.threads(all).unwrap()[0].count, 2);

        // For real this time.
        s.move_thread(ANN, &thread, all, Target::Folder(work))
            .unwrap();
        s.release().unwrap();
        let batch = s.next_batch(ANN).unwrap().unwrap();
        assert_eq!(batch.change, Change::Move(Target::Folder(work)));
        s.moved(&batch, work, Some((7, vec![(1, 11), (2, 12)])))
            .unwrap();
        assert_eq!(s.waiting().unwrap(), 0);
        assert!(s.threads(all).unwrap().is_empty());
        assert_eq!(s.threads(View::Folder(work)).unwrap()[0].count, 2);
        assert_eq!(s.state(work).unwrap().uid_validity, Some(7));
    }

    #[test]
    fn drafts_are_kept_until_they_have_gone() {
        let s = Store::in_memory().unwrap();
        let mut draft = Draft {
            from: ANN.into(),
            to: "bob@example.com".into(),
            ..Draft::default()
        };
        let (id, _) = s.save_draft(None, ANN, &draft).unwrap();
        let file = File {
            name: "a.txt".into(),
            kind: "text/plain".into(),
            data: b"hello".to_vec(),
        };
        s.attach(id, &file).unwrap();
        assert_eq!(s.attached(id).unwrap()[0].2, 5);
        let build = |draft: &Draft, message_id| {
            crate::compose::build(draft, "Ann", s.files(id).unwrap(), None, message_id).unwrap()
        };
        let built = build(&draft, None);
        assert!(s.queue(id, &built).unwrap());
        assert!(s.next_to_send(ANN).unwrap().is_none(), "can be undone");
        assert!(s.reopen(id).unwrap());
        assert!(s.queue(id, &built).unwrap());
        s.release().unwrap();
        assert_eq!(s.next_to_send(ANN).unwrap().unwrap().raw, built.raw);
        assert!(s.start_sending(id).unwrap());
        assert!(
            !s.reopen(id).unwrap() && !s.discard(id).unwrap(),
            "too late"
        );
        assert!(!s.save_draft(Some(id), ANN, &draft).unwrap().1);

        // Chainmail dies here. The next start must not send it again by itself.
        s.recover().unwrap();
        assert!(s.next_to_send(ANN).unwrap().is_none());
        assert_eq!(s.unsent().unwrap()[0].state, OutgoingState::Unsure);
        // Sent again as it was, it keeps its ID, so a repeat can be recognised.
        assert!(s.reopen(id).unwrap());
        s.save_draft(Some(id), ANN, &draft).unwrap();
        let kept = s.outgoing(id).unwrap().unwrap().message_id;
        assert_eq!(kept.as_ref(), Some(&built.message_id));
        draft.body = "Changed".into();
        s.save_draft(Some(id), ANN, &draft).unwrap();
        assert_eq!(s.outgoing(id).unwrap().unwrap().message_id, None);
        assert!(s.discard(id).unwrap());
        assert!(s.unsent().unwrap().is_empty());
        assert!(s.files(id).unwrap().is_empty());
    }

    #[test]
    fn searching_finds_words_wherever_they_are() {
        let mut s = Store::in_memory().unwrap();
        let folder = |n: &str, r| (n.to_owned(), n.to_owned(), r);
        s.set_folders(
            ANN,
            &[
                folder("INBOX", Role::Inbox),
                folder("All", Role::Archive),
                folder("Trash", Role::Trash),
            ],
        )
        .unwrap();
        let f: Vec<i64> = s.folders(ANN).unwrap().iter().map(|f| f.id).collect();
        let mail = |s: &mut Store, folder: i64, n: u32, raw: &str| {
            let new = Incoming {
                uid: n,
                key: &n.to_string(),
                thread: Some(format!("t{n}")),
                date: n.into(),
                seen: n == 1,
                flagged: false,
                meta: &crate::message::meta(raw.as_bytes()),
                raw: raw.as_bytes(),
            };
            s.add(ANN, folder, &new).unwrap();
        };
        let café = "From: Zoë <zoe@shop.example>\r\nSubject: Café receipt\r\n\r\nTotal: \"12.50\"";
        mail(&mut s, f[0], 1, café);
        s.link(ANN, f[1], 1, "1").unwrap();
        mail(
            &mut s,
            f[1],
            2,
            "From: bob@example.com\r\nSubject: Hi\r\n\r\nThe receipts",
        );
        mail(&mut s, f[2], 3, "Subject: receipt\r\n\r\nthrown away");
        let all = Filter {
            hidden: true,
            ..Filter::default()
        };
        let find = |s: &Store, text: &str| -> Vec<String> {
            let found = s.search(text, &all).unwrap();
            found.into_iter().map(|(t, _)| t.thread).collect()
        };
        assert_eq!(find(&s, "receipt"), ["t3", "t2", "t1"]);
        assert_eq!(find(&s, "cafe rec"), ["t1"]);
        assert_eq!(find(&s, "zoe@shop.example"), ["t1"]);
        assert_eq!(find(&s, "12.50"), ["t1"]);
        assert_eq!(find(&s, "bob"), ["t2"]);
        for odd in [
            "",
            " \" ",
            "&",
            "(receipt",
            "a\" OR \"b",
            "NEAR(",
            "receipt nothere",
        ] {
            let expect = if odd == "(receipt" { 3 } else { 0 };
            assert_eq!(find(&s, odd).len(), expect, "{odd}");
        }
        let home = |s: &Store, t| s.home(ANN, t).unwrap().map(|f| f.role);
        assert_eq!(home(&s, "t1"), Some(Role::Inbox));
        assert_eq!(home(&s, "t2"), Some(Role::Archive));
        assert_eq!(home(&s, "t3"), None);
        // Each result says where it is: the inbox before the archive, and trash only if it must.
        let place = |s: &Store, text: &str| {
            let (thread, id) = s.search(text, &all).unwrap().remove(0);
            (f.iter().position(|f| *f == id).unwrap(), thread.count)
        };
        assert_eq!(place(&s, "cafe"), (0, 1));
        assert_eq!(place(&s, "bob"), (1, 1));
        assert_eq!(place(&s, "thrown"), (2, 1));
        // Narrowed down. Trash only counts when asked for, or when looking in it.
        let found = |text: &str, change: fn(&mut Filter, &[i64])| -> Vec<String> {
            let mut filter = Filter::default();
            change(&mut filter, &f);
            let found = s.search(text, &filter).unwrap();
            found.into_iter().map(|(t, _)| t.thread).collect()
        };
        assert_eq!(found("receipt", |_, _| ()), ["t2", "t1"]);
        assert_eq!(
            found("receipt", |x, f| x.within = Some(View::Folder(f[2]))),
            ["t3"]
        );
        assert_eq!(
            found("receipt", |x, _| x.within = Some(View::All(Role::Inbox))),
            ["t1"]
        );
        assert_eq!(found("receipt", |x, _| x.unread = true), ["t2"]);
        assert_eq!(found("", |x, _| x.unread = true), ["t2"]);
        assert!(found("receipt", |x, _| x.files = true).is_empty());
        let reading = |x: &mut Filter, _: &[i64]| {
            x.unread = true;
            x.keep = Some((ANN.into(), "t1".into()));
        };
        assert_eq!(found("receipt", reading), ["t2", "t1"]);
        let mut draft = Draft::default();
        (draft.to, draft.body) = ("zoe@shop.example".into(), "About the CAFÉ".into());
        s.save_draft(None, ANN, &draft).unwrap();
        for (text, count) in [("shop café", 1), ("afé", 0), ("shop bob", 0), ("", 0)] {
            assert_eq!(s.search_unsent(text, &all).unwrap().len(), count, "{text}");
        }
        let new = s.arrived(f[1], 2).unwrap();
        assert_eq!((new.len(), new[0].subject.as_str()), (1, "Hi"));

        // Deleted, it's gone from the results at once, and from the index with the message.
        s.move_thread(ANN, "t1", View::Folder(f[0]), Target::Trash)
            .unwrap();
        assert!(find(&s, "cafe").is_empty());
        s.remove_account(ANN).unwrap();
        let left: i64 =
            s.db.query_row("SELECT COUNT(*) FROM search", [], |r| r.get(0))
                .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn suggests_the_people_you_write_to() {
        let mut s = Store::in_memory().unwrap();
        let folder = |n: &str, r| (n.to_owned(), n.to_owned(), r);
        s.set_folders(
            ANN,
            &[folder("INBOX", Role::Inbox), folder("Sent", Role::Sent)],
        )
        .unwrap();
        let f = s.folders(ANN).unwrap();
        let mut n = 0;
        let mut add = |s: &mut Store, folder: i64, raw: &str| {
            n += 1;
            let new = Incoming {
                uid: n,
                key: &n.to_string(),
                thread: None,
                date: n.into(),
                seen: true,
                flagged: false,
                meta: &crate::message::meta(raw.as_bytes()),
                raw: raw.as_bytes(),
            };
            s.add(ANN, folder, &new).unwrap();
        };
        for _ in 0..3 {
            add(&mut s, f[0].id, "From: Bobby <bobby@example.com>\r\n\r\nx");
        }
        add(
            &mut s,
            f[0].id,
            "From: Bob Shop <noreply@bob.example>\r\n\r\nx",
        );
        add(
            &mut s,
            f[1].id,
            "From: x@example.com\r\nTo: Zoë Bob <Zoe@example.com>\r\nCc: 100%_@example.com\r\n\r\nx",
        );
        let find = |s: &Store, text: &str| -> Vec<String> {
            let people = s.people(text).unwrap();
            people.into_iter().map(|(_, address)| address).collect()
        };
        assert_eq!(find(&s, "bob"), ["zoe@example.com", "bobby@example.com"]);
        assert_eq!(find(&s, "%_"), ["100%_@example.com"]);
        assert_eq!(s.sent_from(ANN).unwrap(), ["x@example.com"]);

        // The same again, worked out from mail that an earlier version stored.
        let before = find(&s, "");
        s.db.execute("DELETE FROM people", []).unwrap();
        let tx = s.db.transaction().unwrap();
        gather_people(&tx).unwrap();
        tx.commit().unwrap();
        assert_eq!(find(&s, ""), before);
    }

    #[test]
    fn renamed_folders_keep_their_mail() {
        let mut s = Store::in_memory().unwrap();
        let folder = |n: &str| (n.to_owned(), n.replace('/', LEVEL), Role::Other);
        s.set_folders(ANN, &[folder("A"), folder("A/B"), folder("AB")])
            .unwrap();
        let ids = |s: &Store| -> Vec<(String, i64)> {
            let folders = s.folders(ANN).unwrap();
            folders.into_iter().map(|f| (f.name, f.id)).collect()
        };
        let before = ids(&s);
        s.rename_folder(ANN, "A", "New", "/").unwrap();
        s.set_folders(ANN, &[folder("New"), folder("New/B"), folder("AB")])
            .unwrap();
        let after = ids(&s);
        for (old, new) in [("A", "New"), ("A/B", "New/B"), ("AB", "AB")] {
            let find = |list: &[(String, i64)], n| list.iter().find(|(x, _)| x == n).unwrap().1;
            assert_eq!(find(&before, old), find(&after, new));
        }
    }

    #[test]
    fn stars_belong_to_the_conversation() {
        let mut s = Store::in_memory().unwrap();
        let folder = |n: &str, r| (n.to_owned(), n.to_owned(), r);
        s.set_folders(
            ANN,
            &[folder("INBOX", Role::Inbox), folder("Sent", Role::Sent)],
        )
        .unwrap();
        let f = s.folders(ANN).unwrap();
        add(&mut s, f[0].id, 1, "a", &[]);
        add(&mut s, f[1].id, 1, "b", &["a"]);
        let (inbox, sent) = (View::All(Role::Inbox), View::Folder(f[1].id));
        let starred = |s: &Store, v| s.threads(v).unwrap()[0].starred;
        let thread = s.threads(inbox).unwrap()[0].thread.clone();
        assert!(!starred(&s, inbox));
        // On your answer, it still shows wherever the conversation does.
        assert!(s.set_starred(ANN, &thread, sent, true).unwrap());
        assert!(starred(&s, inbox) && starred(&s, sent));
        let batch = s.next_batch(ANN).unwrap().unwrap();
        assert_eq!(
            (batch.change, batch.folder),
            (Change::Starred(true), f[1].id)
        );
        // Until the server has it, what it says about the star doesn't count, only about reading.
        s.set_flags(f[1].id, &[(1, false, false)]).unwrap();
        assert!(starred(&s, inbox));
        assert!(!s.thread(ANN, &thread, sent).unwrap()[1].seen);
        s.finish(&batch).unwrap();
        s.set_seen(ANN, &thread, sent, true).unwrap();
        s.set_flags(f[1].id, &[(1, false, false)]).unwrap();
        assert!(!starred(&s, inbox));
        assert!(s.thread(ANN, &thread, sent).unwrap()[1].seen);

        let only = Filter {
            starred: true,
            ..Filter::default()
        };
        assert!(s.search("", &only).unwrap().is_empty());
        s.set_starred(ANN, &thread, inbox, true).unwrap();
        s.set_starred(ANN, &thread, sent, true).unwrap();
        let found = s.search("", &only).unwrap();
        assert_eq!((found.len(), found[0].0.starred), (1, true));
        assert!(s.set_starred(ANN, &thread, inbox, false).unwrap());
        assert!(!starred(&s, inbox) && s.search("", &only).unwrap().is_empty());
        assert!(!s.set_starred(ANN, &thread, inbox, false).unwrap());
    }

    #[test]
    fn deleted_mail_leaves_the_conversation() {
        let mut s = Store::in_memory().unwrap();
        let folder = |n: &str, r| (n.to_owned(), n.to_owned(), r);
        s.set_folders(
            ANN,
            &[folder("INBOX", Role::Inbox), folder("Bin", Role::Trash)],
        )
        .unwrap();
        let f = s.folders(ANN).unwrap();
        add(&mut s, f[1].id, 1, "a", &[]);
        add(&mut s, f[0].id, 1, "b", &["a"]);
        let threads = s.threads(View::All(Role::Inbox)).unwrap();
        assert_eq!(threads[0].count, 1);
        let count = |v| s.thread(ANN, &threads[0].thread, v).unwrap().len();
        assert_eq!(count(View::All(Role::Inbox)), 1);
        assert_eq!(count(View::Folder(f[1].id)), 2);
    }

    #[test]
    fn upgrading_keeps_mail_and_learns_who_you_write_to() {
        let mut s = Store::in_memory().unwrap();
        let folder = |n: &str, r| (n.to_owned(), n.to_owned(), r);
        s.set_folders(ANN, &[folder("Sent", Role::Sent)]).unwrap();
        let sent = s.folders(ANN).unwrap()[0].id;
        let raw = b"From: ann@example.org\r\nTo: Bob <bob@example.com>\r\n\r\nx";
        let new = Incoming {
            uid: 1,
            key: "1",
            thread: None,
            date: 1,
            seen: true,
            flagged: false,
            meta: &crate::message::meta(raw),
            raw,
        };
        s.add(ANN, sent, &new).unwrap();
        // As the second version left it.
        s.db.execute_batch(
            "DROP TABLE files; DROP TABLE outgoing; DROP TABLE people; DROP TRIGGER messages_deleted;
             DROP TABLE search; DROP INDEX messages_unindexed; ALTER TABLE messages DROP COLUMN indexed;",
        )
            .unwrap();
        s.db.pragma_update(None, "user_version", 2).unwrap();
        let mut s = Store::prepare(s.db).unwrap();
        assert!(s.search("bob", &Filter::default()).unwrap().is_empty());
        assert!(s.index(20).unwrap());
        assert!(!s.index(20).unwrap());
        assert_eq!(s.search("bob", &Filter::default()).unwrap().len(), 1);
        assert_eq!(s.threads(View::Folder(sent)).unwrap().len(), 1);
        assert_eq!(
            s.people("bob").unwrap(),
            [("Bob".into(), "bob@example.com".into())]
        );
        s.save_draft(None, ANN, &Draft::default()).unwrap();
        assert_eq!(s.unsent().unwrap().len(), 1);
    }

    #[test]
    fn upgrades_the_first_version() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA[0]).unwrap();
        db.pragma_update(None, "user_version", 1).unwrap();
        db.execute(
            "INSERT INTO folders (account, name, title, role) VALUES ('a', 'INBOX', 'Inbox', 'inbox')",
            [],
        )
        .unwrap();
        let s = Store::prepare(db).unwrap();
        assert_eq!(s.folders("a").unwrap().len(), 1);
        assert_eq!(s.waiting().unwrap(), 0);
    }

    #[test]
    fn folders_nest_under_their_parents() {
        let mut s = Store::in_memory().unwrap();
        let folder = |path: &str, role| (path.to_owned(), path.replace('>', LEVEL), role);
        s.set_folders(
            ANN,
            &[
                folder("Personal>Medical", Role::Other),
                folder("Personal-old", Role::Other),
                folder("Inbox", Role::Inbox),
                folder("Personal", Role::Other),
                folder("Missing>Child", Role::Other),
                folder("Personal>House>Bills", Role::Other),
                folder("Inbox>Sent", Role::Sent),
            ],
        )
        .unwrap();
        let shown: Vec<_> = s
            .folders(ANN)
            .unwrap()
            .into_iter()
            .map(|f| format!("{}{}", "  ".repeat(f.depth as usize), f.title))
            .collect();
        assert_eq!(
            shown,
            [
                "Inbox",
                "Sent",
                "Missing/Child",
                "Personal",
                "  House/Bills",
                "  Medical",
                "Personal-old",
            ]
        );
    }

    #[test]
    fn replies_join_up_in_any_order() {
        let (mut s, inbox, _) = store();
        add(&mut s, inbox, 3, "c", &["b"]);
        add(&mut s, inbox, 1, "a", &[]);
        add(&mut s, inbox, 9, "other", &[]);
        assert_eq!(s.threads(View::All(Role::Inbox)).unwrap().len(), 3);
        // The missing middle message links the two halves.
        add(&mut s, inbox, 2, "b", &["a"]);
        let threads = s.threads(View::All(Role::Inbox)).unwrap();
        assert_eq!(threads.len(), 2);
        assert_eq!((threads[1].count, threads[1].date), (3, 3));
        assert_eq!(threads[1].subject, "subject c", "shows the newest message");
        let order: Vec<i64> = s
            .thread(ANN, &threads[1].thread, View::All(Role::Inbox))
            .unwrap()
            .iter()
            .map(|m| m.date)
            .collect();
        assert_eq!(order, [1, 2, 3]);
    }

    #[test]
    fn threads_never_cross_accounts() {
        let (mut s, inbox, _) = store();
        add(&mut s, inbox, 1, "a", &[]);
        let bob = "bob@example.com";
        s.set_folders(bob, &[("INBOX".into(), "Inbox".into(), Role::Inbox)])
            .unwrap();
        let theirs = s.folders(bob).unwrap()[0].id;
        let meta = Meta {
            message_id: Some("b".into()),
            references: vec!["a".into()],
            ..Meta::default()
        };
        let new = Incoming {
            uid: 1,
            key: "b",
            thread: None,
            date: 5,
            seen: false,
            flagged: false,
            meta: &meta,
            raw: b"",
        };
        s.add(bob, theirs, &new).unwrap();
        assert_eq!(s.threads(View::All(Role::Inbox)).unwrap().len(), 2);
        s.remove_account(bob).unwrap();
        assert_eq!(s.threads(View::All(Role::Inbox)).unwrap().len(), 1);
    }

    #[test]
    fn a_message_in_two_folders_is_stored_once() {
        let (mut s, inbox, work) = store();
        add(&mut s, inbox, 1, "a", &[]);
        assert!(s.link(ANN, work, 7, "a").unwrap());
        assert!(!s.link(ANN, work, 8, "unknown").unwrap());
        let id = s.thread(ANN, "a", View::All(Role::Inbox)).unwrap()[0].id;
        s.remove(ANN, inbox, &[1].into()).unwrap();
        assert!(s.raw(id).unwrap().is_some(), "still in the other folder");
        s.remove(ANN, work, &[7].into()).unwrap();
        assert!(s.raw(id).unwrap().is_none());
    }

    #[test]
    fn unread_counts_follow_flags() {
        let (mut s, inbox, _) = store();
        add(&mut s, inbox, 1, "a", &[]);
        assert_eq!(s.folders(ANN).unwrap()[0].unread, 1);
        s.set_flags(inbox, &[(1, true, false)]).unwrap();
        assert_eq!(s.folders(ANN).unwrap()[0].unread, 0);
        assert!(!s.threads(View::Folder(inbox)).unwrap()[0].unread);
    }

    /// `cargo test --release -p chainmail-core speed -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn list_speed() {
        let (mut s, inbox, _) = store();
        for n in 0..10_000 {
            add(&mut s, inbox, n + 1, &n.to_string(), &[]);
        }
        let start = std::time::Instant::now();
        assert_eq!(s.threads(View::All(Role::Inbox)).unwrap().len(), 10_000);
        println!("10,000 threads listed in {:?}", start.elapsed());
        let start = std::time::Instant::now();
        s.folders(ANN).unwrap();
        println!("folders counted in {:?}", start.elapsed());
    }
}
