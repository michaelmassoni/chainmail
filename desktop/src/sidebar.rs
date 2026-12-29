//! Accounts and their folders. An account's name, and the arrow on a folder with others inside,
//! hide or show what's under them.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use chainmail_core::store::{Folder, Role, View};
use gtk::{gdk, gio, glib, pango};

use crate::list::{Dragged, marker_classes};

pub enum Choice {
    Show(View),
    NewFolder {
        account: String,
        inside: Option<i64>,
    },
    Rename(i64),
    MoveFolder(i64),
    /// A conversation was dropped on a folder.
    Drop(Dragged, i64),
}

/// Told which lines are closed, to save it.
type Toggled = Rc<dyn Fn(&[String])>;
/// The account that was right-clicked, and the folder if it was one.
type Clicked = (String, Option<i64>);
/// Everything that's listed: accounts, how many unsent messages, which folders to combine, and
/// each account's colour.
type Shown = (Vec<(String, Vec<Folder>)>, u32, Vec<Role>, Vec<usize>);

struct Line {
    row: gtk::ListBoxRow,
    /// `None` for an account's name.
    view: Option<View>,
    account: String,
    /// 0 for accounts, 1 for their folders, 2 for folders inside those, and so on.
    level: u32,
    /// Identifies it in the saved list of closed lines. `None` if there's nothing under it.
    key: Option<String>,
    arrow: gtk::Image,
    count: gtk::Label,
    unread: u32,
    /// Whether its unread mail counts towards its account's.
    inbox: bool,
    /// One of your own folders, which can be renamed and moved.
    own: bool,
}

#[derive(Default)]
struct State {
    lines: Vec<Line>,
    /// Keys of the lines whose contents are hidden: an address, or an address and folder name.
    closed: Vec<String>,
}

impl State {
    fn is_closed(&self, line: &Line) -> bool {
        line.key.as_ref().is_some_and(|k| self.closed.contains(k))
    }

    /// Shows, hides and counts according to what's closed.
    fn arrange(&self) {
        let mut hidden_below = None;
        for (n, line) in self.lines.iter().enumerate() {
            let hidden = hidden_below.is_some_and(|level| line.level > level);
            line.row.set_visible(!hidden);
            let closed = self.is_closed(line);
            if !hidden {
                hidden_below = closed.then_some(line.level);
            }
            line.arrow.set_icon_name(Some(if closed {
                "pan-end-symbolic"
            } else {
                "pan-down-symbolic"
            }));
            if line.key.is_some() {
                line.row
                    .update_state(&[gtk::accessible::State::Expanded(Some(!closed))]);
            }
            // A closed line also counts what it hides. For an account, that's only the inbox.
            let inside = self.lines[n + 1..]
                .iter()
                .take_while(|l| closed && l.level > line.level)
                .filter(|l| line.view.is_some() || l.inbox)
                .map(|l| l.unread);
            let unread = line.unread + inside.sum::<u32>();
            line.count.set_text(&unread.to_string());
            line.count.set_visible(unread > 0);
        }
    }

    fn toggle(&mut self, key: &str) {
        let before = self.closed.len();
        self.closed.retain(|k| k != key);
        if self.closed.len() == before {
            self.closed.push(key.to_owned());
        }
        self.arrange();
    }
}

pub struct Sidebar {
    pub widget: gtk::ScrolledWindow,
    list: gtk::ListBox,
    state: Rc<RefCell<State>>,
    toggled: Toggled,
    chosen: Rc<dyn Fn(Choice)>,
    shown: RefCell<Shown>,
}

