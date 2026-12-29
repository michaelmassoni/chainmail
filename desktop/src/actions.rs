//! What you can do with mail: archive, delete, move, mark as read, and create folders.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use chainmail_core::accounts::Account;
use chainmail_core::compose;
use chainmail_core::imap::Place;
use chainmail_core::store::{Folder, Role, Target, View};
use gtk::{gio, glib};

use crate::list::Key;
use crate::window::App;

impl App {
    pub fn connect_actions(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.reader.move_to.set_create_popup_func(move |button| {
            if let Some(this) = weak.upgrade() {
                button.set_popover(Some(&this.folder_picker()));
            }
        });
        let weak = Rc::downgrade(self);
        self.window
            .connect_close_request(move |_| match weak.upgrade() {
                Some(this) => this.finish_before_closing(true),
                None => glib::Propagation::Proceed,
            });
        let monitor = gio::NetworkMonitor::default();
        let weak = Rc::downgrade(self);
        let handler = monitor.connect_network_changed(move |_, available| {
            // Also happens on waking from sleep, when connections have usually died.
            if let Some(this) = weak.upgrade()
                && available
            {
                this.engine.borrow().refresh();
            }
        });
        let handler = RefCell::new(Some(handler));
        self.window.connect_destroy(move |_| {
            if let Some(handler) = handler.take() {
                monitor.disconnect(handler);
            }
        });
    }

    /// Turns off what makes no sense in the folder being shown (`None` if it isn't one folder).
    pub fn allow_actions(&self, folder: Option<&Folder>) {
        let view = match self.open.borrow().as_ref() {
            Some((account, thread)) => self.view_for(account, thread),
            None => self.view.get(),
        };
        let found = self.search.text().is_some().then(|| {
            let folders = self.folders().into_iter().flat_map(|(_, f)| f);
            folders.into_iter().find(|f| view.includes(f))
        });
        let folder = match &found {
            Some(found) => found.as_ref(),
            None => folder,
        };
        let role = match (view, folder) {
            (View::All(role), _) => role,
            (_, Some(folder)) => folder.role,
            _ => Role::Other,
        };
        for (name, allowed) in [
            // On Gmail, archiving from a label would quietly remove the label.
            ("archive", role.can_archive()),
            // Nothing is ever deleted for good.
            ("delete", role.can_delete()),
            ("spam", role.can_be_spam()),
            ("not-spam", role == Role::Junk),
        ] {
            self.allow(name, allowed);
        }
    }

    pub fn allow(&self, name: &str, allowed: bool) {
        if let Some(action) = self.window.lookup_action(name) {
            action
                .downcast_ref::<gio::SimpleAction>()
                .expect("made as one")
                .set_enabled(allowed);
        }
    }

    pub fn mark_read(self: &Rc<Self>, account: &str, thread: &str, view: View) {
        self.dismiss_notification(account, thread);
        // Not worth interrupting anyone for: it simply stays unread.
        if let Ok(true) = self.store.set_seen(account, thread, view, true) {
            self.refresh_soon();
            self.engine.borrow().refresh();
        }
    }

    pub fn close_message(&self) {
        self.open.take();
        self.reader.clear();
        self.panes.set_show_content(false);
        self.list.selection.set_selected(gtk::INVALID_LIST_POSITION);
    }

