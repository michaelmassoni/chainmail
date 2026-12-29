//! The main window: a hideable sidebar, then the message list beside the open message.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use chainmail_core::Result;
use chainmail_core::accounts::{Account, Paths};
use chainmail_core::engine::{Engine, Event, Status};
use chainmail_core::store::{Folder, Outgoing, OutgoingState, Role, Store, Target, Thread, View};
use gtk::{gio, glib, gsk};

use crate::actions::Answer;
use crate::background;
use crate::compose::Composer;
use crate::former;
use crate::list::{Item, List, Place};
use crate::preferences::{self, Shared};
use crate::reader::Reader;
use crate::search::Search;
use crate::select::Select;
use crate::setup;
use crate::sidebar::{self, Choice, Sidebar};

pub struct App {
    pub window: adw::ApplicationWindow,
    pub engine: RefCell<Engine>,
    pub accounts: RefCell<Vec<Account>>,
    pub preferences: Shared,
    /// Windows for writing that are open.
    pub composers: RefCell<Vec<Rc<Composer>>>,
    /// Whether closing the window may leave Chainmail running. Not for demo mail.
    pub stays: Cell<bool>,
    pub quitting: Cell<bool>,
    /// Whether the desktop reads the text of notifications as markup.
    pub notes_have_markup: Cell<bool>,
    /// Closing was put off to ask about a draft, and goes on once that's answered.
    pub leaving: Cell<bool>,
    pub search: Search,
    pub select: Select,
    pub empty_spam: gtk::Button,
    pub menu: gtk::PopoverMenu,
    /// Spam folders with older mail on the server, to empty when that can't be undone any more.
    pub emptying: RefCell<Vec<(String, i64)>>,
    /// Demo data (`CHAINMAIL_DATA`) never touches the network or the keyring.
    pub demo: bool,
    /// The interface's own read connection, separate from the engine's.
    pub store: Rc<Store>,
    pub view: Cell<View>,
    status: RefCell<BTreeMap<String, Status>>,
    refresh_due: Cell<bool>,
    /// Set while the list is being rebuilt, when selection changes aren't the user's doing.
    updating: Cell<bool>,
    /// The open conversation, as `(account, thread)`.
    pub open: RefCell<Option<(String, String)>>,
    outer: adw::OverlaySplitView,
    pub panes: adw::NavigationSplitView,
    pub toasts: adw::ToastOverlay,
    /// The message offering to undo the last move.
    pub undo: RefCell<Option<adw::Toast>>,
    pub list_page: adw::NavigationPage,
    pub list_stack: gtk::Stack,
    empty: adw::StatusPage,
    banner: adw::Banner,
    spinner: adw::Spinner,
    sidebar: Sidebar,
    pub list: List,
    pub reader: Rc<Reader>,
}

/// `present` is false when starting quietly at login.
pub fn open(app: &adw::Application, started: Instant, present: bool) -> Result<Rc<App>> {
    let demo = std::env::var_os("CHAINMAIL_DATA");
    let paths = match &demo {
        Some(dir) => Paths::new(Path::new(dir).join("config"), Path::new(dir).join("data"))?,
        None => {
            let config = glib::user_config_dir().join("chainmail");
            let data = glib::user_data_dir().join("chainmail");
            former::bring_over(&config, &data)?;
            Paths::new(config, data)?
        }
    };
    let accounts = paths.load_accounts()?;
    let preferences: Shared = Rc::new(RefCell::new(paths.load_preferences()));
    let (engine, mut events) = Engine::new(paths.clone())?;
    let engine = engine.with_days(preferences.borrow().days);
    let store = Rc::new(Store::open(&paths.database())?);

    let this = Rc::new_cyclic(|weak: &std::rc::Weak<App>| {
        let chosen = weak.clone();
        let sidebar = Sidebar::new(
            paths.load_collapsed(),
            move |choice| {
                let Some(this) = chosen.upgrade() else { return };
                match choice {
                    Choice::Show(view) => this.show_view(view),
                    Choice::NewFolder { account, inside } => {
                        this.new_folder(Some(account), inside, Vec::new());
                    }
                    Choice::Rename(id) => this.rename_folder(id),
                    Choice::MoveFolder(id) => this.move_folder(id),
                    Choice::Drop(dragged, id) => {
                        // Dropped on the folder it's already in: nothing to do.
                        if this.view_for(&dragged.account, &dragged.thread) != View::Folder(id) {
                            this.move_threads(
                                &[(dragged.account, dragged.thread)],
                                Target::Folder(id),
                            );
                        }
                    }
                }
            },
            // If this can't be saved, the account is simply shown again next time.
            move |collapsed| drop(paths.save_collapsed(collapsed)),
        );
        build(
            app,
            engine,
            (accounts, preferences),
            store,
            sidebar,
            demo.is_some(),
        )
    });
    this.connect();
    this.refresh();
    if !this.demo {
        // In case Chainmail has moved, for example because it's now installed.
        if background::starts_at_login() {
            let _ = background::start_at_login(true);
        }
        for account in this.accounts.borrow().iter() {
            this.engine.borrow_mut().start(account.clone());
        }
    }
    let weak = Rc::downgrade(&this);
    glib::spawn_future_local(async move {
        while let Some(event) = events.recv().await {
            let Some(this) = weak.upgrade() else { return };
            match event {
                Event::Changed(_) => this.refresh_soon(),
                Event::Loading { .. } => {}
                Event::Problem(why) => {
                    this.say(&why);
                    this.refresh_soon();
                }
                Event::Sent(_) => {
                    this.say("Message sent");
                    this.refresh_soon();
                }
                Event::NewMail(new) => this.announce(&new),
                Event::NotSent(account) => {
                    this.refresh_soon();
                    this.warn("not-sent", "A Message May Not Have Been Sent", &account);
                    this.not_sent();
                }
                Event::Status(account, status) => {
                    if status == Status::SignInNeeded {
                        this.warn("sign-in", "Sign In Again to Get Mail", &account);
                    }
                    this.status.borrow_mut().insert(account, status);
                    this.show_status();
                }
            }
        }
    });

    if let Some((width, height)) = debug_size() {
        this.window.set_default_size(width, height);
    }
    debug_run(&this, started);
    if present {
        this.window.present();
    }
    // The window keeps the app state alive, and lets go of it when it closes.
    let keep = RefCell::new(Some(this.clone()));
    this.window.connect_destroy(move |_| drop(keep.take()));
    Ok(this)
}