impl Sidebar {
    pub fn new(
        closed: Vec<String>,
        chosen: impl Fn(Choice) + 'static,
        toggled: impl Fn(&[String]) + 'static,
    ) -> Self {
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let widget = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let state = Rc::new(RefCell::new(State {
            closed,
            ..State::default()
        }));
        let chosen: Rc<dyn Fn(Choice)> = Rc::new(chosen);
        let toggled: Toggled = Rc::new(toggled);
        let (rows, choose, toggle) = (state.clone(), chosen.clone(), toggled.clone());
        list.connect_row_activated(move |_, row| {
            let line = rows
                .borrow()
                .lines
                .get(row.index() as usize)
                .map(|l| (l.view, l.key.clone()));
            match line {
                Some((Some(view), _)) => choose(Choice::Show(view)),
                Some((None, Some(key))) => {
                    rows.borrow_mut().toggle(&key);
                    toggle(&rows.borrow().closed);
                }
                _ => {}
            }
        });
        right_click(&widget, &list, &state, chosen.clone());
        Self {
            widget,
            list,
            state,
            toggled,
            chosen,
            shown: RefCell::default(),
        }
    }

    pub fn set(&self, shown: Shown, view: View) {
        if self.list.first_child().is_none() || *self.shown.borrow() != shown {
            self.rebuild(&shown);
            self.shown.replace(shown);
        }
        let position = self
            .state
            .borrow()
            .lines
            .iter()
            .position(|l| l.view == Some(view));
        let row = position.and_then(|p| self.list.row_at_index(p as i32));
        self.list.select_row(row.as_ref());
    }

    fn rebuild(&self, (accounts, unsent, combined, colours): &Shown) {
        self.list.remove_all();
        let inboxes = accounts.iter().flat_map(|(_, folders)| folders);
        let unread = inboxes
            .filter(|f| f.role == Role::Inbox)
            .map(|f| f.unread)
            .sum();
        let mut lines = Vec::new();
        for (role, title) in COMBINED {
            let exists =
                |(_, folders): &(String, Vec<Folder>)| folders.iter().any(|f| f.role == role);
            // The inbox is there even before the first sync.
            if combined.contains(&role) && (role == Role::Inbox || accounts.iter().any(exists)) {
                let inbox = role == Role::Inbox;
                let under_inbox = !inbox && combined.contains(&Role::Inbox);
                lines.push(line(
                    row(icon(role), title, 0),
                    Some(View::All(role)),
                    "",
                    under_inbox.into(),
                    if inbox { unread } else { 0 },
                ));
            }
        }
        if lines.len() > 1 && combined.contains(&Role::Inbox) {
            let key = "combined".to_owned();
            let all = &mut lines[0];
            content(&all.row).append(&self.toggle_button(&all.arrow, &key));
            all.key = Some(key);
        }
        if *unsent > 0 {
            let row = row("chainmail-sent-symbolic", "Unsent", 0);
            lines.push(line(row, Some(View::Unsent), "", 0, *unsent));
        }
        for ((address, folders), colour) in accounts.iter().zip(colours) {
            let mut account = line(heading(address, *colour), None, address, 0, 0);
            account.key = Some(address.clone());
            content(&account.row).append(&account.arrow);
            lines.push(account);
            for (n, f) in folders.iter().enumerate() {
                // Only the inbox and your own folders have a count worth noticing.
                let unread = match f.role {
                    Role::Inbox | Role::Other => f.unread,
                    _ => 0,
                };
                let row = row(icon(f.role), &f.title, f.depth);
                let view = View::Folder(f.id);
                let mut line = line(row, Some(view), address, f.depth + 1, unread);
                line.inbox = f.role == Role::Inbox;
                if !matches!(f.role, Role::Drafts | Role::Sent) {
                    line.row.add_css_class("takes-mail");
                    line.row.add_controller(self.drop_target(f));
                }
                line.own = f.role == Role::Other;
                if folders.get(n + 1).is_some_and(|next| next.depth > f.depth) {
                    let key = format!("{address}\u{1f}{}", f.name);
                    content(&line.row).append(&self.toggle_button(&line.arrow, &key));
                    line.key = Some(key);
                }
                lines.push(line);
            }
        }
        for line in &lines {
            self.list.append(&line.row);
        }
        self.state.borrow_mut().lines = lines;
        self.state.borrow().arrange();
    }