    /// Moves conversations together, with a few seconds to change your mind before the server is
    /// told.
    pub fn move_threads(self: &Rc<Self>, threads: &[Key], target: Target) {
        // Only the latest move can be undone.
        self.settle();
        let before = self.list.keys();
        let mut moved = 0;
        for (account, thread) in threads {
            let view = self.view_for(account, thread);
            match self.store.move_thread(account, thread, view, target) {
                Ok(did) => moved += usize::from(did),
                Err(e) => {
                    // All or none: this takes back the ones before it.
                    let _ = self.store.undo();
                    return self.alert("Couldn't Move the Messages", &e.to_string());
                }
            }
        }
        if moved == 0 {
            return;
        }
        let folder = |id| {
            let folders = self.folders().into_iter().flat_map(|(_, f)| f);
            let folder = folders.into_iter().find(|f| f.id == id);
            folder.map_or(String::new(), |f| f.title)
        };
        let title = match (target, moved) {
            (Target::Archive, 1) => "Archived".to_owned(),
            (Target::Archive, n) => format!("{n} conversations archived"),
            (Target::Trash | Target::Sent, 1) => "Moved to Trash".to_owned(),
            (Target::Trash | Target::Sent, n) => format!("{n} conversations moved to Trash"),
            (Target::Spam, 1) => "Marked as spam".to_owned(),
            (Target::Spam, n) => format!("{n} conversations marked as spam"),
            (Target::Inbox, 1) => "Moved to Inbox".to_owned(),
            (Target::Inbox, n) => format!("{n} conversations moved to Inbox"),
            (Target::Folder(id), 1) => format!("Moved to {}", folder(id)),
            (Target::Folder(id), n) => format!("{n} conversations moved to {}", folder(id)),
        };
        let open = self
            .open
            .borrow()
            .as_ref()
            .is_some_and(|o| threads.contains(o));
        if open {
            self.close_message();
        }
        self.finish_selecting(threads);
        self.refresh();
        self.go_past(&before, threads, open);
        // Undoing brings back what was being read as well.
        let back = threads.first().filter(|_| open).cloned();
        self.offer_undo(&title, move |this| {
            if let Err(e) = this.store.undo() {
                this.alert("Couldn't Undo", &e.to_string());
            }
            this.refresh();
            if let Some((account, thread)) = &back {
                this.list.select(account, thread);
                this.list.focus(this.list.selection.selected());
            }
        });
    }

    /// After something was done to these conversations, goes on to the next one in the list, or the
    /// one before if there's none after it. `before` is the list as it was.
    pub fn go_past(self: &Rc<Self>, before: &[Key], done: &[Key], open: bool) {
        let Some(at) = before.iter().position(|k| done.contains(k)) else {
            return;
        };
        if self.list.selected().is_some() {
            // Something else is being read, so stay there.
            return self.list.focus(self.list.selection.selected());
        }
        let now = self.list.keys();
        let (above, below) = before.split_at(at);
        let mut order = below.iter().chain(above.iter().rev());
        let next = order.find(|k| !done.contains(k) && now.contains(k));
        let Some(position) = next.and_then(|k| now.iter().position(|n| n == k)) else {
            return;
        };
        // In a narrow window that would cover the list, so there you choose.
        if open && !self.panes.is_collapsed() {
            self.list.selection.set_selected(position as u32);
        }
        self.list.focus(position as u32);
    }

    /// Moves all of the spam being shown to the trash.
    pub fn empty_spam(self: &Rc<Self>) {
        self.settle();
        let view = self.view.get();
        let count = match self.store.empty(view) {
            Ok(count) => count,
            Err(e) => return self.alert("Couldn't Empty Spam", &e.to_string()),
        };
        // Older mail that isn't on this computer follows once this can't be undone any more.
        let folders = self.folders().into_iter().flat_map(|(_, f)| f);
        let older = folders.filter(|f| f.more && view.includes(f));
        self.emptying
            .replace(older.map(|f| (f.account, f.id)).collect());
        self.close_message();
        self.refresh();
        let title = match count {
            1 => "1 conversation moved to Trash".to_owned(),
            n => format!("{n} conversations moved to Trash"),
        };
        self.offer_undo(&title, |this| {
            this.emptying.take();
            if let Err(e) = this.store.undo() {
                this.alert("Couldn't Undo", &e.to_string());
            }
            this.refresh();
        });
    }

    /// A message is ready to go. It leaves when the chance to undo has passed. Call `settle`
    /// before queueing it, or ending an earlier undo would let it go as well.
    pub fn sending(self: &Rc<Self>, id: i64) {
        self.offer_undo("Sending…", move |this| this.edit(id));
    }