fn build(
    app: &adw::Application,
    engine: Engine,
    (accounts, preferences): (Vec<Account>, Shared),
    store: Rc<Store>,
    sidebar: Sidebar,
    demo: bool,
) -> App {
    let menu = gio::Menu::new();
    menu.append(Some("Check for Mail"), Some("win.refresh"));
    let section = gio::Menu::new();
    menu.append(Some("New Folder…"), Some("win.new-folder"));
    section.append(Some("Add Account…"), Some("win.add-account"));
    section.append(Some("Preferences"), Some("win.preferences"));
    menu.append_section(None, &section);
    let section = gio::Menu::new();
    section.append(Some("Keyboard Shortcuts"), Some("win.shortcuts"));
    section.append(Some("About Chainmail"), Some("win.about"));
    section.append(Some("Quit"), Some("app.quit"));
    menu.append_section(None, &section);
    let side_header = adw::HeaderBar::builder()
        .title_widget(&adw::WindowTitle::new("Chainmail", ""))
        .build();
    side_header.pack_end(
        &gtk::MenuButton::builder()
            .icon_name("chainmail-menu-symbolic")
            .tooltip_text("Menu")
            .menu_model(&menu)
            .primary(true)
            .build(),
    );

    let list = List::new();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list.view)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let empty = adw::StatusPage::builder().css_classes(["compact"]).build();
    let list_stack = gtk::Stack::new();
    list_stack.add_named(&empty, Some("empty"));
    list_stack.add_named(&scroll, Some("list"));
    let spinner = adw::Spinner::builder()
        .tooltip_text("Checking for mail")
        .visible(false)
        .build();
    let header = adw::HeaderBar::new();
    header.pack_start(
        &gtk::ToggleButton::builder()
            .icon_name("chainmail-sidebar-symbolic")
            .tooltip_text("Show Sidebar (F9)")
            .action_name("win.toggle-sidebar")
            .build(),
    );
    header.pack_end(
        &gtk::Button::builder()
            .icon_name("chainmail-compose-symbolic")
            .tooltip_text("New Message (Ctrl+N)")
            .action_name("win.compose")
            .action_target(&"".to_variant())
            .build(),
    );
    let select = Select::new();
    header.pack_start(&select.toggle);
    let search = Search::new();
    let toggle = gtk::ToggleButton::builder()
        .icon_name("chainmail-search-symbolic")
        .tooltip_text("Search (Ctrl+F)")
        .build();
    toggle
        .bind_property("active", &search.bar, "search-mode-enabled")
        .bidirectional()
        .build();
    header.pack_end(&toggle);
    header.pack_end(&spinner);
    let banner = adw::Banner::new("");
    let list_view = page(&header, &list_stack);
    list_view.add_top_bar(&search.bar);
    list_view.add_top_bar(&banner);
    list_view.add_bottom_bar(&search.server);
    list_view.add_bottom_bar(&select.bar);
    let empty_spam = gtk::Button::builder()
        .label("Empty Spam")
        .tooltip_text("Move everything here to Trash")
        .visible(false)
        .margin_start(8)
        .margin_end(8)
        .margin_top(8)
        .margin_bottom(8)
        .action_name("win.empty-spam")
        .build();
    list_view.add_bottom_bar(&empty_spam);
    let list_page = adw::NavigationPage::new(&list_view, "All Inboxes");

    let reader = Reader::new(store.clone(), preferences.clone());
    let panes = adw::NavigationSplitView::builder()
        .min_sidebar_width(260.0)
        .max_sidebar_width(420.0)
        .sidebar_width_fraction(0.38)
        .sidebar(&list_page)
        .content(&reader.page)
        .build();
    let outer = adw::OverlaySplitView::builder()
        .min_sidebar_width(180.0)
        .max_sidebar_width(240.0)
        .sidebar(&page(&side_header, &sidebar.widget))
        .content(&panes)
        .build();
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&outer));
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Chainmail")
        .default_width(1100)
        .default_height(720)
        .width_request(360)
        .height_request(300)
        .content(&toasts)
        .build();

    // Medium: the sidebar slides over the mail. Narrow: one pane at a time as well.
    let collapse = |width: f64| {
        let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            width,
            adw::LengthUnit::Sp,
        ));
        breakpoint.add_setter(&outer, "collapsed", Some(&true.to_value()));
        breakpoint
    };
    window.add_breakpoint(collapse(900.0));
    let narrow = collapse(600.0);
    narrow.add_setter(&panes, "collapsed", Some(&true.to_value()));
    reader.save_space(&narrow);
    window.add_breakpoint(narrow);

    App {
        window,
        engine: RefCell::new(engine),
        accounts: RefCell::new(accounts),
        preferences,
        composers: RefCell::default(),
        demo,
        stays: Cell::new(!demo),
        quitting: Cell::default(),
        notes_have_markup: Cell::default(),
        leaving: Cell::default(),
        search,
        select,
        empty_spam,
        menu: gtk::PopoverMenu::builder()
            .has_arrow(false)
            .halign(gtk::Align::Start)
            .build(),
        emptying: RefCell::default(),
        store,
        view: Cell::new(View::All(Role::Inbox)),
        status: RefCell::default(),
        refresh_due: Cell::default(),
        updating: Cell::default(),
        open: RefCell::default(),
        outer,
        panes,
        toasts,
        undo: RefCell::default(),
        list_page,
        list_stack,
        empty,
        banner,
        spinner,
        sidebar,
        list,
        reader,
    }
}