    /// Lets conversations from the same account be dropped on a folder.
    fn drop_target(&self, folder: &Folder) -> gtk::DropTarget {
        let target =
            gtk::DropTarget::new(glib::BoxedAnyObject::static_type(), gdk::DragAction::MOVE);
        // So the account can be checked while hovering, not only on letting go.
        target.set_preload(true);
        let account = folder.account.clone();
        target.connect_value_notify(move |target| {
            let dragged = target.value().and_then(|v| dragged(&v));
            if dragged.is_some_and(|d| d.account != account) {
                target.reject();
            }
        });
        let (chosen, account, id) = (self.chosen.clone(), folder.account.clone(), folder.id);
        target.connect_drop(move |_, value, _, _| {
            match dragged(value).filter(|d| d.account == account) {
                Some(dragged) => {
                    chosen(Choice::Drop(dragged, id));
                    true
                }
                None => false,
            }
        });
        target
    }

    fn toggle_button(&self, arrow: &gtk::Image, key: &str) -> gtk::Button {
        let button = gtk::Button::builder()
            .child(arrow)
            .tooltip_text("Show or Hide Folders Inside")
            .css_classes(["flat", "circular", "toggle-folders"])
            .valign(gtk::Align::Center)
            .build();
        let (state, toggled, key) = (self.state.clone(), self.toggled.clone(), key.to_owned());
        button.connect_clicked(move |_| {
            state.borrow_mut().toggle(&key);
            toggled(&state.borrow().closed);
        });
        button
    }
}

pub const COMBINED: [(Role, &str); 6] = [
    (Role::Inbox, "All Inboxes"),
    (Role::Drafts, "All Drafts"),
    (Role::Sent, "All Sent"),
    (Role::Archive, "All Archive"),
    (Role::Junk, "All Spam"),
    (Role::Trash, "All Trash"),
];

/// The name of a view that isn't a folder.
pub fn title(view: View) -> &'static str {
    match view {
        View::Unsent => "Unsent",
        View::All(role) => COMBINED
            .iter()
            .find(|(r, _)| *r == role)
            .map_or("", |(_, title)| title),
        View::Folder(_) => "",
    }
}

fn dragged(value: &glib::Value) -> Option<Dragged> {
    let object = value.get::<glib::BoxedAnyObject>().ok()?;
    let dragged = object.try_borrow::<Dragged>().ok()?;
    Some(dragged.clone())
}

/// Offers what can be done with the account or folder that was right-clicked.
fn right_click(
    widget: &gtk::ScrolledWindow,
    list: &gtk::ListBox,
    state: &Rc<RefCell<State>>,
    chosen: Rc<dyn Fn(Choice)>,
) {
    let popover = gtk::PopoverMenu::builder()
        .has_arrow(false)
        .halign(gtk::Align::Start)
        .build();
    popover.set_parent(widget);
    let owned = popover.clone();
    widget.connect_destroy(move |_| owned.unparent());

    let clicked: Rc<RefCell<Option<Clicked>>> = Rc::default();
    let actions = gio::SimpleActionGroup::new();
    let add = |name: &str, choice: fn(Clicked) -> Option<Choice>| {
        let action = gio::SimpleAction::new(name, None);
        let (clicked, chosen) = (clicked.clone(), chosen.clone());
        action.connect_activate(move |_, _| {
            let target = clicked.borrow().clone();
            if let Some(choice) = target.and_then(choice) {
                chosen(choice);
            }
        });
        actions.add_action(&action);
    };
    add("new-folder", |(account, inside)| {
        Some(Choice::NewFolder { account, inside })
    });
    add("rename", |(_, folder)| folder.map(Choice::Rename));
    add("move", |(_, folder)| folder.map(Choice::MoveFolder));
    widget.insert_action_group("sidebar", Some(&actions));

    let gesture = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let (rows, state) = (list.clone(), state.clone());
    gesture.connect_pressed(move |gesture, _, x, y| {
        let Some(row) = rows.row_at_y(y as i32) else {
            return;
        };
        let target = state
            .borrow()
            .lines
            .get(row.index() as usize)
            .filter(|l| !l.account.is_empty())
            .map(|l| match l.view {
                Some(View::Folder(id)) => ((l.account.clone(), Some(id)), l.own),
                _ => ((l.account.clone(), None), false),
            });
        let Some((target, own)) = target else {
            return;
        };
        clicked.replace(Some(target));
        let menu = gio::Menu::new();
        menu.append(Some("New Folder…"), Some("sidebar.new-folder"));
        if own {
            menu.append(Some("Rename…"), Some("sidebar.rename"));
            menu.append(Some("Move To…"), Some("sidebar.move"));
        }
        popover.set_menu_model(Some(&menu));
        gesture.set_state(gtk::EventSequenceState::Claimed);
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        if let Some(parent) = popover.parent()
            && let Some(at) = rows.compute_point(&parent, &point)
        {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(
                at.x() as i32,
                at.y() as i32,
                1,
                1,
            )));
        }
        popover.popup();
    });
    list.add_controller(gesture);
}

