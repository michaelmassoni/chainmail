//! Ticking several conversations, to do the same to all of them.

use std::rc::Rc;

use adw::prelude::*;
use chainmail_core::store::{Role, Target};

use crate::list::{Item, Key};
use crate::window::App;

/// The buttons under the list while ticking.
pub struct Select {
    pub toggle: gtk::ToggleButton,
    pub bar: gtk::Box,
    move_to: gtk::MenuButton,
}

impl Select {
    pub fn new() -> Self {
        let toggle = gtk::ToggleButton::builder()
            .icon_name("chainmail-select-symbolic")
            .tooltip_text("Select Messages (X)")
            .build();
        let bar = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .spacing(6)
            .css_classes(["toolbar"])
            .visible(false)
            .build();
        for (icon, tip, action) in [
            ("select-all", "Select All", "win.select-all"),
            ("archive", "Archive (E)", "win.archive"),
            ("trash", "Delete (Del)", "win.delete"),
            ("read", "Mark as Read", "win.mark-read"),
            ("unread", "Mark as Unread (U)", "win.mark-unread"),
        ] {
            bar.append(
                &gtk::Button::builder()
                    .icon_name(format!("chainmail-{icon}-symbolic"))
                    .tooltip_text(tip)
                    .action_name(action)
                    .build(),
            );
        }
        let move_to = gtk::MenuButton::builder()
            .icon_name("chainmail-folder-symbolic")
            .direction(gtk::ArrowType::Up)
            .build();
        bar.append(&move_to);
        Self {
            toggle,
            bar,
            move_to,
        }
    }
}

impl App {
    pub fn connect_select(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.select.toggle.connect_toggled(move |toggle| {
            if let Some(this) = weak.upgrade() {
                this.set_selecting(toggle.is_active());
            }
        });
        let weak = Rc::downgrade(self);
        self.list.view.connect_activate(move |_, position| {
            if let Some(this) = weak.upgrade() {
                this.list.tick(position);
                this.show_ticked();
            }
        });
        let weak = Rc::downgrade(self);
        self.select.move_to.set_create_popup_func(move |button| {
            if let Some(this) = weak.upgrade() {
                button.set_popover(Some(&this.folder_picker()));
            }
        });
    }

    fn set_selecting(self: &Rc<Self>, on: bool) {
        if on {
            // Otherwise it would be unclear whether Archive means this one or the ticked ones.
            self.close_message();
        }
        self.list.set_ticking(on);
        self.select.bar.set_visible(on);
        self.refresh();
    }

    pub fn toggle_selecting(self: &Rc<Self>) {
        let toggle = &self.select.toggle;
        if toggle.is_sensitive() {
            toggle.set_active(!toggle.is_active());
        }
    }

    pub fn stop_selecting(self: &Rc<Self>) {
        self.select.toggle.set_active(false);
    }

    /// Something was done to these conversations. That ends selecting, unless they weren't ticked.
    pub fn finish_selecting(self: &Rc<Self>, done: &[Key]) {
        if (self.list.ticked()).is_some_and(|t| done.iter().any(|k| t.contains(k))) {
            self.stop_selecting();
        }
    }

    /// Ticks everything listed, or nothing if everything already is.
    pub fn select_all(self: &Rc<Self>) {
        self.list.tick_all();
        self.show_ticked();
    }

    /// Shows how many are ticked, and allows only what makes sense for all of them.
    pub fn show_ticked(&self) {
        let Some(ticked) = self.list.ticked() else {
            return self.allow("mark-unread", true);
        };
        self.list_page.set_title(&match ticked.len() {
            0 => "Select Messages".to_owned(),
            n => format!("{n} Selected"),
        });
        let any = !ticked.is_empty();
        let roles = self.roles(&ticked);
        // On Gmail, archiving from a label would quietly remove the label.
        self.allow("archive", any && roles.iter().all(|r| r.can_archive()));
        self.allow("delete", any && roles.iter().all(|r| r.can_delete()));
        self.allow("spam", any && roles.iter().all(|r| r.can_be_spam()));
        self.allow("not-spam", any && roles.iter().all(|r| *r == Role::Junk));
        self.allow("mark-read", any);
        self.allow("mark-unread", any);
        let one_account = ticked.iter().all(|(account, _)| *account == ticked[0].0);
        self.select.move_to.set_sensitive(any && one_account);
        self.select.move_to.set_tooltip_text(Some(if one_account {
            "Move to Folder"
        } else {
            "Select messages from one account to move them"
        }));
    }

    /// What an action applies to: whatever is ticked, or else the open conversation.
    pub fn chosen(&self) -> Vec<Key> {
        self.list
            .ticked()
            .unwrap_or_else(|| self.open.borrow().iter().cloned().collect())
    }

