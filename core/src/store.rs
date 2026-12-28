//! The local copy of your mail, in SQLite. It can always be rebuilt from the servers.

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::Result;
use crate::message::Meta;

/// One entry per version of the database, each building on the last. Only ever add to the end.
const SCHEMA: [&str; 2] = [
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
];

/// Separates the levels of a nested folder's path. No folder name can contain it.
pub const LEVEL: &str = "\u{1f}";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
    AllInboxes,
    Folder(i64),
}

impl View {
    /// For queries: whether it means every inbox, and otherwise which folder.
    fn ids(self) -> (bool, i64) {
        match self {
            View::AllInboxes => (true, 0),
            View::Folder(id) => (false, id),
        }
    }
}

/// Where to move mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The account's archive or trash, created if it doesn't have one.
    Archive,
    Trash,
    Folder(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Seen(bool),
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
                     WHERE l.folder = folders.id AND m.seen = 0)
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
                "UPDATE messages SET seen = ?3, flagged = ?4
                 WHERE id = (SELECT message FROM locations WHERE folder = ?1 AND uid = ?2)
                   AND (seen != ?3 OR flagged != ?4)
                   AND NOT EXISTS (SELECT 1 FROM actions WHERE message = messages.id
                                   AND kind IN ('seen', 'unseen'))",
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
        for table in ["messages", "folders", "mentions"] {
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
                                     AND (f.role NOT IN ('trash', 'junk') OR f.id = ?2)))
                 FROM shown l JOIN messages m ON m.id = l.message
                 WHERE l.folder IN (SELECT id FROM folders
                                    WHERE (?1 AND role = 'inbox') OR id = ?2)
                 GROUP BY m.account, m.thread ORDER BY 3 DESC, m.thread",
            )?
            .query_map(params![all, folder], |r| {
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
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Everything in a conversation, oldest first. Deleted mail and spam only show up when
    /// looking in those folders.
    pub fn thread(&self, account: &str, thread: &str, view: View) -> Result<Vec<StoredMessage>> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT id, date, subject, from_name, from_address, recipients, preview, seen
                 FROM messages WHERE account = ?1 AND thread = ?2
                   AND EXISTS (SELECT 1 FROM shown s JOIN folders f ON f.id = s.folder
                               WHERE s.message = messages.id
                                 AND (f.role NOT IN ('trash', 'junk') OR f.id = ?3))
                 ORDER BY date, id",
            )?
            .query_map(params![account, thread, view.ids().1], |r| {
                Ok(StoredMessage {
                    id: r.get(0)?,
                    date: r.get(1)?,
                    subject: r.get(2)?,
                    from_name: r.get(3)?,
                    from_address: r.get(4)?,
                    recipients: r.get(5)?,
                    preview: r.get(6)?,
                    seen: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Marks a whole conversation read, or its newest message in the view unread. False if
    /// there was nothing to change.
    pub fn set_seen(&self, account: &str, thread: &str, view: View, seen: bool) -> Result<bool> {
        let (all, folder) = view.ids();
        let tx = self.db.unchecked_transaction()?;
        let messages: Vec<i64> = if seen {
            tx.prepare("SELECT id FROM messages WHERE account = ?1 AND thread = ?2 AND seen = 0")?
                .query_map([account, thread], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        } else {
            tx.prepare(
                "SELECT m.id FROM shown l JOIN messages m ON m.id = l.message
                 JOIN folders f ON f.id = l.folder
                 WHERE m.account = ?1 AND m.thread = ?2 AND ((?3 AND f.role = 'inbox') OR f.id = ?4)
                 ORDER BY m.date DESC, m.id DESC LIMIT 1",
            )?
            .query_map(params![account, thread, all, folder], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
        };
        for message in &messages {
            tx.execute(
                "UPDATE messages SET seen = ?2 WHERE id = ?1",
                params![message, seen],
            )?;
            // Only the latest choice matters.
            tx.execute(
                "DELETE FROM actions WHERE message = ?1 AND kind IN ('seen', 'unseen')",
                [message],
            )?;
            tx.execute(
                "INSERT INTO actions (folder, uid, message, kind)
                 SELECT folder, uid, message, ?2 FROM shown WHERE message = ?1",
                params![message, if seen { "seen" } else { "unseen" }],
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
            Target::Trash => ("trash", None),
            Target::Folder(id) => ("move", Some(id)),
        };
        let moved = self.db.execute(
            "INSERT INTO actions (folder, uid, message, kind, target, held)
             SELECT l.folder, l.uid, l.message, ?5, ?6, 1
             FROM shown l JOIN messages m ON m.id = l.message JOIN folders f ON f.id = l.folder
             WHERE m.account = ?1 AND m.thread = ?2 AND ((?3 AND f.role = 'inbox') OR f.id = ?4)
               AND f.id IS NOT ?6",
            params![account, thread, all, folder, kind, to],
        )?;
        Ok(moved > 0)
    }

    /// Takes back moves that haven't been released.
    pub fn undo(&self) -> Result<()> {
        self.db.execute("DELETE FROM actions WHERE held", [])?;
        Ok(())
    }

    /// Lets held moves go to the server.
    pub fn release(&self) -> Result<()> {
        self.db
            .execute("UPDATE actions SET held = 0 WHERE held", [])?;
        Ok(())
    }

    /// How many changes the servers haven't been told about.
    pub fn waiting(&self) -> Result<u32> {
        Ok(self
            .db
            .query_row("SELECT COUNT(*) FROM actions", [], |r| r.get(0))?)
    }

    /// The next changes to send. Read marks go first, because moving gives a message a new number.
    pub fn next_batch(&self, account: &str) -> Result<Option<Batch>> {
        let first = self
            .db
            .query_row(
                "SELECT a.folder, a.kind, a.target, f.name, f.uid_validity
                 FROM actions a JOIN folders f ON f.id = a.folder
                 WHERE f.account = ?1 AND NOT a.held
                 ORDER BY a.kind NOT IN ('seen', 'unseen'), a.id LIMIT 1",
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
            ("archive", _) => Change::Move(Target::Archive),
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
        let all = View::AllInboxes;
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
        let threads = s.threads(View::AllInboxes).unwrap();
        assert_eq!(threads[0].count, 1);
        let count = |v| s.thread(ANN, &threads[0].thread, v).unwrap().len();
        assert_eq!(count(View::AllInboxes), 1);
        assert_eq!(count(View::Folder(f[1].id)), 2);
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
        assert_eq!(s.threads(View::AllInboxes).unwrap().len(), 3);
        // The missing middle message links the two halves.
        add(&mut s, inbox, 2, "b", &["a"]);
        let threads = s.threads(View::AllInboxes).unwrap();
        assert_eq!(threads.len(), 2);
        assert_eq!((threads[1].count, threads[1].date), (3, 3));
        assert_eq!(threads[1].subject, "subject c", "shows the newest message");
        let order: Vec<i64> = s
            .thread(ANN, &threads[1].thread, View::AllInboxes)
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
        assert_eq!(s.threads(View::AllInboxes).unwrap().len(), 2);
        s.remove_account(bob).unwrap();
        assert_eq!(s.threads(View::AllInboxes).unwrap().len(), 1);
    }

    #[test]
    fn a_message_in_two_folders_is_stored_once() {
        let (mut s, inbox, work) = store();
        add(&mut s, inbox, 1, "a", &[]);
        assert!(s.link(ANN, work, 7, "a").unwrap());
        assert!(!s.link(ANN, work, 8, "unknown").unwrap());
        let id = s.thread(ANN, "a", View::AllInboxes).unwrap()[0].id;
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

    /// `cargo test --release -p satchel-core speed -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn list_speed() {
        let (mut s, inbox, _) = store();
        for n in 0..10_000 {
            add(&mut s, inbox, n + 1, &n.to_string(), &[]);
        }
        let start = std::time::Instant::now();
        assert_eq!(s.threads(View::AllInboxes).unwrap().len(), 10_000);
        println!("10,000 threads listed in {:?}", start.elapsed());
        let start = std::time::Instant::now();
        s.folders(ANN).unwrap();
        println!("folders counted in {:?}", start.elapsed());
    }
}