fn line(row: gtk::ListBoxRow, view: Option<View>, account: &str, level: u32, unread: u32) -> Line {
    let count = gtk::Label::builder()
        .css_classes(["caption", "dim-label", "numeric"])
        .build();
    content(&row).append(&count);
    Line {
        row,
        view,
        account: account.to_owned(),
        level,
        key: None,
        arrow: gtk::Image::builder().css_classes(["dim-label"]).build(),
        count,
        unread,
        inbox: false,
        own: false,
    }
}

fn content(row: &gtk::ListBoxRow) -> gtk::Box {
    row.child().and_downcast().expect("every row holds a box")
}

pub fn icon(role: Role) -> &'static str {
    match role {
        Role::Inbox => "chainmail-inbox-symbolic",
        Role::Drafts => "chainmail-drafts-symbolic",
        Role::Sent => "chainmail-sent-symbolic",
        Role::Archive => "chainmail-archive-symbolic",
        Role::Junk => "chainmail-junk-symbolic",
        Role::Trash => "chainmail-trash-symbolic",
        Role::Other => "chainmail-folder-symbolic",
    }
}

pub fn row(icon: &str, title: &str, depth: u32) -> gtk::ListBoxRow {
    // Past a few levels, indenting further would leave no room for the name.
    let content = gtk::Box::builder()
        .spacing(10)
        .margin_start(depth.min(4) as i32 * 18)
        .build();
    content.append(&gtk::Image::from_icon_name(icon));
    content.append(
        &gtk::Label::builder()
            .label(title)
            .tooltip_text(title)
            .hexpand(true)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .build(),
    );
    gtk::ListBoxRow::builder().child(&content).build()
}