    pub fn move_chosen(self: &Rc<Self>, target: Target) {
        self.move_threads(&self.chosen(), target);
    }

    /// Marks the ticked conversations read, or whatever is chosen unread.
    pub fn mark_chosen(self: &Rc<Self>, seen: bool) {
        self.mark(&self.chosen(), seen);
    }

    /// Stars conversations, or takes the stars off if they all have one.
    pub fn star(self: &Rc<Self>, chosen: &[Key]) {
        let starred = !self.all_starred(chosen);
        for (account, thread) in chosen {
            let view = self.view_for(account, thread);
            if let Err(e) = self.store.set_starred(account, thread, view, starred) {
                self.alert("Couldn't Change the Star", &e.to_string());
                break;
            }
        }
        self.finish_selecting(chosen);
        self.refresh();
        self.engine.borrow().refresh();
    }

    pub fn all_starred(&self, keys: &[Key]) -> bool {
        let starred = |i: &Item| {
            i.thread.starred && keys.contains(&(i.thread.account.clone(), i.thread.thread.clone()))
        };
        let count = (0..self.list.len()).filter_map(|n| self.list.get(n));
        !keys.is_empty() && count.filter(starred).count() == keys.len()
    }

    pub fn mark(self: &Rc<Self>, chosen: &[Key], seen: bool) {
        let before = self.list.keys();
        for (account, thread) in chosen {
            let view = self.view_for(account, thread);
            if seen {
                self.dismiss_notification(account, thread);
            }
            if let Err(e) = self.store.set_seen(account, thread, view, seen) {
                self.alert("Couldn't Mark the Messages", &e.to_string());
                break;
            }
        }
        let open = self.open.borrow().clone();
        self.finish_selecting(chosen);
        if !seen && open.is_some_and(|o| chosen.contains(&o)) {
            // Opening it is what marked it read.
            self.close_message();
        }
        self.refresh();
        if self.list.selected().is_some() {
            self.list.focus(self.list.selection.selected());
        } else if let Some(at) = before.iter().position(|k| chosen.contains(k)) {
            self.list.focus(at as u32);
        }
        self.engine.borrow().refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chainmail_core::store::View;
    use gtk::glib;
    use std::time::{Duration, Instant};

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn several_can_be_moved_and_undone_together() {
        assert!(
            std::env::var_os("CHAINMAIL_DATA").is_some(),
            "run build-aux/ui-tests.sh, or this would open your real mail"
        );
        let wait = |ms: u64| {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let app = adw::Application::builder()
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let this = crate::window::open(&app, Instant::now(), true).unwrap();
        wait(300);
        let press = |name: &str| {
            let _ = WidgetExt::activate_action(&this.window, name, None);
        };
        let enabled = |name: &str| this.window.lookup_action(name).unwrap().is_enabled();
        let click = |n: u32| this.list.view.emit_by_name::<()>("activate", &[&n]);
        let before: Vec<_> = (0..this.list.len())
            .map(|n| this.list.get(n).unwrap().thread)
            .collect();

        // Clicking ticks and unticks, and opens nothing.
        press("win.select");
        assert!(!enabled("archive"));
        for n in [0, 1, 2, 2] {
            click(n);
        }
        wait(100);
        assert!(this.open.borrow().is_none());
        assert_eq!(this.list_page.title(), "2 Selected");
        assert!(enabled("archive") && enabled("delete"));
        // The first is on Gmail and the second isn't, so there's no folder for both.
        assert_ne!(before[0].account, before[1].account);
        assert!(!this.select.move_to.is_sensitive());

        // Both go at once, and one Undo brings both back.
        press("win.archive");
        assert!(this.list.ticked().is_none());
        assert_eq!(this.list.len() as usize, before.len() - 2);
        let undo = this.undo.borrow().clone().unwrap();
        assert_eq!(undo.title().unwrap(), "2 conversations archived");
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!(this.list.len() as usize, before.len());

        // Read and unread. The tests share their mail, so it ends as it began.
        for (action, unread) in [("win.mark-read", false), ("win.mark-unread", true)] {
            press("win.select");
            click(0);
            click(1);
            press(action);
            for n in 0..2 {
                assert_eq!(this.list.get(n).unwrap().thread.unread, unread);
            }
        }

        // Everything, then nothing. Going elsewhere stops selecting.
        press("win.select");
        press("win.select-all");
        assert_eq!(this.list.ticked().unwrap().len(), before.len());
        press("win.select-all");
        assert_eq!(this.list.ticked().unwrap().len(), 0);
        this.show_view(View::All(Role::Sent));
        assert!(this.list.ticked().is_none());
        assert!(!this.select.toggle.is_active());
        this.window.destroy();
    }
}
