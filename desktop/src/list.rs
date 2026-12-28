//! The message list: one row per conversation.

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib, pango};
use satchel_core::store::Thread;

/// What a row shows, beyond the conversation itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub thread: Thread,
    /// Which account colour to show, when several accounts are listed together.
    pub marker: Option<usize>,
    /// In Sent and Drafts, who it's to matters more than who it's from.
    pub outgoing: bool,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Row {
        pub dot: gtk::Box,
        pub from: gtk::Label,
        pub count: gtk::Label,
        pub clip: gtk::Image,
        pub date: gtk::Label,
        pub subject: gtk::Label,
        pub preview: gtk::Label,
        pub account: gtk::Box,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Row {
        const NAME: &'static str = "SatchelRow";
        type Type = super::Row;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for Row {
        fn constructed(&self) {
            self.parent_constructed();
            let row = self.obj();
            row.set_orientation(gtk::Orientation::Vertical);
            row.set_spacing(2);
            row.add_css_class("thread");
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
            self.clip.set_icon_name(Some("satchel-attachment-symbolic"));
            self.clip.set_pixel_size(12);
            self.clip.add_css_class("dim-label");
            self.account.set_valign(gtk::Align::Center);

            let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            top.append(&self.dot);
            top.append(&self.from);
            top.append(&self.clip);
            top.append(&self.count);
            top.append(&self.date);
            let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            bottom.append(&self.preview);
            bottom.append(&self.account);
            row.append(&top);
            row.append(&self.subject);
            row.append(&bottom);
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

impl Row {
    fn show(&self, item: &Item) {
        let (w, t) = (self.imp(), &item.thread);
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
        w.dot.set_visible(t.unread);
        for label in [&w.from, &w.subject] {
            if t.unread {
                label.add_css_class("heading");
            } else {
                label.remove_css_class("heading");
            }
        }
        w.account.set_visible(item.marker.is_some());
        if let Some(n) = item.marker {
            w.account.set_css_classes(&marker_classes(n));
            w.account.set_tooltip_text(Some(&t.account));
        }
    }
}

pub fn marker_classes(n: usize) -> [&'static str; 2] {
    const COLOURS: [&str; 4] = ["account-0", "account-1", "account-2", "account-3"];
    ["account-dot", COLOURS[n % COLOURS.len()]]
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
        factory.connect_setup(|_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                item.set_child(Some(&glib::Object::new::<Row>()));
            }
        });
        factory.connect_bind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            if let (Some(row), Some(data)) = (
                item.child().and_downcast::<Row>(),
                item.item().and_downcast::<glib::BoxedAnyObject>(),
            ) {
                row.show(&data.borrow::<Item>());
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

    /// Replaces only the rows that differ, so scrolling and selection stay put.
    pub fn set(&self, items: Vec<Item>) {
        let old: Vec<Item> = (0..self.len()).filter_map(|n| self.get(n)).collect();
        let start = old.iter().zip(&items).take_while(|(a, b)| a == b).count();
        let end = old[start..]
            .iter()
            .rev()
            .zip(items[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let changed: Vec<glib::BoxedAnyObject> = items[start..items.len() - end]
            .iter()
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect();
        let removed = old.len() - end - start;
        if removed > 0 || !changed.is_empty() {
            self.model.splice(start as u32, removed as u32, &changed);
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