pub fn heading(address: &str, colour: usize) -> gtk::ListBoxRow {
    let content = gtk::Box::builder().spacing(8).build();
    content.append(
        &gtk::Box::builder()
            .valign(gtk::Align::Center)
            .css_classes(marker_classes(colour))
            .build(),
    );
    content.append(
        &gtk::Label::builder()
            .label(address)
            .tooltip_text(address)
            .hexpand(true)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["caption-heading", "dim-label"])
            .build(),
    );
    gtk::ListBoxRow::builder()
        .child(&content)
        .selectable(false)
        .margin_top(8)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn accounts_and_folders_hide_what_is_under_them() {
        let folder = |id, account: &str, name: &str, depth, unread| Folder {
            id,
            account: account.into(),
            name: name.into(),
            title: name.into(),
            depth,
            role: if name == "Inbox" {
                Role::Inbox
            } else {
                Role::Other
            },
            unread,
            more: false,
            missing: 0,
            pending: false,
        };
        let accounts = |unread| {
            vec![
                (
                    "ann".to_owned(),
                    vec![
                        folder(1, "ann", "Inbox", 0, unread),
                        folder(2, "ann", "Personal", 0, 1),
                        folder(3, "ann", "Medical", 1, 4),
                        folder(4, "ann", "Receipts", 0, 0),
                    ],
                ),
                ("bob".to_owned(), vec![folder(5, "bob", "Inbox", 0, 2)]),
            ]
        };
        let accounts = |unread| (accounts(unread), 0, vec![Role::Inbox], vec![0, 1]);
        let saved: Rc<RefCell<Vec<String>>> = Rc::default();
        let save = saved.clone();
        let dropped: Rc<RefCell<Vec<(Dragged, i64)>>> = Rc::default();
        let drops = dropped.clone();
        let choose = move |choice| {
            if let Choice::Drop(what, folder) = choice {
                drops.borrow_mut().push((what, folder));
            }
        };
        let sidebar = Sidebar::new(vec![], choose, move |c| *save.borrow_mut() = c.to_vec());
        sidebar.set(accounts(2), View::All(Role::Inbox));
        // All Inboxes, ann, Inbox, Personal, Medical, Receipts, bob, Inbox
        let visible = || -> Vec<i32> {
            (0..8)
                .filter(|n| sidebar.list.row_at_index(*n).unwrap().get_visible())
                .collect()
        };
        let count = |n: usize| {
            let count = &sidebar.state.borrow().lines[n].count;
            (count.get_visible(), count.text().to_string())
        };
        let click_account = || {
            let row = sidebar.list.row_at_index(1).unwrap();
            sidebar.list.emit_by_name::<()>("row-activated", &[&row]);
        };
        let click_arrow = || {
            let row = sidebar.list.row_at_index(3).unwrap();
            let button = content(&row).last_child().and_downcast::<gtk::Button>();
            button.unwrap().emit_clicked();
        };
        assert_eq!(visible().len(), 8);
        assert_eq!(count(1), (false, "0".into()));

        click_arrow();
        assert_eq!(visible(), [0, 1, 2, 3, 5, 6, 7]);
        assert_eq!(count(3), (true, "5".into()), "includes Medical");
        assert_eq!(*saved.borrow(), ["ann\u{1f}Personal"]);
        click_account();
        assert_eq!(visible(), [0, 1, 6, 7]);
        assert_eq!(count(1), (true, "2".into()), "only the inbox");

        sidebar.set(accounts(3), View::All(Role::Inbox)); // new mail arrives
        assert_eq!(visible(), [0, 1, 6, 7], "stays hidden");
        assert_eq!(count(1), (true, "3".into()));
        click_account();
        assert_eq!(visible(), [0, 1, 2, 3, 5, 6, 7], "Personal is still closed");
        click_arrow();
        assert_eq!(visible().len(), 8);
        assert!(saved.borrow().is_empty());

        // Dropping mail on Medical moves it there, but not from another account.
        let row = sidebar.list.row_at_index(4).unwrap();
        let controllers = row.observe_controllers();
        let target = (0..controllers.n_items())
            .find_map(|n| controllers.item(n).and_downcast::<gtk::DropTarget>())
            .unwrap();
        let drop = |account: &str| {
            let what = Dragged {
                account: account.into(),
                thread: "t".into(),
            };
            let value = glib::BoxedValue(glib::BoxedAnyObject::new(what).to_value());
            target.emit_by_name::<bool>("drop", &[&value, &1.0, &1.0])
        };
        assert!(!drop("bob"));
        assert!(drop("ann"));
        assert_eq!(dropped.borrow().len(), 1);
        assert_eq!(dropped.borrow()[0].1, 3);

        // Combined folders appear only if asked for, under All Inboxes.
        let (mut list, ..) = accounts(0);
        list[1].1.push(Folder {
            role: Role::Sent,
            ..folder(9, "bob", "Sent", 0, 0)
        });
        sidebar.set(
            (
                list.clone(),
                2,
                vec![Role::Inbox, Role::Sent, Role::Trash],
                vec![0, 1],
            ),
            View::All(Role::Sent),
        );
        let views: Vec<_> = sidebar.state.borrow().lines[..4]
            .iter()
            .map(|l| l.view)
            .collect();
        let sent = Some(View::All(Role::Sent));
        assert_eq!(
            views[..3],
            [Some(View::All(Role::Inbox)), sent, Some(View::Unsent)]
        );
        assert_eq!(sidebar.list.selected_row().unwrap().index(), 1);
        // Any of them can be left out, All Inboxes too.
        sidebar.set(
            (list, 0, vec![Role::Sent], vec![0, 1]),
            View::All(Role::Sent),
        );
        let lines = &sidebar.state.borrow().lines;
        assert_eq!((lines[0].view, lines[1].view), (sent, None));
        assert!(lines[0].row.get_visible());
    }
}
