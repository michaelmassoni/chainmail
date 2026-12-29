//! Searching, and moving about with the keyboard.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use chainmail_core::store::{Filter, Folder, Role, Thread, View};
use gtk::glib;

use crate::list::Place;
use crate::window::App;

const ON_SERVER: &str = "Search Older Mail on the Server";

pub struct Search {
    pub bar: gtk::SearchBar,
    entry: gtk::SearchEntry,
    /// Where to look. `None` is everywhere.
    pub within: RefCell<Option<View>>,
    place: gtk::MenuButton,
    unread: gtk::ToggleButton,
    starred: gtk::ToggleButton,
    files: gtk::ToggleButton,
    hidden: gtk::ToggleButton,
    /// Under the results. What's on this computer is found as you type; the rest takes a click.
    pub server: gtk::Button,
}

impl Search {
    pub fn new() -> Self {
        let entry = gtk::SearchEntry::builder()
            .placeholder_text("Search")
            .hexpand(true)
            .build();
        let place = gtk::MenuButton::builder()
            .always_show_arrow(true)
            .tooltip_text("Where to search")
            .css_classes(["filter"])
            .build();
        let toggle = |label: &str, tip: &str| {
            gtk::ToggleButton::builder()
                .label(label)
                .tooltip_text(tip)
                .css_classes(["filter"])
                .build()
        };
        let unread = toggle("Unread", "Only unread messages");
        let starred = toggle("Starred", "Only starred messages");
        let files = toggle("Attachments", "Only messages with attachments");
        let hidden = toggle("Spam & Trash", "Search Spam and Trash too");
        let filters = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .build();
        filters.append(&place);
        for filter in [&unread, &starred, &files, &hidden] {
            filters.append(filter);
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.append(&entry);
        content.append(&filters);
        let bar = gtk::SearchBar::builder().child(&content).build();
        bar.connect_entry(&entry);
        let server = gtk::Button::builder()
            .label(ON_SERVER)
            .visible(false)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        Self {
            bar,
            entry,
            within: RefCell::default(),
            place,
            unread,
            starred,
            files,
            hidden,
            server,
        }
    }

    /// What's being searched for. It can be empty if the filters are enough. `None` when not
    /// searching.
    pub fn text(&self) -> Option<String> {
        let text = self.entry.text().trim().to_owned();
        (self.bar.is_search_mode() && (!text.is_empty() || self.filter().is_enough(&text)))
            .then_some(text)
    }

    /// Whether the server could find more: it needs words, or stars to look for.
    pub fn can_ask_server(&self) -> bool {
        self.text()
            .is_some_and(|text| !text.is_empty() || self.starred.is_active())
    }

    fn toggles(&self) -> [&gtk::ToggleButton; 4] {
        [&self.unread, &self.starred, &self.files, &self.hidden]
    }

    pub fn filter(&self) -> Filter {
        Filter {
            within: *self.within.borrow(),
            unread: self.unread.is_active(),
            starred: self.starred.is_active(),
            files: self.files.is_active(),
            hidden: self.hidden.is_active(),
            keep: None,
        }
    }
}

impl App {
    pub fn connect_search(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.search.entry.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade()
                && this.search.bar.is_search_mode()
            {
                this.show_results();
            }
        });
        let weak = Rc::downgrade(self);
        self.search
            .bar
            .connect_search_mode_enabled_notify(move |bar| {
                if let Some(this) = weak.upgrade() {
                    if bar.is_search_mode() {
                        // All Inboxes is where you start, so it's no choice of a place.
                        let view = this.view.get();
                        let here = (view != View::All(Role::Inbox)).then_some(view);
                        this.search_within(here);
                        this.search.entry.grab_focus();
                    } else {
                        for filter in this.search.toggles() {
                            filter.set_active(false);
                        }
                        this.show_results();
                    }
                }
            });
        let weak = Rc::downgrade(self);
        self.search.entry.connect_activate(move |_| {
            if let Some(this) = weak.upgrade()
                && this.list.len() > 0
            {
                this.list.selection.set_selected(0);
                this.list.view.grab_focus();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.place.set_create_popup_func(move |button| {
            if let Some(this) = weak.upgrade() {
                button.set_popover(Some(&this.place_picker()));
            }
        });
        for filter in self.search.toggles() {
            let weak = Rc::downgrade(self);
            filter.connect_toggled(move |_| {
                if let Some(this) = weak.upgrade()
                    && this.search.bar.is_search_mode()
                {
                    this.show_results();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.search.server.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.search_server();
            }
        });
    }

    /// Chooses where to search: one folder, or everywhere.
    pub fn search_within(self: &Rc<Self>, view: Option<View>) {
        self.search.within.replace(view);
        let folders = self.folders().into_iter().flat_map(|(_, f)| f);
        let folder = folders
            .into_iter()
            .find(|f| view == Some(View::Folder(f.id)));
        let title = match (view, folder) {
            (None, _) => "Everywhere".to_owned(),
            (_, Some(folder)) => folder.title,
            (Some(view), None) => crate::sidebar::title(view).to_owned(),
        };
        let label = gtk::Label::builder()
            .label(title)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(16)
            .build();
        self.search.place.set_child(Some(&label));
        // In one folder, there's nothing to leave out.
        self.search.hidden.set_visible(view.is_none());
        self.show_results();
    }

    /// Everywhere, and each folder.
    fn place_picker(self: &Rc<Self>) -> gtk::Popover {
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();
        let mut views = vec![None];
        list.append(&crate::sidebar::row(
            "chainmail-search-symbolic",
            "Everywhere",
            0,
        ));
        let accounts = self.folders();
        let colours = self.colours();
        for (n, (address, folders)) in accounts.iter().enumerate() {
            if accounts.len() > 1 {
                let heading = crate::sidebar::heading(address, colours[n]);
                heading.set_activatable(false);
                list.append(&heading);
                views.push(None);
            }
            for f in folders {
                let icon = crate::sidebar::icon(f.role);
                list.append(&crate::sidebar::row(icon, &f.title, f.depth));
                views.push(Some(View::Folder(f.id)));
            }
        }
        let popover = crate::actions::list_popover(&list);
        let (weak, closing) = (Rc::downgrade(self), popover.downgrade());
        list.connect_row_activated(move |_, row| {
            if let Some(popover) = closing.upgrade() {
                popover.popdown();
            }
            if let (Some(this), Some(view)) = (weak.upgrade(), views.get(row.index() as usize)) {
                this.search_within(*view);
            }
        });
        popover
    }

    fn show_results(self: &Rc<Self>) {
        self.search.server.set_label(ON_SERVER);
        self.search.server.set_sensitive(true);
        self.refresh();
        self.list.scroll_to(0);
    }

    pub fn start_search(self: &Rc<Self>) {
        self.panes.set_show_content(false);
        self.search.bar.set_search_mode(true);
        self.search.entry.grab_focus();
        self.search.entry.select_region(0, -1);
    }

    /// For tests and screenshots.
    pub fn search_for(self: &Rc<Self>, text: &str) {
        self.start_search();
        self.search.entry.set_text(text);
    }

    fn search_server(self: &Rc<Self>) {
        let Some(text) = self.search.text() else {
            return;
        };
        self.search.server.set_label("Searching…");
        self.search.server.set_sensitive(false);
        let filter = self.search.filter();
        let mut accounts = self.accounts.borrow().clone();
        // Only accounts with a folder to look in.
        accounts.retain(|a| {
            let folders = self.store.folders(&a.id()).unwrap_or_default();
            filter
                .within
                .is_none_or(|w| folders.iter().any(|f| w.includes(f)))
        });
        let tasks: Vec<_> = accounts
            .iter()
            .map(|a| self.engine.borrow().search(a, text.clone(), filter.clone()))
            .collect();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let (mut found, mut problem) = (0, None);
            for (task, account) in tasks.into_iter().zip(&accounts) {
                match task.await {
                    Ok(Ok(n)) => found += n,
                    Ok(Err(e)) => {
                        problem = Some(format!("Couldn't search {}: {e}", account.address))
                    }
                    Err(e) => problem = Some(e.to_string()),
                }
            }
            if let Some(problem) = &problem {
                this.say(problem);
            }
            // By now it may be about something else.
            if this.search.text() != Some(text) || this.search.filter() != filter {
                return;
            }
            this.refresh();
            this.search
                .server
                .set_sensitive(problem.is_some() || found > 0);
            this.search
                .server
                .set_label(if problem.is_some() || found > 0 {
                    ON_SERVER
                } else {
                    "Nothing More Found"
                });
        });
    }

    /// The view that actions on a conversation apply to. Search results come from many folders,
    /// so for them it's the one that conversation is in.
    pub fn view_for(&self, account: &str, thread: &str) -> View {
        match self.search.text() {
            None => self.view.get(),
            Some(_) => (0..self.list.len())
                .filter_map(|n| self.list.get(n))
                .find(|i| i.thread.account == account && i.thread.thread == thread)
                .and_then(|i| i.place)
                .map_or(self.view.get(), |place| place.view),
        }
    }

    /// Everything that matches a search, with where it is.
    pub fn results(&self, text: &str) -> Vec<(Thread, Place)> {
        let folders: Vec<Folder> = self.folders().into_iter().flat_map(|(_, f)| f).collect();
        let mut filter = self.search.filter();
        filter.keep = self.open.borrow().clone();
        let found = self.store.search(text, &filter).unwrap_or_default();
        let mut results: Vec<(Thread, Place)> = found
            .into_iter()
            .filter_map(|(thread, id)| {
                let folder = folders.iter().find(|f| f.id == id)?;
                let place = Place {
                    view: View::Folder(id),
                    title: folder.title.clone(),
                    icon: crate::sidebar::icon(folder.role),
                };
                Some((thread, place))
            })
            .collect();
        let unsent = self.store.search_unsent(text, &filter).unwrap_or_default();
        results.extend(unsent.iter().map(|message| {
            let place = Place {
                view: View::Unsent,
                title: "Unsent".into(),
                icon: crate::sidebar::icon(Role::Drafts),
            };
            (crate::window::unsent_row(message), place)
        }));
        results.sort_by_key(|(thread, _)| std::cmp::Reverse(thread.date));
        results
    }

    /// Goes to a conversation, wherever it is.
    pub fn open_thread(self: &Rc<Self>, account: &str, thread: &str) {
        let Ok(Some(home)) = self.store.home(account, thread) else {
            return self.say("That message is no longer here");
        };
        let accounts = self.accounts.borrow().len();
        let combined = home.role == Role::Inbox
            && self
                .preferences
                .borrow()
                .combined(accounts)
                .contains(&Role::Inbox);
        self.show_view(if combined {
            View::All(Role::Inbox)
        } else {
            View::Folder(home.id)
        });
        self.list.select(account, thread);
        let position = self.list.selection.selected();
        if position != gtk::INVALID_LIST_POSITION {
            self.list.scroll_to(position);
        }
    }

    /// Opens the next conversation, or with -1 the one before.
    fn step(self: &Rc<Self>, by: i64) {
        let last = i64::from(self.list.len()) - 1;
        if last < 0 {
            return;
        }
        let to = match self.list.selection.selected() {
            gtk::INVALID_LIST_POSITION => 0,
            now => (i64::from(now) + by).clamp(0, last),
        } as u32;
        self.list.selection.set_selected(to);
        self.list.scroll_to(to);
    }

    /// Single keys. They're tried last, after whatever has the focus, so typing still works.
    pub fn connect_keys(self: &Rc<Self>) {
        let keys = gtk::ShortcutController::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
        for (_, list) in KEYS {
            for (trigger, _, what) in *list {
                let Key::Do(run) = what else { continue };
                let weak = Rc::downgrade(self);
                let action = gtk::CallbackAction::new(move |_, _| {
                    let Some(this) = weak.upgrade() else {
                        return glib::Propagation::Proceed;
                    };
                    // Not from inside a dialog or menu on top of the mail.
                    let on_top = this.window.visible_dialog().is_some()
                        || gtk::prelude::GtkWindowExt::focus(&this.window).is_some_and(|f| {
                            f.native().as_ref() != Some(this.window.upcast_ref::<gtk::Native>())
                        });
                    if on_top {
                        return glib::Propagation::Proceed;
                    }
                    run(&this);
                    glib::Propagation::Stop
                });
                keys.add_shortcut(gtk::Shortcut::new(
                    gtk::ShortcutTrigger::parse_string(trigger),
                    Some(action),
                ));
            }
        }
        self.window.add_controller(keys);
    }

    pub fn show_shortcuts(self: &Rc<Self>) {
        let dialog = adw::ShortcutsDialog::new();
        for (title, list) in KEYS {
            let section = adw::ShortcutsSection::new(Some(title));
            for (keys, what, _) in *list {
                section.add(adw::ShortcutsItem::new(what, keys));
            }
            dialog.add(section);
        }
        dialog.present(Some(&self.window));
    }
}

#[derive(Clone, Copy)]
enum Key {
    Do(fn(&Rc<App>)),
    /// Handled elsewhere, and only listed here.
    Elsewhere,
}

macro_rules! action {
    ($name:literal) => {
        Key::Do(|this| {
            // Fails when it makes no sense here, such as archiving from the archive.
            let _ = WidgetExt::activate_action(&this.window, $name, None);
        })
    };
}

type Keys = &'static [(&'static str, &'static str, Key)];

const KEYS: &[(&str, Keys)] = &[
    (
        "Messages",
        &[
            ("j", "Next conversation", Key::Do(|this| this.step(1))),
            ("k", "Previous conversation", Key::Do(|this| this.step(-1))),
            ("r", "Reply", action!("win.reply")),
            ("a", "Reply all", action!("win.reply-all")),
            ("f", "Forward", action!("win.forward")),
            ("e", "Archive", action!("win.archive")),
            ("Delete", "Delete", action!("win.delete")),
            ("exclam", "Mark as spam", action!("win.spam")),
            ("u", "Mark as unread", action!("win.mark-unread")),
            ("s", "Star, or remove the star", action!("win.star")),
            ("Menu", "Show the menu", Key::Elsewhere),
            ("x", "Start or stop selecting", action!("win.select")),
            (
                "Escape",
                "Stop selecting",
                Key::Do(|this| this.stop_selecting()),
            ),
        ],
    ),
    (
        "Writing",
        &[
            ("<Control>n", "New message", Key::Elsewhere),
            ("<Control>Return", "Send", Key::Elsewhere),
        ],
    ),
    (
        "Chainmail",
        &[
            ("slash", "Search", action!("win.search")),
            ("<Control>f", "Search", Key::Elsewhere),
            ("<Control>r", "Check for mail", Key::Elsewhere),
            ("F9", "Show or hide the sidebar", Key::Elsewhere),
            ("<Control>w", "Close the window", Key::Elsewhere),
            ("<Control>q", "Quit", Key::Elsewhere),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn searching_acts_on_the_folder_each_result_is_in() {
        assert!(
            std::env::var_os("CHAINMAIL_DATA").is_some(),
            "run build-aux/ui-tests.sh, or this would open your real mail"
        );
        for (_, list) in KEYS {
            for (keys, what, _) in *list {
                assert!(gtk::ShortcutTrigger::parse_string(keys).is_some(), "{what}");
            }
        }
        let wait = |ms: u64| {
            let end = std::time::Instant::now() + Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let app = adw::Application::builder()
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let this = crate::window::open(&app, std::time::Instant::now(), true).unwrap();
        wait(300);
        let total = this.list.len();

        this.search_for("agree marcus");
        wait(400);
        assert_eq!(this.list.len(), 1);
        this.list.selection.set_selected(0);
        wait(200);
        let (account, thread) = this.open.borrow().clone().unwrap();
        let home = this.store.home(&account, &thread).unwrap().unwrap();
        assert_eq!(home.role, Role::Inbox);
        assert_eq!(this.view_for(&account, &thread), View::Folder(home.id));
        assert!(this.window.lookup_action("archive").unwrap().is_enabled());
        // Each result says where it is, and that follows when it moves.
        let place = || this.list.get(0).unwrap().place.unwrap().title;
        assert_eq!(place(), "Inbox");
        WidgetExt::activate_action(&this.window, "win.archive", None).unwrap();
        this.store.undo().unwrap();
        this.settle();
        let draft = chainmail_core::compose::Draft {
            subject: "Agreeable plan for Marcus".into(),
            ..Default::default()
        };
        let (id, _) = this.store.save_draft(None, &account, &draft).unwrap();
        this.refresh();
        assert_eq!(this.list.len(), 2);
        assert_eq!(place(), "Unsent");
        this.list.selection.set_selected(0);
        wait(200);
        assert_eq!(this.composers.borrow()[0].id.get(), Some(id));
        let composer = this.composers.borrow()[0].clone();
        composer.window.close(); // nothing was changed, so it doesn't ask
        assert!(this.composers.borrow().is_empty());
        this.store.discard(id).unwrap();

        // Filters. Spam and trash only when asked for.
        let count = |text: &str| {
            this.search_for(text);
            wait(400);
            this.list.len()
        };
        let shown = count("seed");
        this.search.hidden.set_active(true);
        assert_eq!(this.list.len(), shown + 2);
        this.search.hidden.set_active(false);
        this.search_within(Some(View::All(Role::Trash)));
        assert_eq!(this.list.len(), 1);
        assert!(!this.search.hidden.is_visible());
        this.search_within(None);
        assert_eq!(this.list.len(), shown);
        assert_eq!(count(""), total);
        this.search.files.set_active(true); // enough without any words
        assert_eq!(this.list.len(), 1);
        this.search.files.set_active(false);
        // Reading an unread one doesn't take it away.
        this.search.unread.set_active(true);
        let unread = this.list.len();
        this.list.selection.set_selected(unread - 1);
        wait(300);
        assert_eq!(this.list.len(), unread);
        assert!(this.open.borrow().is_some());
        WidgetExt::activate_action(&this.window, "win.mark-unread", None).unwrap();
        this.search.bar.set_search_mode(false);
        // From a folder, it starts with that folder.
        let trash = this.folders()[1]
            .1
            .iter()
            .find(|f| f.role == Role::Trash)
            .cloned();
        let trash = View::Folder(trash.unwrap().id);
        this.show_view(trash);
        assert_eq!(count("seed"), 1);
        assert_eq!(*this.search.within.borrow(), Some(trash));
        this.show_view(View::All(Role::Inbox));
        assert_eq!(count("nothing-like-this"), 0);
        assert!(this.search.within.borrow().is_none());
        // Leaving brings the folder back as it was.
        this.search.bar.set_search_mode(false);
        wait(100);
        assert_eq!(this.list.len(), total);

        // Emptying spam takes everything in it, and can be undone.
        let spam = this.folders()[1]
            .1
            .iter()
            .find(|f| f.role == Role::Junk)
            .cloned();
        this.show_view(View::Folder(spam.unwrap().id));
        assert!(this.empty_spam.is_visible());
        assert_eq!(this.list.len(), 1);
        this.empty_spam.emit_clicked();
        assert_eq!(this.list.len(), 0);
        assert!(!this.empty_spam.is_visible());
        let undo = this.undo.borrow().clone().unwrap();
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!(this.list.len(), 1);

        // From a notification, with a search still open.
        this.search_for("nothing-like-this");
        this.open_thread(&account, &thread);
        wait(100);
        assert_eq!(this.list.selected().unwrap().thread, thread);
        assert!(this.search.text().is_none());
        this.step(1);
        assert_ne!(this.list.selected().unwrap().thread, thread);
        this.step(-1);
        assert_eq!(this.list.selected().unwrap().thread, thread);
        WidgetExt::activate_action(&this.window, "win.mark-unread", None).unwrap();

        // Closing only hides it when it's to keep running, and quitting always ends it.
        this.stay(true);
        this.window.close();
        assert!(!this.window.is_visible());
        this.window.present();
        assert!(this.window.is_visible());
        this.quit();
        wait(200);
        assert!(app.windows().is_empty());
    }
}
