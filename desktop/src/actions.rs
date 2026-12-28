//! What you can do with mail: archive, delete, move, mark as read, and create folders.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gio, glib};
use satchel_core::store::{Folder, Role, Target, View};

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
                Some(this) => this.finish_before_closing(),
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

    /// Turns off what makes no sense in the folder being shown (`None` for all inboxes).
    pub fn allow_actions(&self, folder: Option<&Folder>) {
        let role = folder.map_or(Role::Inbox, |f| f.role);
        for (name, allowed) in [
            // On Gmail, archiving from a label would quietly remove the label.
            ("archive", role == Role::Inbox),
            // Nothing is ever deleted for good.
            ("delete", role != Role::Trash),
        ] {
            if let Some(action) = self.window.lookup_action(name) {
                action
                    .downcast_ref::<gio::SimpleAction>()
                    .expect("made as one")
                    .set_enabled(allowed);
            }
        }
    }

    pub fn mark_read(self: &Rc<Self>, account: &str, thread: &str) {
        // Not worth interrupting anyone for: it simply stays unread.
        if let Ok(true) = self.store.set_seen(account, thread, self.view.get(), true) {
            self.refresh_soon();
            self.engine.borrow().refresh();
        }
    }

    pub fn mark_unread(self: &Rc<Self>) {
        let Some((account, thread)) = self.open.borrow().clone() else {
            return;
        };
        match self
            .store
            .set_seen(&account, &thread, self.view.get(), false)
        {
            Ok(_) => {
                self.close_message();
                self.refresh();
                self.engine.borrow().refresh();
            }
            Err(e) => self.alert("Couldn't Mark as Unread", &e.to_string()),
        }
    }

    fn close_message(&self) {
        self.open.take();
        self.reader.clear();
        self.panes.set_show_content(false);
        self.list.selection.set_selected(gtk::INVALID_LIST_POSITION);
    }

    /// Moves the open conversation, with a few seconds to change your mind before the server
    /// is told.
    pub fn move_open(self: &Rc<Self>, target: Target) {
        let Some((account, thread)) = self.open.borrow().clone() else {
            return;
        };
        // Only the latest move can be undone.
        self.settle();
        let title = match target {
            Target::Archive => "Archived".to_owned(),
            Target::Trash => "Moved to Trash".to_owned(),
            Target::Folder(id) => {
                let folders = self.store.folders(&account).unwrap_or_default();
                let folder = folders.into_iter().find(|f| f.id == id);
                format!("Moved to {}", folder.map_or(String::new(), |f| f.title))
            }
        };
        match self
            .store
            .move_thread(&account, &thread, self.view.get(), target)
        {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => return self.alert("Couldn't Move the Message", &e.to_string()),
        }
        self.close_message();
        self.refresh();

        let toast = adw::Toast::builder()
            .title(&title)
            .use_markup(false)
            .button_label("Undo")
            .timeout(5)
            .priority(adw::ToastPriority::High)
            .build();
        let weak = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                if let Err(e) = this.store.undo() {
                    this.alert("Couldn't Undo", &e.to_string());
                }
                this.refresh();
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

    /// Ends the chance to undo the last move.
    fn settle(&self) {
        // Taken in its own statement: dismissing calls back into the handler above.
        let toast = self.undo.take();
        if let Some(toast) = toast {
            self.send_moves();
            toast.dismiss();
        }
    }

    fn send_moves(&self) {
        // If this fails, they're sent the next time Satchel starts.
        let _ = self.store.release();
        self.engine.borrow().refresh();
    }

    /// Gives the last changes a moment to reach the server. Anything left is sent next time.
    fn finish_before_closing(self: &Rc<Self>) -> glib::Propagation {
        self.settle();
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
            if waiting && started.elapsed() < Duration::from_secs(5) {
                return glib::ControlFlow::Continue;
            }
            this.window.destroy();
            glib::ControlFlow::Break
        });
        glib::Propagation::Stop
    }

    /// The folders the open conversation could move to.
    fn folder_picker(self: &Rc<Self>) -> gtk::Popover {
        let account = self
            .open
            .borrow()
            .as_ref()
            .map(|(account, _)| account.clone());
        let mut folders = account
            .and_then(|a| self.store.folders(&a).ok())
            .unwrap_or_default();
        let current = self.view.get();
        folders.retain(|f| {
            let here = match current {
                View::AllInboxes => f.role == Role::Inbox,
                View::Folder(id) => f.id == id,
            };
            !here && !matches!(f.role, Role::Drafts | Role::Sent)
        });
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
        let popover = gtk::Popover::builder()
            .child(
                &gtk::ScrolledWindow::builder()
                    .child(&list)
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .propagate_natural_height(true)
                    .max_content_height(360)
                    .width_request(220)
                    .build(),
            )
            .css_classes(["menu"])
            .build();
        let (weak, closing) = (Rc::downgrade(self), popover.downgrade());
        list.connect_row_activated(move |_, row| {
            if let Some(popover) = closing.upgrade() {
                popover.popdown();
            }
            if let (Some(this), Some(f)) = (weak.upgrade(), folders.get(row.index() as usize)) {
                this.move_open(Target::Folder(f.id));
            }
        });
        popover
    }

    /// Asks for a new folder's name and place. `account` and `inside` are the first choices.
    pub fn new_folder(self: &Rc<Self>, account: Option<String>, inside: Option<i64>) {
        let accounts = self.accounts.borrow().clone();
        if accounts.is_empty() {
            return;
        }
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
            .model(&gtk::StringList::new(&addresses))
            .selected(start as u32)
            .visible(accounts.len() > 1)
            .build();
        let parent = adw::ComboRow::builder().title("Inside").build();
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
                let names = gtk::StringList::new(&["None"]);
                for f in &folders {
                    names.append(&format!("{}{}", "    ".repeat(f.depth as usize), f.title));
                }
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
            glib::spawn_future_local(async move {
                let text = match task.await {
                    Ok(Ok(())) => {
                        let toast = adw::Toast::builder()
                            .title(format!("Created {title}"))
                            .use_markup(false)
                            .build();
                        return this.toasts.add_toast(toast);
                    }
                    Ok(Err(e)) => e.to_string(),
                    Err(e) => e.to_string(),
                };
                this.alert("Couldn't Create the Folder", &text);
            });
        });
        dialog.present(Some(&self.window));
    }

    /// The account of the folder being shown, if it's just one.
    fn shown_account(&self) -> Option<String> {
        let View::Folder(id) = self.view.get() else {
            return None;
        };
        let folders = self.folders().into_iter().flat_map(|(_, f)| f);
        folders.into_iter().find(|f| f.id == id).map(|f| f.account)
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
            std::env::var_os("SATCHEL_DATA").is_some(),
            "run build-aux/ui-tests.sh, or this would open your real mail"
        );
        let app = adw::Application::builder()
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let this = crate::window::open(&app, Instant::now()).unwrap();
        wait(300);
        let total = this.list.len();
        let press = |name: &str| WidgetExt::activate_action(&this.window, name, None).unwrap();
        let first = this.list.get(0).unwrap().thread;
        assert!(first.unread);

        // Opening marks it read, and nothing leaves until the chance to undo has gone.
        this.list.selection.set_selected(0);
        wait(200);
        assert!(!this.list.get(0).unwrap().thread.unread);
        let read_marks = this.store.waiting().unwrap();
        press("win.archive");
        assert_eq!(this.list.len(), total - 1);
        assert!(this.open.borrow().is_none());
        let next = || this.store.next_batch(&first.account).unwrap().unwrap();
        let undo = this.undo.borrow().clone().unwrap();
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!(this.list.len(), total);
        assert_eq!(this.store.waiting().unwrap(), read_marks);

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
        this.store.finish(&next()).unwrap(); // the read mark
        let sent = next();
        assert!(matches!(
            sent.change,
            satchel_core::store::Change::Move(Target::Archive)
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
