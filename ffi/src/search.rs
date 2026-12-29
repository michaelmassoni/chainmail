//! Finding mail, here as you type and on the server when asked.

use chainmail_core::store::{Filter, View};

use crate::writing::{Unsent, unsent};
use crate::{Chainmail, Conversation, Place, Problem, Result, conversation, lock, wait};

/// Where to look, and for what kind of mail.
#[derive(Clone, Debug, uniffi::Record)]
pub struct Narrowed {
    /// Everywhere, if it's nothing.
    pub within: Option<Place>,
    pub unread: bool,
    pub starred: bool,
    pub files: bool,
    /// Spam and trash as well, when looking everywhere.
    pub hidden: bool,
    /// The conversation being read, which stays among the unread ones.
    pub keep: Option<Reading>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Reading {
    pub account: String,
    pub thread: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Found {
    pub conversation: Conversation,
    /// The folder it's in. Anything done to it applies there.
    pub place: Place,
    pub title: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct Results {
    pub found: Vec<Found>,
    pub unsent: Vec<Unsent>,
}

impl From<Narrowed> for Filter {
    fn from(n: Narrowed) -> Self {
        Self {
            within: n.within.map(View::from),
            unread: n.unread,
            starred: n.starred,
            files: n.files,
            hidden: n.hidden,
            keep: n.keep.map(|k| (k.account, k.thread)),
        }
    }
}

#[uniffi::export]
impl Chainmail {
    /// Mail on this device with all of these words, or words that start with them. Without any,
    /// only a filter for unread mail, stars or attachments finds something.
    pub fn search(&self, text: String, narrowed: Narrowed) -> Result<Results> {
        let filter = Filter::from(narrowed);
        let folders = self.folders()?;
        let store = lock(&self.store);
        let found = store.search(&text, &filter)?.into_iter();
        let found = found.filter_map(|(thread, id)| {
            let folder = folders.iter().find(|f| f.id == id)?;
            Some(Found {
                conversation: conversation(thread),
                place: Place::Folder { id },
                title: folder.title.clone(),
            })
        });
        Ok(Results {
            found: found.collect(),
            unsent: store
                .search_unsent(&text, &filter)?
                .into_iter()
                .map(unsent)
                .collect(),
        })
    }

    /// Looks for older mail on the servers, and downloads what it finds. Returns how many
    /// messages that is.
    pub fn search_server(&self, text: String, narrowed: Narrowed) -> Result<u32> {
        let filter = Filter::from(narrowed);
        let mut accounts = lock(&self.accounts).clone();
        let folders = self.folders()?;
        if let Some(place) = filter.within {
            // Only accounts with a folder to look in.
            let within = |f: &crate::Folder| match place {
                View::Folder(id) => f.id == id,
                View::All(role) => crate::role_of(f.kind) == role,
                View::Unsent => false,
            };
            accounts.retain(|a| folders.iter().any(|f| f.account == a.id() && within(f)));
        }
        let tasks: Vec<_> = {
            let engine = lock(&self.engine);
            let start = |a| engine.search(a, text.clone(), filter.clone());
            accounts.iter().map(start).collect()
        };
        let (mut found, mut problem) = (0, None);
        for (task, account) in tasks.into_iter().zip(&accounts) {
            match wait(task) {
                Ok(n) => found += n as u32,
                Err(e) => problem = Some(format!("Couldn't search {}: {e}", account.address)),
            }
        }
        match problem {
            Some(why) => Err(Problem::Failed(why)),
            None => Ok(found),
        }
    }
}
