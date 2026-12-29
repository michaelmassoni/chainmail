//! The message list: one row per conversation.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use chainmail_core::store::{Thread, View};
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, pango};

/// A conversation, as `(account, thread)`.
pub type Key = (String, String);

/// Where a search result is.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub view: View,
    pub title: String,
    pub icon: &'static str,
}

/// What a row shows, beyond the conversation itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub thread: Thread,
    /// Which account colour to show, when several accounts are listed together.
    pub marker: Option<usize>,
    /// In Sent and Drafts, who it's to matters more than who it's from.
    pub outgoing: bool,
    /// Whether it can be ticked, or dragged to a folder. Drafts can't.
    pub movable: bool,
    pub place: Option<Place>,
}

/// A conversation being dragged to a folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Dragged {
    pub account: String,
    pub thread: String,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Row {
        /// Only a picture of the choice: clicking anywhere on the row changes it.
        pub tick: gtk::CheckButton,
        pub place: gtk::Box,
        pub place_icon: gtk::Image,
        pub place_title: gtk::Label,
        pub key: std::cell::RefCell<Option<Key>>,
        /// What the list calls this row.
        pub item: glib::WeakRef<gtk::ListItem>,
        pub dot: gtk::Box,
        pub from: gtk::Label,
        pub count: gtk::Label,
        pub star: gtk::Image,
        pub clip: gtk::Image,
        pub date: gtk::Label,
        pub subject: gtk::Label,
        pub preview: gtk::Label,
        pub account: gtk::Box,
        pub dragged: std::cell::RefCell<Option<Dragged>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Row {
        const NAME: &'static str = "ChainmailRow";
        type Type = super::Row;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for Row {
        fn constructed(&self) {
            self.parent_constructed();
            let row = self.obj();
            row.set_spacing(10);
            row.add_css_class("thread");
            self.tick.set_can_target(false);
            self.tick.set_focusable(false);
            self.tick.set_valign(gtk::Align::Center);
            self.place_icon.set_pixel_size(12);
            self.place_title.set_ellipsize(pango::EllipsizeMode::End);
            self.place_title.set_max_width_chars(14);
            self.place.set_spacing(4);
            self.place.set_css_classes(&["caption", "place"]);
            self.place.append(&self.place_icon);
            self.place.append(&self.place_title);
            for label in [&self.from, &self.subject, &self.preview] {
                label.set_xalign(0.0);
                label.set_ellipsize(pango::EllipsizeMode::End);
            }
            self.from.set_hexpand(true);
            self.preview.set_hexpand(true);
            for (label, classes) in [
                (&self.date, &["caption", "dim-label", "numeric"][..]),
                (&self.count, &["caption", "count", "numeric"]),
                (&self.preview, &["caption", "dim-label"]),
            ] {
                label.set_css_classes(classes);
            }
            self.dot.set_valign(gtk::Align::Center);
            self.dot.add_css_class("unread-dot");
            self.clip
                .set_icon_name(Some("chainmail-attachment-symbolic"));
            self.clip.set_pixel_size(12);
            self.clip.add_css_class("dim-label");
            self.star.set_icon_name(Some("chainmail-starred-symbolic"));
            self.star.set_pixel_size(12);
            self.star.add_css_class("starred");
            self.account.set_valign(gtk::Align::Center);

            let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            top.append(&self.dot);
            top.append(&self.from);
            top.append(&self.star);
            top.append(&self.clip);
            top.append(&self.count);
            top.append(&self.date);
            let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            bottom.append(&self.preview);
            bottom.append(&self.place);
            bottom.append(&self.account);
            let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
            content.set_hexpand(true);
            content.append(&top);
            content.append(&self.subject);
            content.append(&bottom);
            row.append(&self.tick);
            row.append(&content);
            row.add_controller(drag_source(&row));
        }
    }
    impl WidgetImpl for Row {}
    impl BoxImpl for Row {}
}

glib::wrapper! {
    pub struct Row(ObjectSubclass<imp::Row>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

/// Lets a row be dragged to a folder, with its subject under the pointer.
fn drag_source(row: &Row) -> gtk::DragSource {
    let source = gtk::DragSource::builder()
        .actions(gdk::DragAction::MOVE)
        .build();
    let weak = row.downgrade();
    source.connect_prepare(move |_, _, _| {
        let row = weak.upgrade()?;
        if row.imp().tick.is_visible() {
            return None;
        }
        let dragged = row.imp().dragged.borrow().clone()?;
        let value = glib::BoxedAnyObject::new(dragged).to_value();
        Some(gdk::ContentProvider::for_value(&value))
    });
    let weak = row.downgrade();
    source.connect_drag_begin(move |_, drag| {
        let Some(row) = weak.upgrade() else { return };
        let label = gtk::Label::builder()
            .label(row.imp().subject.text())
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(36)
            .css_classes(["card", "dragged"])
            .build();
        if let Ok(icon) = gtk::DragIcon::for_drag(drag).downcast::<gtk::DragIcon>() {
            icon.set_child(Some(&label));
        }
        drag.set_hotspot(-12, -12);
    });
    source
}

impl Row {
    fn show_tick(&self, ticked: Option<&HashSet<Key>>) {
        let w = self.imp();
        let movable = w.dragged.borrow().is_some();
        w.tick.set_visible(ticked.is_some());
        w.tick.set_sensitive(movable);
        w.tick.set_active(
            ticked.is_some_and(|t| w.key.borrow().as_ref().is_some_and(|k| t.contains(k))),
        );
    }

    fn show(&self, item: &Item) {
        let (w, t) = (self.imp(), &item.thread);
        w.dragged.replace(item.movable.then(|| Dragged {
            account: t.account.clone(),
            thread: t.thread.clone(),
        }));
        w.key.replace(Some((t.account.clone(), t.thread.clone())));
        w.place.set_visible(item.place.is_some());
        if let Some(place) = &item.place {
            w.place_icon.set_icon_name(Some(place.icon));
            w.place_title.set_text(&place.title);
            w.place.set_tooltip_text(Some(&place.title));
        }
        let who = if item.outgoing && !t.recipients.is_empty() {
            format!("To: {}", t.recipients)
        } else {
            t.from_name.clone()
        };
        w.from.set_text(&who);
        w.subject.set_text(subject(&t.subject));
        w.preview.set_text(&t.preview);
        w.date.set_text(&short_date(t.date));
        w.count.set_text(&t.count.to_string());
        w.count.set_visible(t.count > 1);
        w.clip.set_visible(t.has_attachments);
        w.star.set_visible(t.starred);
        w.dot.set_visible(t.unread);
        for label in [&w.from, &w.subject] {
            if t.unread {
                label.add_css_class("heading");
            } else {
                label.remove_css_class("heading");
            }
        }
        // The dot and the bold text say nothing to a screen reader.
        if let Some(line) = w.item.upgrade() {
            let unread = if t.unread { "Unread, " } else { "" };
            let star = if t.starred { ", starred" } else { "" };
            let files = if t.has_attachments {
                ", has attachments"
            } else {
                ""
            };
            let label = format!(
                "{unread}{who}, {}, {}{star}{files}",
                subject(&t.subject),
                short_date(t.date)
            );
            line.set_accessible_label(&label);
        }
        w.account.set_visible(item.marker.is_some());
        if let Some(n) = item.marker {
            w.account.set_css_classes(&marker_classes(n));
            w.account.set_tooltip_text(Some(&t.account));
        }
    }
}

pub const COLOUR_CLASSES: [&str; chainmail_core::accounts::COLOURS.len()] = [
    "account-0",
    "account-1",
    "account-2",
    "account-3",
    "account-4",
    "account-5",
    "account-6",
    "account-7",
    "account-8",
    "account-9",
];

pub fn marker_classes(colour: usize) -> [&'static str; 2] {
    ["account-dot", COLOUR_CLASSES[colour]]
}

pub fn subject(text: &str) -> &str {
    if text.is_empty() {
        "(no subject)"
    } else {
        text
    }
}

/// The time today, the day this year, and the full date before that.
fn short_date(timestamp: i64) -> String {
    let format = |t: &glib::DateTime, f: &str| t.format(f).map(Into::into).unwrap_or_default();
    let (Ok(then), Ok(now)) = (
        glib::DateTime::from_unix_local(timestamp),
        glib::DateTime::now_local(),
    ) else {
        return String::new();
    };
    if then.year() != now.year() {
        format(&then, "%-d %b %Y")
    } else if then.day_of_year() != now.day_of_year() {
        format(&then, "%-d %b")
    } else {
        format(&then, "%H:%M")
    }
}

pub struct List {
    pub view: gtk::ListView,
    pub selection: gtk::SingleSelection,
    model: gio::ListStore,
    /// What's ticked, while ticking.
    ticked: Rc<RefCell<Option<HashSet<Key>>>>,
    rows: Rc<RefCell<Vec<glib::WeakRef<Row>>>>,
}

impl List {
    pub fn new() -> Self {
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::builder()
            .model(&model)
            .autoselect(false)
            .can_unselect(true)
            .build();
        let factory = gtk::SignalListItemFactory::new();
        let ticked: Rc<RefCell<Option<HashSet<Key>>>> = Rc::default();
        let rows: Rc<RefCell<Vec<glib::WeakRef<Row>>>> = Rc::default();
        let made = rows.clone();
        factory.connect_setup(move |_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                let row = glib::Object::new::<Row>();
                row.imp().item.set(Some(item));
                let mut made = made.borrow_mut();
                made.retain(|r| r.upgrade().is_some());
                made.push(row.downgrade());
                item.set_child(Some(&row));
            }
        });
        let now = ticked.clone();
        factory.connect_bind(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            if let (Some(row), Some(data)) = (
                item.child().and_downcast::<Row>(),
                item.item().and_downcast::<glib::BoxedAnyObject>(),
            ) {
                row.show(&data.borrow::<Item>());
                row.show_tick(now.borrow().as_ref());
            }
        });
        let view = gtk::ListView::builder()
            .model(&selection)
            .factory(&factory)
            .css_classes(["navigation-sidebar"])
            .build();
        Self {
            view,
            selection,
            model,
            ticked,
            rows,
        }
    }

    pub fn len(&self) -> u32 {
        self.model.n_items()
    }

    pub fn get(&self, position: u32) -> Option<Item> {
        let object = self.model.item(position)?;
        let item = object.downcast_ref::<glib::BoxedAnyObject>()?;
        Some(item.borrow::<Item>().clone())
    }

    pub fn selected(&self) -> Option<Thread> {
        self.get(self.selection.selected()).map(|i| i.thread)
    }

    /// Shows these conversations. The row with the focus, or else the selected one, is never taken
    /// out and put back, because the list would forget where you were.
    pub fn set(&self, items: Vec<Item>) {
        let key = |i: &Item| (i.thread.account.clone(), i.thread.thread.clone());
        let old = self.keys();
        let new: Vec<Key> = items.iter().map(key).collect();
        let here = self
            .focused()
            .or_else(|| self.get(self.selection.selected()).as_ref().map(key));
        let here = here.and_then(|k| {
            let find = |keys: &[Key]| keys.iter().position(|other| *other == k);
            Some((find(&old)?, find(&new)?))
        });
        // From the end, so the positions before it still hold.
        if let Some((was, now)) = here {
            self.change(was + 1, &old[was + 1..], &new[now + 1..], &items[now + 1..]);
            self.change(0, &old[..was], &new[..now], &items[..now]);
        } else {
            self.change(0, &old, &new, &items);
        }
        // The rest is there already, but may look different now.
        let rows = self.rows();
        for (n, item) in items.into_iter().enumerate() {
            let object = self.model.item(n as u32);
            let Some(object) = object.and_downcast::<glib::BoxedAnyObject>() else {
                continue;
            };
            if *object.borrow::<Item>() == item {
                continue;
            }
            let row = rows
                .iter()
                .find(|r| r.imp().key.borrow().as_ref() == Some(&new[n]));
            if let Some(row) = row {
                row.show(&item);
                row.show_tick(self.ticked.borrow().as_ref());
            }
            object.replace(item);
        }
        // What has gone from the list mustn't stay ticked where nobody can see it.
        if let Some(ticked) = &mut *self.ticked.borrow_mut() {
            let listed: HashSet<Key> = self.tickable().into_iter().collect();
            ticked.retain(|k| listed.contains(k));
        }
    }

    /// Swaps the conversations listed from `at` on, `old`, for others, leaving alone those that
    /// both begin or end with.
    fn change(&self, at: usize, old: &[Key], new: &[Key], items: &[Item]) {
        let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let end = old[start..]
            .iter()
            .rev()
            .zip(new[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let changed: Vec<glib::BoxedAnyObject> = items[start..items.len() - end]
            .iter()
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect();
        let removed = old.len() - end - start;
        if removed > 0 || !changed.is_empty() {
            self.model
                .splice((at + start) as u32, removed as u32, &changed);
        }
    }

    fn tickable(&self) -> Vec<Key> {
        let items = (0..self.len()).filter_map(|n| self.get(n));
        items
            .filter(|i| i.movable)
            .map(|i| (i.thread.account, i.thread.thread))
            .collect()
    }

    /// Starts or stops ticking. Meanwhile, clicking a row doesn't open it.
    pub fn set_ticking(&self, on: bool) {
        if on == self.ticked.borrow().is_some() {
            return;
        }
        self.ticked.replace(on.then(HashSet::new));
        // Another model takes the list back to the top.
        let place = self.view.vadjustment().map(|a| (a.value(), a));
        if on {
            let model = gtk::NoSelection::new(Some(self.model.clone()));
            self.view.set_model(Some(&model));
        } else {
            self.view.set_model(Some(&self.selection));
        }
        self.view.set_single_click_activate(on);
        if let Some((value, adjustment)) = place {
            glib::idle_add_local_once(move || adjustment.set_value(value));
        }
        self.show_ticks();
    }

    fn show_ticks(&self) {
        let ticked = self.ticked.borrow();
        for row in self.rows.borrow().iter().filter_map(|r| r.upgrade()) {
            row.show_tick(ticked.as_ref());
        }
    }

    /// What's ticked, in the order listed. `None` when not ticking.
    pub fn ticked(&self) -> Option<Vec<Key>> {
        let ticked = self.ticked.borrow();
        let ticked = ticked.as_ref()?;
        let mut keys = self.tickable();
        keys.retain(|k| ticked.contains(k));
        Some(keys)
    }

    /// Ticks a row, or unticks it.
    pub fn tick(&self, position: u32) {
        let Some(item) = self.get(position).filter(|i| i.movable) else {
            return;
        };
        if let Some(ticked) = &mut *self.ticked.borrow_mut() {
            let key = (item.thread.account, item.thread.thread);
            if !ticked.remove(&key) {
                ticked.insert(key);
            }
        }
        self.show_ticks();
    }

    /// Ticks every row, or none if they all are.
    pub fn tick_all(&self) {
        let all: HashSet<Key> = self.tickable().into_iter().collect();
        if let Some(ticked) = &mut *self.ticked.borrow_mut() {
            *ticked = if *ticked == all { HashSet::new() } else { all };
        }
        self.show_ticks();
    }

    /// Every conversation listed, in order.
    pub fn keys(&self) -> Vec<Key> {
        (0..self.len())
            .filter_map(|n| self.get(n))
            .map(|i| (i.thread.account, i.thread.thread))
            .collect()
    }

    /// Puts the keyboard focus on a row, so the arrow keys go on from there.
    pub fn focus(&self, position: u32) {
        if position < self.len() {
            self.view
                .scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
            self.view.grab_focus();
        }
    }

    fn rows(&self) -> Vec<Row> {
        self.rows
            .borrow()
            .iter()
            .filter_map(|r| r.upgrade())
            .collect()
    }

    /// What a screen reader is told about a row in sight.
    #[cfg(test)]
    pub fn said(&self, key: &Key) -> Option<String> {
        let rows = self.rows();
        let row = rows
            .iter()
            .find(|r| r.is_mapped() && r.imp().key.borrow().as_ref() == Some(key))?;
        Some(row.imp().item.upgrade()?.accessible_label().into())
    }

    /// The conversation with the keyboard focus.
    pub fn focused(&self) -> Option<Key> {
        let rows = self.rows();
        let row = rows
            .iter()
            .find(|r| r.parent().is_some_and(|p| p.is_focus()))?;
        row.imp().key.borrow().clone()
    }

    /// The conversation at a point in the list.
    pub fn at(&self, x: f64, y: f64) -> Option<Key> {
        let mut widget = self.view.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(now) = widget {
            // The space around a row belongs to its parent.
            let row = now.clone().downcast::<Row>().ok();
            if let Some(row) = row.or_else(|| now.first_child().and_downcast()) {
                return row.imp().key.borrow().clone();
            }
            widget = now.parent().filter(|p| p != &self.view);
        }
        None
    }

    /// The middle of a conversation's row, if it's in sight.
    pub fn middle(&self, key: &Key) -> Option<(f64, f64)> {
        let rows = self.rows();
        let row = rows
            .iter()
            .find(|r| r.is_mapped() && r.imp().key.borrow().as_ref() == Some(key))?;
        let bounds = row.compute_bounds(&self.view)?;
        let middle = bounds.center();
        Some((middle.x().into(), middle.y().into()))
    }

    /// Shows which rows an open menu is about.
    pub fn point_out(&self, keys: Option<&[Key]>) {
        for row in self.rows() {
            let key = row.imp().key.borrow().clone();
            let about = keys.is_some_and(|keys| key.is_some_and(|k| keys.contains(&k)));
            if let Some(parent) = row.parent() {
                if about {
                    parent.add_css_class("has-menu");
                } else {
                    parent.remove_css_class("has-menu");
                }
            }
        }
    }

    pub fn scroll_to(&self, position: u32) {
        if position < self.len() {
            self.view
                .scroll_to(position, gtk::ListScrollFlags::NONE, None);
        }
    }

    pub fn select(&self, account: &str, thread: &str) {
        let position = (0..self.len()).find(|n| {
            self.get(*n)
                .is_some_and(|i| i.thread.account == account && i.thread.thread == thread)
        });
        self.selection
            .set_selected(position.unwrap_or(gtk::INVALID_LIST_POSITION));
    }
}