fn page(header: &adw::HeaderBar, body: &impl IsA<gtk::Widget>) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    view.add_top_bar(header);
    view.set_content(Some(body));
    view
}

impl App {
    fn connect(self: &Rc<Self>) {
        self.window.add_action(&gio::PropertyAction::new(
            "toggle-sidebar",
            &self.outer,
            "show-sidebar",
        ));
        let action = |name: &str, run: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    run(&this);
                }
            });
            self.window.add_action(&action);
        };
        action("refresh", |this| this.engine.borrow().refresh());
        action("add-account", |this| setup::open(this, None));
        action("search", App::start_search);
        action("shortcuts", App::show_shortcuts);
        action("about", App::show_about);
        action("quit", App::quit);
        action("quit-now", App::quit_now);
        action("select", App::toggle_selecting);
        action("empty-spam", App::empty_spam);
        action("search-everywhere", |this| this.search_within(None));
        action("select-all", App::select_all);
        action("mark-read", |this| this.mark_chosen(true));
        action("preferences", |this| preferences::open(this, false));
        action("reply", |this| this.answer(Answer::Reply));
        action("reply-all", |this| this.answer(Answer::ReplyAll));
        action("forward", |this| this.answer(Answer::Forward));
        action("save-message", App::save_message);
        let text_action = |name: &str, run: fn(&Rc<Self>, &str)| {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, text| {
                if let (Some(this), Some(text)) = (weak.upgrade(), text.and_then(|t| t.str())) {
                    run(&this, text);
                }
            });
            self.window.add_action(&action);
        };
        text_action("compose", App::compose_link);
        text_action("copy", |this, text| {
            this.window.clipboard().set_text(text);
            this.say("Address copied");
        });
        text_action("trust-images", |this, sender| {
            this.change_preferences(|p| p.trust(sender));
            this.reader.load_images();
        });
        action("archive", |this| this.move_chosen(Target::Archive));
        action("delete", |this| this.move_chosen(Target::Trash));
        action("spam", |this| this.move_chosen(Target::Spam));
        action("not-spam", |this| this.move_chosen(Target::Inbox));
        action("mark-unread", |this| this.mark_chosen(false));
        action("star", |this| this.star(&this.chosen()));
        action("unsubscribe", App::unsubscribe);
        action("new-folder", |this| this.new_folder(None, None, Vec::new()));
        self.connect_actions();
        self.connect_search();
        self.connect_select();
        self.connect_menu();
        self.connect_keys();
        self.connect_notifications();
        let weak = Rc::downgrade(self);
        self.window.connect_show(move |_| {
            if let Some(this) = weak.upgrade() {
                this.quitting.set(false); // opened again before it had finished
            }
        });

        let weak = Rc::downgrade(self);
        self.list.selection.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade()
                && !this.updating.get()
            {
                this.open_selected();
            }
        });
        // Back on the list in a narrow window, tapping the same message should open it again.
        let weak = Rc::downgrade(self);
        self.panes.connect_show_content_notify(move |panes| {
            if let Some(this) = weak.upgrade()
                && panes.is_collapsed()
                && !panes.shows_content()
            {
                this.list.selection.set_selected(gtk::INVALID_LIST_POSITION);
            }
        });
        if let Some(scroll) = self
            .list
            .view
            .parent()
            .and_downcast::<gtk::ScrolledWindow>()
        {
            let weak = Rc::downgrade(self);
            scroll.connect_edge_reached(move |_, edge| {
                if let Some(this) = weak.upgrade()
                    && edge == gtk::PositionType::Bottom
                {
                    this.load_older();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.banner.connect_button_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                match this.broken_account() {
                    Some(account) => setup::open(&this, Some(account)),
                    None => this.engine.borrow().refresh(),
                }
            }
        });
    }

    pub fn folders(&self) -> Vec<(String, Vec<Folder>)> {
        let accounts = self.accounts.borrow();
        accounts
            .iter()
            .map(|a| {
                let folders = self.store.folders(&a.id()).unwrap_or_default();
                (a.address.clone(), folders)
            })
            .collect()
    }

    /// Each account's colour, in the same order.
    pub fn colours(&self) -> Vec<usize> {
        let accounts = self.accounts.borrow();
        let colours = accounts.iter().enumerate();
        colours.map(|(n, a)| a.settings.colour(n)).collect()
    }

    pub fn show_view(self: &Rc<Self>, view: View) {
        self.view.set(view);
        self.stop_selecting();
        self.search.bar.set_search_mode(false);
        if self.outer.is_collapsed() {
            self.outer.set_show_sidebar(false);
        }
        self.panes.set_show_content(false);
        self.open.take();
        self.reader.clear();
        self.refresh();
        self.list.scroll_to(0);
        if let View::Folder(id) = view {
            for (_, folders) in self.folders() {
                if let Some(f) = folders.iter().find(|f| f.id == id) {
                    self.engine.borrow().open_folder(&f.account, id);
                }
            }
        }
    }

    /// Changes arrive in bursts while syncing, so redraw at most ten times a second.
    pub fn refresh_soon(self: &Rc<Self>) {
        if self.refresh_due.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(100), move || {
            if let Some(this) = weak.upgrade() {
                this.refresh_due.set(false);
                this.refresh();
            }
        });
    }

    /// Brings the whole window in line with the store.
    pub fn refresh(&self) {
        let folders = self.folders();
        let all: Vec<&Folder> = folders.iter().flat_map(|(_, f)| f).collect();
        let unsent = self.store.unsent().unwrap_or_default();
        let accounts: Vec<String> = self.accounts.borrow().iter().map(Account::id).collect();
        let combined = self.preferences.borrow().combined(accounts.len()).to_vec();
        let find = |view| match view {
            View::Folder(id) => all.iter().find(|f| f.id == id).copied(),
            _ => None,
        };
        // What was shown may be gone: a folder deleted elsewhere, or the last draft sent.
        let gone = match self.view.get() {
            view @ View::Folder(_) => find(view).is_none(),
            View::Unsent => unsent.is_empty(),
            View::All(role) => !combined.contains(&role),
        };
        if gone {
            let inbox = all.iter().find(|f| f.role == Role::Inbox);
            self.view.set(match inbox {
                Some(f) if !combined.contains(&Role::Inbox) => View::Folder(f.id),
                _ => View::All(Role::Inbox),
            });
        }
        let view = self.view.get();
        let current = find(view);
        let search = self.search.text();
        self.list_page
            .set_title(current.map_or(sidebar::title(view), |f| &f.title));
        let role = match view {
            View::All(role) => Some(role),
            _ => current.map(|f| f.role),
        };
        if search.is_some() {
            self.list_page.set_title("Search");
        }
        self.search
            .server
            .set_visible(self.search.can_ask_server() && !self.demo);
        let outgoing = search.is_none()
            && (matches!(role, Some(Role::Sent | Role::Drafts)) || view == View::Unsent);
        let mark = (current.is_none() || search.is_some()) && accounts.len() > 1;
        let unsent_view = view == View::Unsent && search.is_none();
        let colours = self.colours();
        let item = |thread: Thread, place: Option<Place>| Item {
            marker: accounts
                .iter()
                .position(|a| mark && *a == thread.account)
                .map(|n| colours[n]),
            thread,
            outgoing: match &place {
                None => outgoing,
                Some(place) => {
                    let sent = |f: &&&Folder| matches!(f.role, Role::Sent | Role::Drafts);
                    place.view == View::Unsent
                        || all.iter().filter(sent).any(|f| place.view.includes(f))
                }
            },
            movable: !unsent_view && place.as_ref().is_none_or(|p| p.view != View::Unsent),
            place,
        };
        let items: Vec<Item> = if let Some(text) = &search {
            let found = self.results(text).into_iter();
            found.map(|(t, place)| item(t, Some(place))).collect()
        } else if unsent_view {
            unsent.iter().map(|m| item(unsent_row(m), None)).collect()
        } else {
            let threads = self.store.threads(view).unwrap_or_default();
            threads.into_iter().map(|t| item(t, None)).collect()
        };
        self.select.toggle.set_sensitive(!unsent_view);

        self.updating.set(true);
        let empty = items.is_empty();
        self.empty_spam.set_visible(
            role == Some(Role::Junk)
                && !empty
                && search.is_none()
                && !self.select.toggle.is_active(),
        );
        self.list.set(items);
        if let Some((account, thread)) = &*self.open.borrow() {
            self.list.select(account, thread);
        }
        self.updating.set(false);
        self.allow_actions(current);
        self.list_stack
            .set_visible_child_name(if empty { "empty" } else { "list" });
        let wanted = all.iter().filter(|f| f.pending && view.includes(f));
        let waiting: Vec<&str> = wanted.map(|f| f.account.as_str()).collect();
        self.show_empty(accounts.is_empty(), search.is_some(), &waiting);

        let open = self.open.borrow().clone();
        if let Some((account, thread)) = open {
            if self.list.selected().is_some() {
                let view = self.view_for(&account, &thread);
                self.reader.show(&account, &thread, view);
            } else {
                // It has left this folder, for example because it was archived on a phone.
                self.open.take();
                self.reader.clear();
                self.panes.set_show_content(false);
            }
        }
        self.show_ticked();
        let shown = (folders, unsent.len() as u32, combined, colours);
        self.sidebar.set(shown, view);
    }

    /// `waiting` has the accounts whose mail here hasn't been downloaded yet.
    fn show_empty(&self, no_accounts: bool, searching: bool, waiting: &[&str]) {
        self.empty.set_icon_name(Some(if searching {
            "chainmail-search-symbolic"
        } else {
            "chainmail-inbox-symbolic"
        }));
        if !no_accounts && !searching && !self.demo && !waiting.is_empty() {
            let status = self.status.borrow();
            let stuck = |id: &&str| {
                let status = status.get(*id);
                matches!(status, Some(Status::Offline(_) | Status::SignInNeeded))
            };
            // The banner says why.
            let stuck = waiting.iter().all(stuck);
            let title = if stuck {
                "Not Downloaded Yet"
            } else {
                "Loading Messages"
            };
            self.empty.set_title(title);
            let spinner = adw::Spinner::builder().height_request(32).build();
            self.empty.set_child((!stuck).then_some(&spinner));
        } else if !no_accounts {
            self.empty.set_title(if searching {
                "No Results"
            } else {
                "No Messages"
            });
            let narrowed = searching && self.search.within.borrow().is_some();
            self.empty.set_child(
                narrowed
                    .then(|| {
                        gtk::Button::builder()
                            .label("Search Everywhere")
                            .action_name("win.search-everywhere")
                            .halign(gtk::Align::Center)
                            .css_classes(["pill"])
                            .build()
                    })
                    .as_ref(),
            );
        } else {
            self.empty.set_title("Welcome to Chainmail");
            self.empty.set_child(Some(
                &gtk::Button::builder()
                    .label("Add Account…")
                    .action_name("win.add-account")
                    .halign(gtk::Align::Center)
                    .css_classes(["pill", "suggested-action"])
                    .build(),
            ));
        }
    }

    fn open_selected(self: &Rc<Self>) {
        let Some(thread) = self.list.selected() else {
            // In a narrow window the message stays loaded, ready to slide away.
            if !self.panes.is_collapsed() {
                self.open.take();
                self.reader.clear();
            }
            return;
        };
        let view = self.view_for(&thread.account, &thread.thread);
        if view == View::Unsent {
            // These open in a window of their own.
            if let Ok(id) = thread.thread.parse() {
                let weak = Rc::downgrade(self);
                glib::idle_add_local_once(move || {
                    if let Some(this) = weak.upgrade() {
                        this.list.selection.set_selected(gtk::INVALID_LIST_POSITION);
                        this.edit(id);
                    }
                });
            }
            return;
        }
        self.open
            .replace(Some((thread.account.clone(), thread.thread.clone())));
        self.reader.show(&thread.account, &thread.thread, view);
        self.panes.set_show_content(true);
        if self.search.text().is_some() {
            self.allow_actions(None);
        }
        self.mark_read(&thread.account, &thread.thread, view);
    }

    fn show_about(self: &Rc<Self>) {
        let about = adw::AboutDialog::builder()
            .application_name("Chainmail")
            .application_icon(crate::APP_ID)
            .developer_name("Michael Massoni")
            .version(env!("CARGO_PKG_VERSION"))
            .comments("Email, and nothing else.")
            .license_type(gtk::License::Gpl30)
            .build();
        about.add_legal_section(
            "Icons",
            Some("Lucide"),
            gtk::License::Custom,
            Some(&glib::markup_escape_text(include_str!(
                "../data/symbolic/LICENSE-lucide"
            ))),
        );
        about.present(Some(&self.window));
    }

    fn load_older(&self) {
        if self.search.text().is_some() {
            return;
        }
        for (_, folders) in self.folders() {
            for f in folders.iter().filter(|f| f.more && !f.pending) {
                if self.view.get().includes(f) {
                    self.engine.borrow().load_older(&f.account, f.id);
                }
            }
        }
    }

    fn broken_account(&self) -> Option<Account> {
        let status = self.status.borrow();
        self.accounts
            .borrow()
            .iter()
            .find(|a| status.get(&a.id()) == Some(&Status::SignInNeeded))
            .cloned()
    }

    fn show_status(&self) {
        let status = self.status.borrow();
        self.spinner
            .set_visible(status.values().any(|s| *s == Status::Syncing));
        let broken = self.broken_account();
        let offline = status.iter().find_map(|(id, s)| match s {
            Status::Offline(why) => Some((id, why)),
            _ => None,
        });
        if let Some(account) = broken {
            let text = format!("Sign in again to {}", account.address);
            self.banner.set_title(&text);
            self.banner.set_button_label(Some("Sign In"));
            self.banner.set_revealed(true);
        } else if let Some((id, why)) = offline {
            let text = format!("Can't update {id}: {why}");
            self.banner.set_title(&text);
            self.banner.set_button_label(Some("Try Now"));
            self.banner.set_revealed(true);
        } else if !status.values().any(|s| *s == Status::Syncing) {
            // Left alone during a retry, so it doesn't flicker.
            self.banner.set_revealed(false);
        }
    }

    pub fn save_account(&self, mut account: Account) -> Result<()> {
        let mut accounts = self.accounts.borrow().clone();
        match accounts.iter_mut().find(|a| a.id() == account.id()) {
            Some(existing) => {
                // Signing in again changes nothing else.
                account.settings = existing.settings.clone();
                *existing = account.clone();
            }
            None => {
                let name = glib::real_name().to_string_lossy().into_owned();
                if name != "Unknown" {
                    account.settings.name = name;
                }
                accounts.push(account.clone());
            }
        }
        self.engine.borrow().paths().save_accounts(&accounts)?;
        self.accounts.replace(accounts);
        self.engine.borrow_mut().start(account);
        self.refresh();
        Ok(())
    }

    pub fn remove_account(self: &Rc<Self>, account: &Account) {
        let mut accounts = self.accounts.borrow().clone();
        accounts.retain(|a| a.id() != account.id());
        if let Err(e) = self.engine.borrow().paths().save_accounts(&accounts) {
            return self.alert("Couldn't Remove Account", &e.to_string());
        }
        self.accounts.replace(accounts);
        self.status.borrow_mut().remove(&account.id());
        self.show_view(View::All(Role::Inbox));
        self.show_status();
        let task = self.engine.borrow_mut().remove(account);
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(Err(e)) = task.await {
                this.alert("Some Data Wasn't Removed", &e.to_string());
            }
            this.refresh();
        });
    }

    /// Says that a message didn't go, until it's dealt with.
    fn not_sent(self: &Rc<Self>) {
        let toast = adw::Toast::builder()
            .title("A message may not have been sent")
            .button_label("Show")
            .timeout(0)
            .build();
        let weak = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.show_view(View::Unsent);
            }
        });
        self.toasts.add_toast(toast);
    }

    pub fn alert(&self, title: &str, text: &str) {
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_response("close", "Close");
        dialog.present(Some(&self.window));
    }
}

