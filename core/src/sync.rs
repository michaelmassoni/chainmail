//! Brings the local copy of a folder up to date. Read-only: changes to the server are in
//! [`crate::actions`].

use std::collections::BTreeSet;
use std::sync::Mutex;

use sha2::{Digest, Sha256};

use crate::Result;
use crate::imap::{Imap, Stream, Summary};
use crate::message;
use crate::store::{FolderState, Incoming, Store};

pub const DAYS: i64 = 90;
/// Always keep at least this many, however old, so quiet folders aren't empty.
pub const AT_LEAST: usize = 200;

pub struct Options {
    pub gmail: bool,
    pub days: i64,
    pub at_least: usize,
}

impl Options {
    pub fn new(gmail: bool) -> Self {
        Self {
            gmail,
            days: DAYS,
            at_least: AT_LEAST,
        }
    }
}

/// Refreshes the folder list.
pub async fn folders<S: Stream>(
    imap: &mut Imap<S>,
    store: &Mutex<Store>,
    account: &str,
) -> Result<()> {
    let list = imap.folders().await?;
    lock(store).set_folders(account, &list)
}

/// Syncs one folder. `changed` is called whenever there is something new to show.
/// If the connection drops part-way, what has arrived is kept and the next sync carries on.
pub async fn folder<S: Stream>(
    imap: &mut Imap<S>,
    store: &Mutex<Store>,
    account: &str,
    folder: i64,
    name: &str,
    options: &Options,
    mut changed: impl FnMut(),
) -> Result<()> {
    let now = imap.open(name).await?;
    let mut before = lock(store).state(folder)?;
    if before.uid_validity.is_some() && before.uid_validity != now.uid_validity {
        lock(store).reset_folder(folder)?;
        before = FolderState::default();
    }
    if before.uid_validity.is_none() {
        lock(store).set_uid_validity(folder, now.uid_validity)?;
    }
    // Without a modseq, flag changes can't be noticed this way.
    if now.modseq.is_some() && now == before {
        return Ok(());
    }

    let all = imap.uid_search("ALL").await?;
    let since = chrono::Utc::now() - chrono::Duration::days(options.days);
    let recent = imap
        .uid_search(&format!("SINCE {}", since.format("%d-%b-%Y")))
        .await?;
    let keep = options.at_least + lock(store).extra(folder)?;
    let mut wanted: BTreeSet<u32> = all.iter().rev().take(keep).copied().collect();
    wanted.extend(recent);
    let on_server: BTreeSet<u32> = all.into_iter().collect();
    let local = lock(store).uids(folder)?;

    let gone: BTreeSet<u32> = local.difference(&on_server).copied().collect();
    if !gone.is_empty() {
        lock(store).remove(account, folder, &gone)?;
        changed();
    }

    let kept: Vec<u32> = local.intersection(&on_server).copied().collect();
    update_flags(imap, store, folder, &kept, before.modseq, now.modseq).await?;

    // Newest first, so the top of the list fills in straight away.
    let mut new: Vec<u32> = wanted
        .iter()
        .filter(|uid| !local.contains(uid) && on_server.contains(uid))
        .rev()
        .copied()
        .collect();
    if options.gmail {
        new = link_known(imap, store, account, folder, new).await?;
    }
    changed();
    for batch in new.chunks(25) {
        let mut problem = None;
        imap.uid_fetch(&uid_set(batch), &items(options.gmail, true), |m| {
            if problem.is_none() {
                problem = save(store, account, folder, &m).err();
            }
        })
        .await?;
        if let Some(e) = problem {
            return Err(e);
        }
        changed();
    }

    let mut store = lock(store);
    let more = on_server.len() > store.uids(folder)?.len();
    store.set_state(folder, now, more)?;
    store.tidy(account)?;
    Ok(())
}

fn items(gmail: bool, body: bool) -> String {
    let mut items = String::from("(UID FLAGS");
    if gmail {
        items.push_str(" X-GM-MSGID X-GM-THRID");
    }
    if body {
        // PEEK leaves the message unread on the server.
        items.push_str(" INTERNALDATE BODY.PEEK[]");
    }
    items + ")"
}

async fn update_flags<S: Stream>(
    imap: &mut Imap<S>,
    store: &Mutex<Store>,
    folder: i64,
    uids: &[u32],
    before: Option<u64>,
    now: Option<u64>,
) -> Result<()> {
    if now.is_some() && before == now {
        return Ok(());
    }
    for batch in uids.chunks(1000) {
        let mut query = String::from("(UID FLAGS)");
        if let (Some(before), Some(_)) = (before, now) {
            query = format!("(UID FLAGS) (CHANGEDSINCE {before})");
        }
        let mut flags = Vec::new();
        imap.uid_fetch(&uid_set(batch), &query, |m| {
            if m.has_flags {
                flags.push((m.uid, m.seen(), m.flagged()));
            }
        })
        .await?;
        lock(store).set_flags(folder, &flags)?;
    }
    Ok(())
}

/// On Gmail, one message appears in several folders. Links those already stored and returns the
/// ones that still need downloading.
async fn link_known<S: Stream>(
    imap: &mut Imap<S>,
    store: &Mutex<Store>,
    account: &str,
    folder: i64,
    uids: Vec<u32>,
) -> Result<Vec<u32>> {
    let mut found = Vec::new();
    for batch in uids.chunks(1000) {
        imap.uid_fetch(&uid_set(batch), &items(true, false), |m| {
            if let Some(id) = m.gmail_message {
                found.push((m.uid, gmail_key(id)));
            }
        })
        .await?;
    }
    let mut linked = BTreeSet::new();
    let store = lock(store);
    for (uid, key) in found {
        if store.link(account, folder, uid, &key)? {
            linked.insert(uid);
        }
    }
    Ok(uids.into_iter().filter(|u| !linked.contains(u)).collect())
}

fn gmail_key(id: u64) -> String {
    format!("g{id}")
}

fn save(store: &Mutex<Store>, account: &str, folder: i64, m: &Summary) -> Result<()> {
    let Some(raw) = &m.raw else { return Ok(()) };
    let meta = message::meta(raw);
    // Elsewhere, identical content is the same message. A Message-ID alone could be forged to
    // hide real mail behind a fake.
    let key = m.gmail_message.map_or_else(
        || {
            Sha256::digest(raw)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        },
        gmail_key,
    );
    lock(store).add(
        account,
        folder,
        &Incoming {
            uid: m.uid,
            key: &key,
            thread: m.gmail_thread.map(|t| format!("g{t}")),
            date: m.date.unwrap_or_default(),
            seen: m.seen(),
            flagged: m.flagged(),
            meta: &meta,
            raw,
        },
    )
}

/// Writes UIDs compactly: `1:3,7`.
pub(crate) fn uid_set(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for uid in sorted {
        match ranges.last_mut() {
            Some((_, end)) if uid <= end.saturating_add(1) => *end = uid,
            _ => ranges.push((uid, uid)),
        }
    }
    ranges
        .iter()
        .map(|(a, b)| {
            if a == b {
                a.to_string()
            } else {
                format!("{a}:{b}")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn lock(store: &Mutex<Store>) -> std::sync::MutexGuard<'_, Store> {
    // A panic elsewhere can't leave the database half-written: every change is a transaction.
    store.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_sets_are_compact() {
        assert_eq!(uid_set(&[9, 3, 1, 2]), "1:3,9");
        assert_eq!(uid_set(&[5]), "5");
    }
}