    pub fn say(&self, text: &str) {
        let toast = adw::Toast::builder()
            .title(text)
            .use_markup(false)
            .timeout(3)
            .build();
        self.toasts.add_toast(toast);
    }

    /// Shows a message with an Undo button. When it goes away, whatever was held is let go.
    fn offer_undo(self: &Rc<Self>, title: &str, undo: impl Fn(&Rc<Self>) + 'static) {
        let toast = adw::Toast::builder()
            .title(title)
            .use_markup(false)
            .button_label("Undo")
            .timeout(5)
            .priority(adw::ToastPriority::High)
            .build();
        let weak = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                undo(&this);
            }
        });
        let weak = Rc::downgrade(self);
        toast.connect_dismissed(move |toast| {
            if let Some(this) = weak.upgrade() {
                let latest = this.undo.borrow().as_ref() == Some(toast);
                if latest {
                    this.undo.take();
                    this.send_moves();
                }
            }
        });
        self.undo.replace(Some(toast.clone()));
        self.toasts.add_toast(toast);
    }

    /// Ends the chance to undo the last move or message, and lets it go.
    pub fn settle(&self) {
        // Taken in its own statement: dismissing calls back into the handler above.
        let toast = self.undo.take();
        if let Some(toast) = toast {
            self.send_moves();
            toast.dismiss();
        }
    }

    fn send_moves(&self) {
        // If this fails, they're sent the next time Chainmail starts.
        let _ = self.store.release();
        self.engine.borrow().refresh();
        let accounts = self.accounts.borrow();
        for (id, folder) in self.emptying.take().into_iter().filter(|_| !self.demo) {
            if let Some(account) = accounts.iter().find(|a| a.id() == id) {
                let task = self.engine.borrow().empty(account, folder);
                let toasts = self.toasts.clone();
                glib::spawn_future_local(async move {
                    if let Ok(Err(e)) = task.await {
                        let text = format!("Some older spam wasn't moved: {e}");
                        let toast = adw::Toast::builder().title(text).use_markup(false);
                        toasts.add_toast(toast.build());
                    }
                });
            }
        }
    }

    /// Ends Chainmail, whether or not it's set to keep running. Asks about unsaved drafts first.
    pub fn quit(self: &Rc<Self>) {
        self.end(true);
    }

    /// The same without asking anything: drafts are saved.
    pub fn quit_now(self: &Rc<Self>) {
        self.end(false);
    }

    fn end(self: &Rc<Self>, ask: bool) {
        self.quitting.set(true);
        if self.finish_before_closing(ask) == glib::Propagation::Proceed {
            self.window.destroy();
        } else if self.window.is_visible() {
            self.quitting.set(false); // a draft needs an answer, or couldn't be saved
        }
    }

    /// A draft that held up closing has been dealt with, or is to stay open after all.
    pub fn draft_answered(self: &Rc<Self>, go_on: bool) {
        if !self.leaving.replace(false) {
            return;
        }
        if go_on {
            self.quit();
        } else {
            self.quitting.set(false);
        }
    }

    #[cfg(test)]
    pub fn stay(&self, on: bool) {
        self.stays.set(on);
    }

    /// Gives the last changes a moment to reach the server. Anything left is sent next time.
    fn finish_before_closing(self: &Rc<Self>, ask: bool) -> glib::Propagation {
        self.settle();
        if self.stays.get() && !self.quitting.get() && self.preferences.borrow().background {
            // Anything being written stays open in its own window.
            self.window.set_visible(false);
            return glib::Propagation::Stop;
        }
        let composers: Vec<_> = self.composers.borrow().iter().cloned().collect();
        for composer in composers {
            if ask && composer.is_unsaved() {
                self.leaving.set(true);
                composer.window.present();
                composer.window.close(); // asks, and then this goes on
                return glib::Propagation::Stop;
            }
            if !composer.keep() {
                return glib::Propagation::Stop; // it couldn't, and says why
            }
        }
        if self.demo || self.store.waiting().unwrap_or(0) == 0 {
            return glib::Propagation::Proceed;
        }
        self.window.set_visible(false);
        let (weak, started) = (Rc::downgrade(self), Instant::now());
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.window.is_visible() {
                return glib::ControlFlow::Break; // opened again meanwhile
            }
            let waiting = this.store.waiting().unwrap_or(0) > 0;
            // Stopping in the middle of sending would leave it unclear whether it went.
            let sending = this.store.is_sending().unwrap_or(false);
            let limit = Duration::from_secs(if sending { 120 } else { 5 });
            if waiting && started.elapsed() < limit {
                return glib::ControlFlow::Continue;
            }
            this.window.destroy();
            glib::ControlFlow::Break
        });
        glib::Propagation::Stop
    }

    /// The folders that what's chosen could move to. It's all from one account.
    pub fn folder_picker(self: &Rc<Self>) -> gtk::Popover {
        let chosen = self.chosen();
        let folders = self.destinations(&chosen);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();
        for f in &folders {
            list.append(&crate::sidebar::row(
                crate::sidebar::icon(f.role),
                &f.title,
                f.depth,
            ));
        }
        if self.same_account(&chosen) {
            list.append(&crate::sidebar::row("list-add-symbolic", "New Folder…", 0));
        }
        let popover = list_popover(&list);
        let (weak, closing) = (Rc::downgrade(self), popover.downgrade());
        list.connect_row_activated(move |_, row| {
            if let Some(popover) = closing.upgrade() {
                popover.popdown();
            }
            let Some(this) = weak.upgrade() else { return };
            match folders.get(row.index() as usize) {
                Some(f) => this.move_chosen(Target::Folder(f.id)),
                None => this.new_folder(None, None, this.chosen()),
            }
        });
        popover
    }

    /// Asks for a new folder's name and place. `account` and `inside` are the first choices.
    /// Conversations in `moving`, all from one account, then go into it.
    pub fn new_folder(
        self: &Rc<Self>,
        account: Option<String>,
        inside: Option<i64>,
        moving: Vec<Key>,
    ) {
        let accounts = self.accounts.borrow().clone();
        if accounts.is_empty() {
            return;
        }
        let account = moving.first().map(|(a, _)| a.clone()).or(account);
        let account = account.or_else(|| self.shown_account());
        let start = accounts
            .iter()
            .position(|a| Some(a.id()) == account)
            .unwrap_or(0);

        let name = adw::EntryRow::builder()
            .title("Name")
            .activates_default(true)
            .build();
        let addresses: Vec<&str> = accounts.iter().map(|a| a.address.as_str()).collect();
        let account = adw::ComboRow::builder()
            .title("Account")
            // Below the title, where a long address fits.
            .use_subtitle(true)
            .model(&gtk::StringList::new(&addresses))
            .selected(start as u32)
            .visible(accounts.len() > 1 && moving.is_empty())
            .build();
        let parent = adw::ComboRow::builder().title("Parent Folder").build();
        // Folders can only go inside your own ones: Gmail's special folders don't allow it.
        let parents: Rc<RefCell<Vec<Folder>>> = Rc::default();
        let fill = {
            let (this, parents, parent) = (self.clone(), parents.clone(), parent.clone());
            let ids: Vec<String> = accounts.iter().map(|a| a.id()).collect();
            move |account: u32| {
                let mut folders = this
                    .store
                    .folders(&ids[account as usize])
                    .unwrap_or_default();
                folders.retain(|f| f.role == Role::Other);
                let names = parent_names(&folders);
                parent.set_model(Some(&names));
                parents.replace(folders);
            }
        };
        fill(start as u32);
        if let Some(n) = parents.borrow().iter().position(|f| Some(f.id) == inside) {
            parent.set_selected(n as u32 + 1);
        }
        account.connect_selected_notify(move |row| fill(row.selected()));

        let group = adw::PreferencesGroup::builder().width_request(340).build();
        group.add(&name);
        group.add(&account);
        group.add(&parent);
        let dialog = adw::AlertDialog::builder()
            .heading("New Folder")
            .extra_child(&group)
            .default_response("create")
            .close_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("create", "Create")]);
        dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("create", false);
        let weak = dialog.downgrade();
        name.connect_changed(move |name| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("create", !name.text().trim().is_empty());
            }
        });
        dialog.set_focus(Some(&name));

        let (weak, entry) = (Rc::downgrade(self), name.clone());
        dialog.connect_response(Some("create"), move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            let title = entry.text().trim().to_owned();
            let inside = (parent.selected() as usize)
                .checked_sub(1)
                .and_then(|n| parents.borrow().get(n).map(|f| f.name.clone()));
            let task = this.engine.borrow().create_folder(
                &accounts[account.selected() as usize],
                inside,
                title.clone(),
            );
            let (moving, view) = (moving.clone(), this.view.get());
            glib::spawn_future_local(async move {
                let text = match task.await {
                    Ok(Ok(id)) => {
                        this.refresh();
                        return match id {
                            // Somewhere else, the same conversations may mean other messages.
                            Some(id) if !moving.is_empty() && this.view.get() == view => {
                                this.move_threads(&moving, Target::Folder(id))
                            }
                            _ if moving.is_empty() => this.say(&format!("Created {title}")),
                            _ => this.say(&format!("Created {title}, but nothing was moved")),
                        };
                    }
                    Ok(Err(e)) => e.to_string(),
                    Err(e) => e.to_string(),
                };
                this.alert("Couldn't Create the Folder", &text);
            });
        });
        dialog.present(Some(&self.window));
    }

    /// A folder of your own, with its account.
    fn own_folder(&self, id: i64) -> Option<(Account, Folder)> {
        self.accounts.borrow().iter().find_map(|account| {
            let folders = self.store.folders(&account.id()).ok()?;
            let folder = folders.into_iter().find(|f| f.id == id)?;
            Some((account.clone(), folder))
        })
    }

    pub fn rename_folder(self: &Rc<Self>, id: i64) {
        let Some((account, folder)) = self.own_folder(id) else {
            return;
        };
        let title = own_title(&folder).to_owned();
        let name = adw::EntryRow::builder()
            .title("Name")
            .text(&title)
            .activates_default(true)
            .build();
        let dialog = folder_dialog("Rename Folder", "Rename", &name);
        let weak = dialog.downgrade();
        name.connect_changed(move |name| {
            if let Some(dialog) = weak.upgrade() {
                let new = name.text();
                let new = new.trim();
                dialog.set_response_enabled("go", !new.is_empty() && new != title);
            }
        });
        dialog.set_response_enabled("go", false);
        dialog.set_focus(Some(&name));
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("go"), move |_, _| {
            if let Some(this) = weak.upgrade() {
                let title = name.text().trim().to_owned();
                this.change_folder(&account, &folder, Place::Same, title);
            }
        });
        dialog.present(Some(&self.window));
    }

    pub fn move_folder(self: &Rc<Self>, id: i64) {
        let Some((account, folder)) = self.own_folder(id) else {
            return;
        };
        let mut folders = self.store.folders(&account.id()).unwrap_or_default();
        folders.retain(|f| f.role == Role::Other);
        // It can't go inside itself, or inside anything it contains.
        let start = folders.iter().position(|f| f.id == id).unwrap_or(0);
        let inside = folders[start + 1..]
            .iter()
            .take_while(|f| f.depth > folder.depth)
            .count();
        let parent = folders[..start]
            .iter()
            .rposition(|f| f.depth < folder.depth)
            .map_or(0, |n| n as u32 + 1);
        folders.drain(start..=start + inside);
        let row = adw::ComboRow::builder()
            .title("Parent Folder")
            .model(&parent_names(&folders))
            .selected(parent)
            .build();
        let heading = format!("Move {}", own_title(&folder));
        let dialog = folder_dialog(&heading, "Move", &row);
        dialog.set_response_enabled("go", false);
        let weak = dialog.downgrade();
        row.connect_selected_notify(move |row| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("go", row.selected() != parent);
            }
        });
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("go"), move |_, _| {
            if let Some(this) = weak.upgrade() {
                let place = (row.selected() as usize)
                    .checked_sub(1)
                    .and_then(|n| folders.get(n))
                    .map_or(Place::Top, |f| Place::Inside(f.name.clone()));
                let title = own_title(&folder).to_owned();
                this.change_folder(&account, &folder, place, title);
            }
        });
        dialog.present(Some(&self.window));
    }

    fn change_folder(
        self: &Rc<Self>,
        account: &Account,
        folder: &Folder,
        place: Place,
        title: String,
    ) {
        let task = self
            .engine
            .borrow()
            .rename_folder(account, folder.name.clone(), place, title);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let text = match task.await {
                Ok(Ok(())) => return this.refresh(),
                Ok(Err(e)) => e.to_string(),
                Err(e) => e.to_string(),
            };
            this.alert("Couldn't Change the Folder", &text);
        });
    }

    /// Answers the message being read.
    pub fn answer(self: &Rc<Self>, kind: Answer) {
        let open = self.open.borrow().clone();
        if let (Some((account, _)), Some(id)) = (open, self.reader.current.get()) {
            self.answer_message(&account, id, self.reader.date(), kind);
        }
    }

    /// Answers a message. `date` is when it arrived, in case it doesn't say.
    pub fn answer_message(
        self: &Rc<Self>,
        account: &str,
        id: i64,
        date: Option<i64>,
        kind: Answer,
    ) {
        let account = self
            .accounts
            .borrow()
            .iter()
            .find(|a| a.id() == account)
            .cloned();
        let (Some(account), Ok(Some(raw))) = (account, self.store.raw(id)) else {
            return self.alert("Couldn't Open the Message", "It's no longer here.");
        };
        let when = chainmail_core::message::date(&raw)
            .or(date)
            .and_then(|d| glib::DateTime::from_unix_local(d).ok())
            .and_then(|d| d.format("%-d %B %Y at %H:%M").ok())
            .unwrap_or_default();
        match kind {
            Answer::Forward => {
                let draft = compose::forward(&account, &raw, &when);
                let original = draft.intro.is_some().then_some(&raw[..]);
                self.compose(draft, &account, &compose::attachments_of(&raw), original);
            }
            Answer::Reply | Answer::ReplyAll => {
                let everyone = kind == Answer::ReplyAll;
                let draft = compose::reply(&account, &raw, everyone, &when);
                let original = draft.intro.is_some().then_some(&raw[..]);
                self.compose(draft, &account, &[], original);
            }
        }
    }

    pub fn save_message(self: &Rc<Self>) {
        if let Some(id) = self.reader.current.get() {
            self.save_as(id);
        }
    }

    pub fn save_as(self: &Rc<Self>, id: i64) {
        let Ok(Some(raw)) = self.store.raw(id) else {
            return self.alert("Couldn't Open the Message", "It's no longer here.");
        };
        let name = file_name(&chainmail_core::message::meta(&raw).subject);
        let dialog = gtk::FileDialog::builder()
            .title("Save Message")
            .initial_name(name)
            .build();
        let this = self.clone();
        dialog.save(Some(&self.window), gio::Cancellable::NONE, move |file| {
            // An error here only means the dialog was closed.
            let Ok(file) = file else { return };
            file.replace_contents_async(
                raw,
                None,
                false,
                gio::FileCreateFlags::REPLACE_DESTINATION,
                gio::Cancellable::NONE,
                move |result| match result {
                    Ok(_) => this.say("Message saved"),
                    Err((_, e)) => this.alert("Couldn't Save the Message", e.message()),
                },
            );
        });
    }

    /// The account of the folder being shown, if it's just one.
    pub fn shown_account(&self) -> Option<String> {
        let View::Folder(id) = self.view.get() else {
            return None;
        };
        let folders = self.folders().into_iter().flat_map(|(_, f)| f);
        folders.into_iter().find(|f| f.id == id).map(|f| f.account)
    }
}