/// A draft or unsent message, as a line in the list.
pub fn unsent_row(message: &Outgoing) -> Thread {
    let state = match message.state {
        OutgoingState::Draft => "Draft",
        OutgoingState::Queued => "Waiting to send",
        OutgoingState::Sending | OutgoingState::Sent => "Sending…",
        OutgoingState::Failed | OutgoingState::Unsure => "Needs your attention",
    };
    Thread {
        account: message.account.clone(),
        thread: message.id.to_string(),
        date: message.updated,
        subject: message.draft.subject.clone(),
        from_name: "No recipients yet".into(),
        recipients: message.draft.to.trim_end_matches([',', ' ']).into(),
        preview: match &message.problem {
            Some(problem) => problem.clone(),
            None => state.into(),
        },
        unread: matches!(message.state, OutgoingState::Failed | OutgoingState::Unsure),
        has_attachments: message.has_files,
        count: 1,
        starred: false,
    }
}

/// `CHAINMAIL_EXIT_ON_READY=1` prints the time to the first frame and quits.
/// `CHAINMAIL_SCREENSHOT=file.png` saves the window and quits. `CHAINMAIL_OPEN=2` first opens the
/// third conversation, and `CHAINMAIL_SHOW` opens a dialog, menu or window: see below.
fn debug_run(app: &Rc<App>, started: Instant) {
    let shot = std::env::var_os("CHAINMAIL_SCREENSHOT");
    if shot.is_none() && std::env::var_os("CHAINMAIL_EXIT_ON_READY").is_none() {
        return;
    }
    if let Some(n) = std::env::var("CHAINMAIL_OPEN")
        .ok()
        .and_then(|n| n.parse().ok())
    {
        app.list.selection.set_selected(n);
    }
    match std::env::var("CHAINMAIL_SHOW").as_deref() {
        Ok("not-found") => setup::preview_not_found(app),
        Ok("new-folder") => app.new_folder(None, None, Vec::new()),
        Ok("preferences") => preferences::open(app, false),
        Ok("accounts") => preferences::open(app, true),
        Ok("combined") => app.change_preferences(|p| {
            for (role, _) in sidebar::COMBINED {
                p.combine(role, true);
            }
        }),
        Ok("rename") | Ok("move-folder") => {
            let folders = app.folders();
            let own = folders.iter().flat_map(|(_, f)| f);
            if let Some(f) = own.rev().find(|f| f.role == Role::Other) {
                match std::env::var("CHAINMAIL_SHOW").as_deref() {
                    Ok("rename") => app.rename_folder(f.id),
                    _ => app.move_folder(f.id),
                }
            }
        }
        Ok(what @ ("reply" | "forward" | "suggest")) => {
            // Once the main window is up, or it may cover this one, and covered windows aren't drawn.
            let (weak, what) = (Rc::downgrade(app), what.to_owned());
            glib::timeout_add_local_once(Duration::from_millis(800), move || {
                let Some(app) = weak.upgrade() else { return };
                match what.as_str() {
                    "reply" => app.answer(Answer::ReplyAll),
                    "forward" => app.answer(Answer::Forward),
                    _ => app.compose_link(""),
                }
            });
        }
        Ok("notify") => app.announce(&[chainmail_core::store::Arrival {
            account: "ann@example.org".into(),
            thread: "t".into(),
            from_name: "Fern & Field <b>".into(),
            subject: "Seeds <i>& bulbs</i>".into(),
            opening: "Hi Ann,\nThey're on their way.".into(),
            date: 0,
        }]),
        Ok("search") => {
            app.search_for("seed");
            app.search_within(None);
        }
        Ok(show @ ("search-folder" | "spam")) => {
            let role = if show == "spam" {
                Role::Junk
            } else {
                Role::Trash
            };
            let mut folders = app.folders().into_iter().flat_map(|(_, f)| f);
            let folder = folders.rfind(|f| f.role == role);
            app.show_view(View::Folder(folder.map_or(0, |f| f.id)));
            if role == Role::Trash {
                app.search_for("nothing");
            }
        }
        Ok("select") => {
            app.toggle_selecting();
            for n in [0, 2, 3] {
                app.list.tick(n);
            }
            app.show_ticked();
        }
        Ok("closing") => {
            let weak = Rc::downgrade(app);
            glib::timeout_add_local_once(Duration::from_millis(800), move || {
                let Some(app) = weak.upgrade() else { return };
                app.compose_link("mailto:bob@example.com?subject=Saturday");
                let composer = app.composers.borrow()[0].clone();
                composer.body.buffer().set_text("Shall we meet at nine?");
                glib::timeout_add_local_once(Duration::from_millis(300), move || {
                    composer.window.close();
                });
            });
        }
        Ok("menu") => {
            let weak = Rc::downgrade(app);
            glib::timeout_add_local_once(Duration::from_millis(1000), move || {
                if let Some(app) = weak.upgrade()
                    && let Some(key) = app.list.keys().get(1)
                    && let Some((x, y)) = app.list.middle(key)
                {
                    app.open_menu(key, x, y);
                }
            });
        }
        Ok("shortcuts") => app.show_shortcuts(),
        Ok("about") => app.show_about(),
        Ok(menu @ ("move" | "sender" | "trust")) => {
            let (weak, menu) = (Rc::downgrade(app), menu.to_owned());
            glib::timeout_add_local_once(Duration::from_millis(1000), move || {
                if let Some(app) = weak.upgrade() {
                    app.reader.open_menu(&menu);
                }
            });
        }
        _ => {}
    }
    let weak = Rc::downgrade(app);
    glib::timeout_add_local_once(Duration::from_millis(1200), move || {
        let composer = weak
            .upgrade()
            .and_then(|a| a.composers.borrow().last().cloned());
        if let Some(composer) = composer
            && std::env::var("CHAINMAIL_SHOW").as_deref() == Ok("suggest")
        {
            composer.to.grab_focus();
            composer.to.set_text("e");
            composer.to.set_position(-1);
        }
    });
    let weak = Rc::downgrade(app);
    app.window.connect_map(move |window| {
        let clock = window.frame_clock().expect("mapped window");
        let (window, shot, weak) = (window.clone(), shot.clone(), weak.clone());
        let done = Cell::new(false);
        clock.connect_after_paint(move |_| {
            if done.replace(true) {
                return;
            }
            println!("first frame: {} ms", started.elapsed().as_millis());
            let (window, shot, weak) = (window.clone(), shot.clone(), weak.clone());
            // Let icons, animations and HTML settle before a screenshot.
            let wait = Duration::from_millis(if shot.is_some() { 2500 } else { 0 });
            glib::timeout_add_local_once(wait, move || {
                if let Some(path) = shot {
                    // Popovers and other windows are surfaces of their own, so the main
                    // window's picture lacks them.
                    let app = weak.upgrade();
                    let menu = app.as_ref().and_then(|a| {
                        let own = a.menu.is_visible().then(|| a.menu.clone().upcast());
                        own.or_else(|| a.reader.open_popover())
                    });
                    let composer = app.and_then(|a| a.composers.borrow().last().cloned());
                    match (menu, composer) {
                        (Some(menu), _) => save(&menu, Path::new(&path)),
                        (_, Some(composer)) => {
                            save(&composer.window, Path::new(&path));
                            if let Some(list) = popover_in(composer.to.upcast_ref()) {
                                save(&list, &Path::new(&path).with_extension("popover.png"));
                            }
                        }
                        _ => save(&window, Path::new(&path)),
                    }
                }
                // Closing would only dismiss an open dialog.
                for window in window
                    .application()
                    .map(|a| a.windows())
                    .unwrap_or_default()
                {
                    window.destroy();
                }
            });
        });
    });
}

/// A widget's own popover, if it's showing.
pub fn popover_in(widget: &gtk::Widget) -> Option<gtk::Popover> {
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(popover) = c.downcast_ref::<gtk::Popover>()
            && popover.is_visible()
        {
            return Some(popover.clone());
        }
        child = c.next_sibling();
    }
    None
}

fn save(window: &(impl IsA<gtk::Widget> + IsA<gtk::Native>), path: &Path) {
    let (width, height) = (window.width(), window.height());
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, width.into(), height.into());
    let texture = snapshot
        .to_node()
        .and_then(|node: gsk::RenderNode| Some(window.renderer()?.render_texture(&node, None)));
    match texture.map(|t| t.save_to_png(path)) {
        Some(Ok(())) => println!("saved {width}x{height}"),
        _ => eprintln!("screenshot failed"),
    }
}

/// `CHAINMAIL_SIZE=420x720` sets the window size, for checking the narrow layouts.
fn debug_size() -> Option<(i32, i32)> {
    let size = std::env::var("CHAINMAIL_SIZE").ok()?;
    let (width, height) = size.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}
