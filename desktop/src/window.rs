//! The main window: a hideable sidebar, then the message list beside the open message.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gio, glib, gsk};
use satchel_core::Result;
use satchel_core::accounts::{Account, Paths};
use satchel_core::engine::{Engine, Event, Status};
use satchel_core::store::{Folder, Role, Store, Target, View};

use crate::list::{Item, List};
use crate::reader::Reader;
use crate::setup;
use crate::sidebar::{Choice, Sidebar};

pub struct App {
    pub window: adw::ApplicationWindow,
    pub engine: RefCell<Engine>,
    pub accounts: RefCell<Vec<Account>>,
    /// Demo data (`SATCHEL_DATA`) never touches the network or the keyring.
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
    list_page: adw::NavigationPage,
    list_stack: gtk::Stack,
    empty: adw::StatusPage,
    banner: adw::Banner,
    spinner: adw::Spinner,
    sidebar: Sidebar,
    pub list: List,
    pub reader: Rc<Reader>,
}

pub fn open(app: &adw::Application, started: Instant) -> Result<Rc<App>> {
    let demo = std::env::var_os("SATCHEL_DATA");
    let paths = match &demo {
        Some(dir) => Paths::new(Path::new(dir).join("config"), Path::new(dir).join("data"))?,
        None => Paths::new(
            glib::user_config_dir().join("satchel"),
            glib::user_data_dir().join("satchel"),
        )?,
    };
    let accounts = paths.load_accounts()?;
    let (engine, mut events) = Engine::new(paths.clone())?;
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
                        this.new_folder(Some(account), inside);
                    }
                }
            },
            // If this can't be saved, the account is simply shown again next time.
            move |collapsed| drop(paths.save_collapsed(collapsed)),
        );
        build(app, engine, accounts, store, sidebar, demo.is_some())
    });
    this.connect();
    this.refresh();
    if !this.demo {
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
                Event::Problem(why) => {
                    this.toasts
                        .add_toast(adw::Toast::builder().title(&why).build());
                    this.refresh_soon();
                }
                Event::Status(account, status) => {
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
    this.window.present();
    // The window keeps the app state alive, and lets go of it when it closes.
    let keep = RefCell::new(Some(this.clone()));
    this.window.connect_destroy(move |_| drop(keep.take()));
    Ok(this)
}

fn build(
    app: &adw::Application,
    engine: Engine,
    accounts: Vec<Account>,
    store: Rc<Store>,
    sidebar: Sidebar,
    demo: bool,
) -> App {
    let menu = gio::Menu::new();
    menu.append(Some("Check for Mail"), Some("win.refresh"));
    let section = gio::Menu::new();
    menu.append(Some("New Folder…"), Some("win.new-folder"));
    section.append(Some("Add Account…"), Some("win.add-account"));
    section.append(Some("Accounts…"), Some("win.accounts"));
    menu.append_section(None, &section);
    let side_header = adw::HeaderBar::builder()
        .title_widget(&adw::WindowTitle::new("Satchel", ""))
        .build();
    side_header.pack_end(
        &gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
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
            .icon_name("satchel-sidebar-symbolic")
            .tooltip_text("Show Sidebar (F9)")
            .action_name("win.toggle-sidebar")
            .build(),
    );
    header.pack_end(&spinner);
    let banner = adw::Banner::new("");
    let list_view = page(&header, &list_stack);
    list_view.add_top_bar(&banner);
    let list_page = adw::NavigationPage::new(&list_view, "All Inboxes");

    let reader = Reader::new(store.clone());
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
        .title("Satchel")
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
    window.add_breakpoint(narrow);

    App {
        window,
        engine: RefCell::new(engine),
        accounts: RefCell::new(accounts),
        demo,
        store,
        view: Cell::new(View::AllInboxes),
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
        action("accounts", setup::manage);
        action("archive", |this| this.move_open(Target::Archive));
        action("delete", |this| this.move_open(Target::Trash));
        action("mark-unread", App::mark_unread);
        action("new-folder", |this| this.new_folder(None, None));
        self.connect_actions();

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

    fn show_view(self: &Rc<Self>, view: View) {
        self.view.set(view);
        if self.outer.is_collapsed() {
            self.outer.set_show_sidebar(false);
        }
        self.panes.set_show_content(false);
        self.open.take();
        self.reader.clear();
        self.refresh();
        self.list
            .view
            .scroll_to(0, gtk::ListScrollFlags::NONE, None);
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
        let current = match self.view.get() {
            View::AllInboxes => None,
            View::Folder(id) => all.iter().find(|f| f.id == id).copied(),
        };
        if current.is_none() {
            self.view.set(View::AllInboxes); // the folder may have been deleted elsewhere
        }
        self.allow_actions(current);
        self.list_page
            .set_title(current.map_or("All Inboxes", |f| &f.title));
        let outgoing = current.is_some_and(|f| matches!(f.role, Role::Sent | Role::Drafts));
        let accounts: Vec<String> = self.accounts.borrow().iter().map(Account::id).collect();
        let mark = current.is_none() && accounts.len() > 1;
        let items: Vec<Item> = self
            .store
            .threads(self.view.get())
            .unwrap_or_default()
            .into_iter()
            .map(|thread| Item {
                marker: accounts.iter().position(|a| mark && *a == thread.account),
                thread,
                outgoing,
            })
            .collect();

        self.updating.set(true);
        let empty = items.is_empty();
        self.list.set(items);
        if let Some((account, thread)) = &*self.open.borrow() {
            self.list.select(account, thread);
        }
        self.updating.set(false);
        self.list_stack
            .set_visible_child_name(if empty { "empty" } else { "list" });
        self.show_empty(accounts.is_empty());

        let open = self.open.borrow().clone();
        if let Some((account, thread)) = open {
            if self.list.selected().is_some() {
                self.reader.show(&account, &thread, self.view.get());
            } else {
                // It has left this folder, for example because it was archived on a phone.
                self.open.take();
                self.reader.clear();
                self.panes.set_show_content(false);
            }
        }
        self.sidebar.set(folders, self.view.get());
    }

    fn show_empty(&self, no_accounts: bool) {
        self.empty.set_icon_name(Some("satchel-inbox-symbolic"));
        if !no_accounts {
            self.empty.set_title("No Messages");
            self.empty.set_child(gtk::Widget::NONE);
        } else if self.empty.child().is_none() {
            self.empty.set_title("Welcome to Satchel");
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
        self.open
            .replace(Some((thread.account.clone(), thread.thread.clone())));
        self.reader
            .show(&thread.account, &thread.thread, self.view.get());
        self.panes.set_show_content(true);
        self.mark_read(&thread.account, &thread.thread);
    }

    fn load_older(&self) {
        for (_, folders) in self.folders() {
            for f in folders.iter().filter(|f| f.more) {
                let showing = match self.view.get() {
                    View::AllInboxes => f.role == Role::Inbox,
                    View::Folder(id) => f.id == id,
                };
                if showing {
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

    pub fn save_account(&self, account: Account) -> Result<()> {
        let mut accounts = self.accounts.borrow().clone();
        match accounts.iter_mut().find(|a| a.id() == account.id()) {
            Some(existing) => *existing = account.clone(),
            None => accounts.push(account.clone()),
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
        self.show_view(View::AllInboxes);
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

    pub fn alert(&self, title: &str, text: &str) {
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_response("close", "Close");
        dialog.present(Some(&self.window));
    }
}

/// `SATCHEL_EXIT_ON_READY=1` prints the time to the first frame and quits.
/// `SATCHEL_SCREENSHOT=file.png` saves the window and quits. `SATCHEL_OPEN=2` first opens the
/// third conversation, and `SATCHEL_SHOW` opens `not-found`, `new-folder` or
/// `move`.
fn debug_run(app: &Rc<App>, started: Instant) {
    let shot = std::env::var_os("SATCHEL_SCREENSHOT");
    if shot.is_none() && std::env::var_os("SATCHEL_EXIT_ON_READY").is_none() {
        return;
    }
    if let Some(n) = std::env::var("SATCHEL_OPEN")
        .ok()
        .and_then(|n| n.parse().ok())
    {
        app.list.selection.set_selected(n);
    }
    match std::env::var("SATCHEL_SHOW").as_deref() {
        Ok("not-found") => setup::preview_not_found(app),
        Ok("new-folder") => app.new_folder(None, None),
        Ok("move") => {
            let weak = Rc::downgrade(app);
            glib::timeout_add_local_once(Duration::from_millis(1000), move || {
                if let Some(app) = weak.upgrade() {
                    app.reader.move_to.popup();
                }
            });
        }
        _ => {}
    }
    let move_to = app.reader.move_to.clone();
    app.window.connect_map(move |window| {
        let clock = window.frame_clock().expect("mapped window");
        let (window, shot, move_to) = (window.clone(), shot.clone(), move_to.clone());
        let done = Cell::new(false);
        clock.connect_after_paint(move |_| {
            if done.replace(true) {
                return;
            }
            println!("first frame: {} ms", started.elapsed().as_millis());
            let (window, shot, move_to) = (window.clone(), shot.clone(), move_to.clone());
            // Let icons, animations and HTML settle before a screenshot.
            let wait = Duration::from_millis(if shot.is_some() { 2500 } else { 0 });
            glib::timeout_add_local_once(wait, move || {
                if let Some(path) = shot {
                    // A popover is a surface of its own, so the window's picture lacks it.
                    match move_to.popover().filter(|p| p.is_visible()) {
                        Some(popover) => save(&popover, Path::new(&path)),
                        None => save(&window, Path::new(&path)),
                    }
                }
                window.destroy(); // closing would only dismiss an open dialog
            });
        });
    });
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

/// `SATCHEL_SIZE=420x720` sets the window size, for checking the narrow layouts.
fn debug_size() -> Option<(i32, i32)> {
    let size = std::env::var("SATCHEL_SIZE").ok()?;
    let (width, height) = size.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}
