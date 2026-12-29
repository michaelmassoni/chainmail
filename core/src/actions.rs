//! Tells the server what you've done: read marks, stars and moves. Everything waits in the store's
//! queue until the server has confirmed it, so it survives restarts and being offline, and every
//! step can safely be repeated if a connection drops part-way.

use std::sync::Mutex;

use crate::Result;
use crate::imap::{Imap, Stream};
use crate::store::{Batch, Change, Role, Store, Target};
use crate::sync::{self, lock, uid_set};

/// Sends everything that's waiting. If the server refuses something, that change is undone and
/// `problem` is told why. A lost connection is an error, and the rest stays queued.
pub async fn run<S: Stream>(
    imap: &mut Imap<S>,
    store: &Mutex<Store>,
    account: &str,
    mut problem: impl FnMut(String),
) -> Result<()> {
    loop {
        // Not in the `while let`, which would hold the lock during the network work.
        let batch = lock(store).next_batch(account)?;
        let Some(batch) = batch else { return Ok(()) };
        match perform(imap, store, account, &batch).await {
            Err(e) if e.is_refusal() => {
                lock(store).refused(&batch)?;
                problem(format!("Your change was undone: {e}"));
            }
            result => result?,
        }
    }
}

async fn perform<S: Stream>(
    imap: &mut Imap<S>,
    store: &Mutex<Store>,
    account: &str,
    batch: &Batch,
) -> Result<()> {
    let target = match batch.change {
        Change::Move(target) => Some(find(imap, store, account, target).await?),
        Change::Seen(_) | Change::Starred(_) => None,
    };
    let now = imap.select(&batch.name).await?;
    if batch.uid_validity != now.uid_validity {
        // The server has renumbered the folder, so these numbers may mean other messages.
        return lock(store).reset_folder(batch.folder);
    }
    let uids: Vec<u32> = batch.items.iter().map(|(_, uid)| *uid).collect();
    let uids = uid_set(&uids);
    match (batch.change, target) {
        (Change::Move(_), Some((id, name))) if id != batch.folder => {
            let places = imap.uid_move(&uids, &name).await?;
            lock(store).moved(batch, id, places)
        }
        (Change::Seen(on) | Change::Starred(on), _) => {
            let sign = if on { '+' } else { '-' };
            let mark = match batch.change {
                Change::Starred(_) => "\\Flagged",
                _ => "\\Seen",
            };
            imap.command(&format!("UID STORE {uids} {sign}FLAGS.SILENT ({mark})"))
                .await?;
            lock(store).finish(batch)
        }
        _ => lock(store).finish(batch), // already there
    }
}

/// Moves to the trash what a folder has on the server but not here. Mail that came in since the
/// last sync is left alone, because you haven't seen it.
pub async fn empty<S: Stream>(
    imap: &mut Imap<S>,
    store: &Mutex<Store>,
    account: &str,
    folder: i64,
) -> Result<()> {
    let folders = lock(store).folders(account)?;
    let Some(from) = folders.into_iter().find(|f| f.id == folder) else {
        return Ok(());
    };
    let (_, trash) = find(imap, store, account, Target::Trash).await?;
    let before = lock(store).state(folder)?;
    let now = imap.select(&from.name).await?;
    let Some(next) = before
        .uid_next
        .filter(|_| before.uid_validity == now.uid_validity)
    else {
        return Ok(());
    };
    let known = lock(store).uids(folder)?;
    let mut older = imap.uid_search("ALL").await?;
    older.retain(|uid| *uid < next && !known.contains(uid));
    for batch in older.chunks(500) {
        imap.uid_move(&uid_set(batch), &trash).await?;
    }
    Ok(())
}

/// Puts copies of sent mail in Sent, for servers that don't do it themselves.
pub async fn file_sent<S: Stream>(
    imap: &mut Imap<S>,
    store: &Mutex<Store>,
    account: &str,
    mut problem: impl FnMut(String),
) -> Result<()> {
    let waiting = lock(store).unfiled(account)?;
    for sent in waiting {
        let work = async {
            let (_, folder) = find(imap, store, account, Target::Sent).await?;
            imap.file(&folder, &sent.message_id, &sent.raw).await
        };
        match work.await {
            Ok(()) => lock(store).filed(sent.id)?,
            Err(e) if e.is_refusal() => {
                // Kept, and tried again at each sync, but only mentioned once.
                if lock(store).mention_unfiled(sent.id, &e.to_string())? {
                    problem(format!("Sent, but not yet copied to Sent: {e}"));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The folder to move to, as `(id, server name)`.
async fn find<S: Stream>(
    imap: &mut Imap<S>,
    store: &Mutex<Store>,
    account: &str,
    target: Target,
) -> Result<(i64, String)> {
    let look = || -> Result<Option<(i64, String)>> {
        let folders = lock(store).folders(account)?;
        let found = folders.into_iter().find(|f| match target {
            Target::Archive => f.role == Role::Archive,
            Target::Trash => f.role == Role::Trash,
            Target::Sent => f.role == Role::Sent,
            Target::Spam => f.role == Role::Junk,
            Target::Inbox => f.role == Role::Inbox,
            Target::Folder(id) => f.id == id,
        });
        Ok(found.map(|f| (f.id, f.name)))
    };
    if let Some(found) = look()? {
        return Ok(found);
    }
    // It may have been made elsewhere since the last sync.
    sync::folders(imap, store, account).await?;
    if let Some(found) = look()? {
        return Ok(found);
    }
    let title = match target {
        Target::Archive => "Archive",
        Target::Trash => "Trash",
        Target::Sent => "Sent",
        Target::Spam => "Spam",
        Target::Inbox | Target::Folder(_) => {
            return Err(crate::Error::Refused("that folder is gone".into()));
        }
    };
    imap.create(None, title).await?;
    sync::folders(imap, store, account).await?;
    look()?.ok_or_else(|| crate::Error::Refused(format!("couldn't create {title}")))
}