/// A menu that scrolls when there are many folders.
pub fn list_popover(list: &gtk::ListBox) -> gtk::Popover {
    gtk::Popover::builder()
        .child(
            &gtk::ScrolledWindow::builder()
                .child(list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(360)
                .width_request(220)
                .build(),
        )
        .css_classes(["menu"])
        .build()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Reply,
    ReplyAll,
    Forward,
}

/// A folder's own name. The title can also hold a parent that isn't in the list.
fn own_title(folder: &Folder) -> &str {
    folder.title.rsplit('/').next().unwrap_or_default()
}

/// Choices for where a folder goes, indented like the sidebar.
fn parent_names(folders: &[Folder]) -> gtk::StringList {
    let names = gtk::StringList::new(&["None (Top Level)"]);
    for f in folders {
        names.append(&format!("{}{}", "    ".repeat(f.depth as usize), f.title));
    }
    names
}

fn folder_dialog(heading: &str, action: &str, row: &impl IsA<gtk::Widget>) -> adw::AlertDialog {
    let group = adw::PreferencesGroup::builder().width_request(340).build();
    group.add(row);
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .extra_child(&group)
        .default_response("go")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("go", action)]);
    dialog.set_response_appearance("go", adw::ResponseAppearance::Suggested);
    dialog
}

