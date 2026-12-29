//! The menu for right-clicking a conversation. It acts on that one without opening it, or on
//! everything ticked if it's one of those.

use std::rc::Rc;

use adw::prelude::*;
use chainmail_core::store::{Folder, Role, Target, View};
use gtk::{gdk, gio, glib};

use crate::actions::Answer;
use crate::list::Key;
use crate::window::App;

impl App {
    pub fn connect_menu(self: &Rc<Self>) {
        self.menu.set_parent(&self.list_stack);
        let menu = self.menu.clone();
        self.window.connect_destroy(move |_| menu.unparent());
        let weak = Rc::downgrade(self);
        self.menu.connect_closed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.list.point_out(None);
            }
        });

        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |click, _, x, y| {
            if let Some(this) = weak.upgrade()
                && let Some(key) = this.list.at(x, y)
            {
                click.set_state(gtk::EventSequenceState::Claimed);
                this.open_menu(&key, x, y);
            }
        });
        self.list.view.add_controller(click);

        let keys = gtk::ShortcutController::new();
        let weak = Rc::downgrade(self);
        let action = gtk::CallbackAction::new(move |_, _| {
            if let Some(this) = weak.upgrade()
                && let Some(key) = this.list.focused()
                && let Some((x, y)) = this.list.middle(&key)
            {
                this.open_menu(&key, x, y);
            }
            glib::Propagation::Stop
        });
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Menu|<Shift>F10"),
            Some(action),
        ));
        self.list.view.add_controller(keys);
    }

    /// Opens the menu for a conversation, at a point in the list.
    pub fn open_menu(self: &Rc<Self>, key: &Key, x: f64, y: f64) {
        // Drafts open in a window of their own, which has what they need.
        if self.view_for(&key.0, &key.1) == View::Unsent {
            return;
        }
        let ticked = self.list.ticked().filter(|t| t.contains(key));
        let keys = Rc::new(ticked.unwrap_or_else(|| vec![key.clone()]));
        self.list_stack
            .insert_action_group("message", Some(&self.menu_actions(&keys)));
        // One that's still showing would keep its old size.
        self.menu.popdown();
        self.menu.set_menu_model(Some(&self.menu_model(&keys)));
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        if let Some(at) = self.list.view.compute_point(&self.list_stack, &point) {
            let at = gdk::Rectangle::new(at.x() as i32, at.y() as i32, 1, 1);
            self.menu.set_pointing_to(Some(&at));
        }
        self.list.point_out(Some(&keys));
        // GTK adds the lines between sections a moment later. Any sooner and it would be too short.
        let menu = self.menu.clone();
        glib::idle_add_local_once(move || menu.popup());
    }

    fn menu_actions(self: &Rc<Self>, keys: &Rc<Vec<Key>>) -> gio::SimpleActionGroup {
        let actions = gio::SimpleActionGroup::new();
        let add = |name: &str, run: fn(&Rc<Self>, &[Key])| {
            let action = gio::SimpleAction::new(name, None);
            let (weak, keys) = (Rc::downgrade(self), keys.clone());
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    run(&this, &keys);
                }
            });
            actions.add_action(&action);
        };
        add("reply", |this, keys| this.answer_to(keys, Answer::Reply));
        add("reply-all", |this, keys| {
            this.answer_to(keys, Answer::ReplyAll)
        });
        add("forward", |this, keys| {
            this.answer_to(keys, Answer::Forward)
        });
        add("mark-read", |this, keys| this.mark(keys, true));
        add("mark-unread", |this, keys| this.mark(keys, false));
        add("star", |this, keys| this.star(keys));
        add("archive", |this, keys| {
            this.move_threads(keys, Target::Archive)
        });
        add("delete", |this, keys| {
            this.move_threads(keys, Target::Trash)
        });
        add("spam", |this, keys| this.move_threads(keys, Target::Spam));
        add("not-spam", |this, keys| {
            this.move_threads(keys, Target::Inbox)
        });
        add("new-folder", |this, keys| {
            this.new_folder(None, None, keys.to_vec())
        });
        add("save", |this, keys| {
            if let Some((_, id, _)) = this.newest(keys) {
                this.save_as(id);
            }
        });
        let action = gio::SimpleAction::new("move", Some(glib::VariantTy::INT64));
        let (weak, keys) = (Rc::downgrade(self), keys.clone());
        action.connect_activate(move |_, folder| {
            if let (Some(this), Some(id)) = (weak.upgrade(), folder.and_then(|f| f.get())) {
                this.move_threads(&keys, Target::Folder(id));
            }
        });
        actions.add_action(&action);
        actions
    }

    fn menu_model(&self, keys: &[Key]) -> gio::Menu {
        let menu = gio::Menu::new();
        let section = |items: &[(&str, &str, bool)]| {
            let section = gio::Menu::new();
            for (label, action, _) in items.iter().filter(|(_, _, wanted)| *wanted) {
                section.append(Some(label), Some(&format!("message.{action}")));
            }
            section
        };
        // An empty one would still leave a line.
        let add = |section: gio::Menu| {
            if section.n_items() > 0 {
                menu.append_section(None, &section);
            }
        };
        let one = keys.len() == 1;
        add(section(&[
            ("Reply", "reply", one),
            ("Reply All", "reply-all", one),
            ("Forward", "forward", one),
        ]));
        let unread: Vec<bool> = (0..self.list.len())
            .filter_map(|n| self.list.get(n))
            .filter(|i| keys.contains(&(i.thread.account.clone(), i.thread.thread.clone())))
            .map(|i| i.thread.unread)
            .collect();
        let roles = self.roles(keys);
        let starred = self.all_starred(keys);
        add(section(&[
            ("Mark as Read", "mark-read", unread.contains(&true)),
            ("Mark as Unread", "mark-unread", unread.contains(&false)),
            ("Star", "star", !starred),
            ("Remove Star", "star", starred),
        ]));
        let folders = gio::Menu::new();
        for f in self.destinations(keys) {
            let label = format!("{}{}", "\u{2003}".repeat(f.depth as usize), f.title);
            // Otherwise an underscore would be taken for a keyboard hint.
            let item = gio::MenuItem::new(Some(&label.replace('_', "__")), None);
            item.set_action_and_target_value(Some("message.move"), Some(&f.id.to_variant()));
            folders.append_item(&item);
        }
        let moving = section(&[("Archive", "archive", roles.iter().all(|r| r.can_archive()))]);
        if self.same_account(keys) {
            let last = gio::Menu::new();
            last.append(Some("New Folder…"), Some("message.new-folder"));
            folders.append_section(None, &last);
            moving.append_submenu(Some("Move to Folder"), &folders);
        }
        for (label, action, wanted) in [
            (
                "Mark as Spam",
                "spam",
                Role::can_be_spam as fn(Role) -> bool,
            ),
            ("Not Spam", "not-spam", |r| r == Role::Junk),
        ] {
            if roles.iter().all(|r| wanted(*r)) {
                moving.append(Some(label), Some(&format!("message.{action}")));
            }
        }
        if roles.iter().all(|r| r.can_delete()) {
            moving.append(Some("Delete"), Some("message.delete"));
        }
        add(moving);
        add(section(&[("Save as File…", "save", one)]));
        menu
    }

    pub fn same_account(&self, keys: &[Key]) -> bool {
        let first = keys.first();
        first.is_some_and(|(account, _)| keys.iter().all(|(a, _)| a == account))
    }

    /// Where these conversations could be moved. Nowhere if they're from different accounts.
    pub fn destinations(&self, keys: &[Key]) -> Vec<Folder> {
        if !self.same_account(keys) {
            return Vec::new();
        }
        let account = &keys[0].0;
        let views: Vec<View> = keys.iter().map(|(a, t)| self.view_for(a, t)).collect();
        let mut folders = self.store.folders(account).unwrap_or_default();
        folders.retain(|f| !views.iter().all(|v| v.includes(f)) && f.role.takes_mail());
        folders
    }

    /// What kind of folder each of these conversations is in.
    pub fn roles(&self, keys: &[Key]) -> Vec<Role> {
        let folders = self.folders();
        let all: Vec<_> = folders.iter().flat_map(|(_, f)| f).collect();
        let role = |(account, thread): &Key| match self.view_for(account, thread) {
            View::All(role) => role,
            view => all
                .iter()
                .find(|f| view.includes(f))
                .map_or(Role::Other, |f| f.role),
        };
        keys.iter().map(role).collect()
    }

    /// The message an answer is to, as `(account, message, date)`: the one being read if the
    /// conversation is open, or else its newest.
    fn newest(&self, keys: &[Key]) -> Option<(String, i64, i64)> {
        let (account, thread) = keys.first()?;
        let list = self
            .store
            .thread(account, thread, self.view_for(account, thread))
            .ok()?;
        let open = self.open.borrow().as_ref() == keys.first();
        let reading = self.reader.current.get().filter(|_| open);
        let message = list
            .iter()
            .find(|m| Some(m.id) == reading)
            .or(list.last())?;
        Some((account.clone(), message.id, message.date))
    }

    fn answer_to(self: &Rc<Self>, keys: &[Key], kind: Answer) {
        if let Some((account, id, date)) = self.newest(keys) {
            self.answer_message(&account, id, Some(date), kind);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait(ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn open() -> Rc<App> {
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
        this
    }

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn the_list_stays_where_you_are() {
        let this = open();
        let keys = this.list.keys();
        let before = this.list.get(4).unwrap().thread.unread;
        this.store
            .set_seen(&keys[4].0, &keys[4].1, this.view.get(), false)
            .unwrap();
        this.refresh();
        wait(100);
        assert!(this.list.said(&keys[4]).unwrap().starts_with("Unread"));

        // Coming to an unread one marks it read, which mustn't lose your place.
        this.list.selection.set_selected(4);
        this.list.focus(4);
        wait(400);
        assert!(!this.list.get(4).unwrap().thread.unread);
        assert_eq!(this.list.focused().as_ref(), Some(&keys[4]));
        assert_eq!(this.list.selection.selected(), 4);

        let said = this.list.said(&keys[4]).unwrap();
        assert!(
            !said.starts_with("Unread") && said.contains(&this.list.get(4).unwrap().thread.subject)
        );

        // Nor does mail arriving around it, even in conversations that are already listed.
        let mut items: Vec<_> = (0..this.list.len())
            .map(|n| this.list.get(n).unwrap())
            .collect();
        let mut answered = items.remove(8);
        answered.thread.unread = !answered.thread.unread;
        items.insert(0, answered);
        items.remove(2);
        this.list.set(items.clone());
        wait(100);
        assert_eq!(this.list.focused().as_ref(), Some(&keys[4]));
        assert_eq!(this.list.selected().unwrap().thread, keys[4].1);
        let now: Vec<_> = (0..this.list.len())
            .map(|n| this.list.get(n).unwrap())
            .collect();
        assert_eq!(now, items);
        let _ = this
            .store
            .set_seen(&keys[4].0, &keys[4].1, this.view.get(), !before);
        this.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn the_menu_acts_on_what_was_clicked() {
        let this = open();
        let keys = this.list.keys();
        let popup = |n: usize| {
            wait(100); // for the list to be drawn after the last change
            let (x, y) = this.list.middle(&keys[n]).unwrap();
            assert_eq!(this.list.at(x, y).as_ref(), Some(&keys[n]));
            this.open_menu(&keys[n], x, y);
            wait(100);
            assert!(this.menu.is_visible());
            let (_, needed, ..) = this.menu.measure(gtk::Orientation::Vertical, -1);
            assert!(this.menu.height() >= needed, "nothing is cut off");
        };
        let press = |name: &str| {
            this.menu
                .activate_action(&format!("message.{name}"), None)
                .unwrap();
            this.menu.popdown();
        };
        let unread = |n: u32| this.list.get(n).unwrap().thread.unread;

        // Another one is open, and stays so.
        this.list.selection.set_selected(3);
        wait(200);
        let was = unread(1);
        popup(1);
        press("mark-unread");
        assert!(unread(1));
        popup(1);
        press("mark-read");
        assert!(!unread(1));
        assert_eq!(this.open.borrow().as_ref(), Some(&keys[3]));

        // A star goes on and off without moving anything, also on what's being read.
        let starred = |n: u32| this.list.get(n).unwrap().thread.starred;
        for on in [true, false] {
            popup(1);
            press("star");
            assert_eq!(starred(1), on);
            WidgetExt::activate_action(&this.window, "win.star", None).unwrap();
            assert_eq!((starred(3), this.reader.is_starred()), (on, on));
        }
        assert_eq!(this.list.keys(), keys);

        popup(1);
        press("reply");
        wait(100);
        let composer = this.composers.borrow().iter().next().cloned().unwrap();
        let to = this.list.get(1).unwrap().thread.from_name;
        assert!(composer.current().to.contains(&to), "{to}");
        composer.window.close();
        wait(100);
        assert!(this.composers.borrow().is_empty());
        assert!(this.store.unsent().unwrap().is_empty());

        popup(1);
        press("delete");
        assert!(!this.list.keys().contains(&keys[1]));
        assert_eq!(this.open.borrow().as_ref(), Some(&keys[3]));
        let undo = this.undo.borrow().clone().unwrap();
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!(this.list.keys(), keys);

        // To a folder of its own account.
        let folder = this.destinations(&keys[1..2]).pop().unwrap();
        assert_eq!(folder.account, keys[1].0);
        let held = |this: &App| this.store.threads(View::Folder(folder.id)).unwrap().len();
        let there = held(&this);
        popup(1);
        this.menu
            .activate_action("message.move", Some(&folder.id.to_variant()))
            .unwrap();
        this.menu.popdown();
        let undo = this.undo.borrow().clone().unwrap();
        assert_eq!(
            undo.title().unwrap(),
            format!("Moved to {}", folder.title).as_str()
        );
        assert!(!this.list.keys().contains(&keys[1]));
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!((this.list.keys(), held(&this)), (keys.clone(), there));

        // To Spam, and back out of it. The second one opens over the first.
        popup(3);
        popup(1);
        press("spam");
        let undo = this.undo.borrow().clone().unwrap();
        assert_eq!(undo.title().unwrap(), "Marked as spam");
        assert!(!this.list.keys().contains(&keys[1]));
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!(this.list.keys(), keys);
        let folders = this.folders().remove(1).1;
        let spam = folders.iter().find(|f| f.role == Role::Junk).unwrap();
        let spam = View::Folder(spam.id);
        this.show_view(spam);
        let junk = this.list.keys().remove(0);
        wait(100);
        let (x, y) = this.list.middle(&junk).unwrap();
        this.open_menu(&junk, x, y);
        wait(100);
        press("not-spam");
        assert_eq!(this.list.len(), 0);
        let undo = this.undo.borrow().clone().unwrap();
        assert_eq!(undo.title().unwrap(), "Moved to Inbox");
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        this.show_view(View::All(Role::Inbox));

        // On one of the ticked ones it means all of them, and otherwise only itself.
        this.toggle_selecting();
        this.list.tick(0);
        this.list.tick(2);
        popup(2);
        press("delete");
        assert_eq!(this.list.len() as usize, keys.len() - 2);
        assert!(this.list.ticked().is_none());
        let undo = this.undo.borrow().clone().unwrap();
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        this.toggle_selecting();
        this.list.tick(0);
        popup(5);
        press("delete");
        assert_eq!(this.list.ticked().unwrap(), [keys[0].clone()]);
        let undo = this.undo.borrow().clone().unwrap();
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!(this.list.keys(), keys);
        this.stop_selecting();
        this.mark(&keys[1..2], !was);
        this.window.destroy();
    }
}