/// A file name for a saved message, from its subject.
fn file_name(subject: &str) -> String {
    let name: String = subject
        .chars()
        .map(|c| {
            if "/\\:*?\"<>|".contains(c) || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .take(80)
        .collect();
    match name.trim().trim_start_matches('.') {
        "" => "message.eml".into(),
        name => format!("{name}.eml"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn moves_can_be_undone_until_the_message_goes() {
        assert!(
            std::env::var_os("CHAINMAIL_DATA").is_some(),
            "run build-aux/ui-tests.sh, or this would open your real mail"
        );
        let app = adw::Application::builder()
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let this = crate::window::open(&app, Instant::now(), true).unwrap();
        wait(300);
        let total = this.list.len();
        let press = |name: &str| WidgetExt::activate_action(&this.window, name, None).unwrap();
        let first = this.list.get(0).unwrap().thread;
        assert!(first.unread);
        let second = this.list.get(1).unwrap().thread;

        // Opening marks it read, and nothing leaves until the chance to undo has gone.
        this.list.selection.set_selected(0);
        wait(200);
        assert!(!this.list.get(0).unwrap().thread.unread);
        press("win.archive");
        assert_eq!(this.list.len(), total - 1);
        // The next one takes its place, open and with the focus.
        assert_eq!(this.list.selection.selected(), 0);
        let open = || this.open.borrow().clone().map(|(_, thread)| thread);
        assert_eq!(open(), Some(second.thread.clone()));
        let next = || this.store.next_batch(&first.account).unwrap().unwrap();
        let undo = this.undo.borrow().clone().unwrap();
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!(this.list.len(), total);
        assert_eq!(open(), Some(first.thread.clone()));

        // A second move settles the first, and undo then only covers the second.
        this.list.selection.set_selected(0);
        press("win.archive");
        this.list.selection.set_selected(0);
        press("win.delete");
        assert_eq!(this.list.len(), total - 2);
        let undo = this.undo.borrow().clone().unwrap();
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!(this.list.len(), total - 1);
        // The read marks come first.
        let mut sent = next();
        while matches!(sent.change, chainmail_core::store::Change::Seen(_)) {
            this.store.finish(&sent).unwrap();
            sent = next();
        }
        assert!(matches!(
            sent.change,
            chainmail_core::store::Change::Move(Target::Archive)
        ));

        // Marking as unread goes back to the list, or opening it would mark it read again.
        this.list.selection.set_selected(0);
        wait(200);
        press("win.mark-unread");
        wait(200);
        assert!(this.list.get(0).unwrap().thread.unread);
        assert!(this.open.borrow().is_none());
        this.window.destroy();
    }
}
