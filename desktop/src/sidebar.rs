//! Accounts and their folders.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::pango;
use satchel_core::store::{Folder, Role, View};

use crate::list::marker_classes;

pub struct Sidebar {
    pub widget: gtk::ScrolledWindow,
    list: gtk::ListBox,
    /// What each row opens. Account headings open nothing.
    views: Rc<RefCell<Vec<Option<View>>>>,
    shown: RefCell<Vec<(String, Vec<Folder>)>>,
}

impl Sidebar {
    pub fn new(chosen: impl Fn(View) + 'static) -> Self {
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let views: Rc<RefCell<Vec<Option<View>>>> = Rc::default();
        let rows = views.clone();
        list.connect_row_activated(move |_, row| {
            let view = rows.borrow().get(row.index() as usize).copied().flatten();
            if let Some(view) = view {
                chosen(view);
            }
        });
        Self {
            widget: gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build(),
            list,
            views,
            shown: RefCell::default(),
        }
    }

    pub fn set(&self, accounts: Vec<(String, Vec<Folder>)>, view: View) {
        if self.list.first_child().is_none() || *self.shown.borrow() != accounts {
            self.rebuild(&accounts);
            self.shown.replace(accounts);
        }
        let position = self.views.borrow().iter().position(|v| *v == Some(view));
        let row = position.and_then(|p| self.list.row_at_index(p as i32));
        self.list.select_row(row.as_ref());
    }

    fn rebuild(&self, accounts: &[(String, Vec<Folder>)]) {
        self.list.remove_all();
        let mut views = vec![Some(View::AllInboxes)];
        let unread = accounts
            .iter()
            .flat_map(|(_, folders)| folders)
            .filter(|f| f.role == Role::Inbox)
            .map(|f| f.unread)
            .sum();
        self.list
            .append(&row("mail-unread-symbolic", "All Inboxes", unread));
        for (n, (address, folders)) in accounts.iter().enumerate() {
            views.push(None);
            self.list.append(&heading(address, n));
            for f in folders {
                views.push(Some(View::Folder(f.id)));
                // Only the inbox and your own folders have a count worth noticing.
                let unread = match f.role {
                    Role::Inbox | Role::Other => f.unread,
                    _ => 0,
                };
                self.list.append(&row(icon(f.role), &f.title, unread));
            }
        }
        self.views.replace(views);
    }
}

fn icon(role: Role) -> &'static str {
    match role {
        Role::Inbox => "mail-unread-symbolic",
        Role::Drafts => "document-edit-symbolic",
        Role::Sent => "mail-send-symbolic",
        Role::Archive => "folder-documents-symbolic",
        Role::Junk => "dialog-warning-symbolic",
        Role::Trash => "user-trash-symbolic",
        Role::Other => "folder-symbolic",
    }
}

fn row(icon: &str, title: &str, unread: u32) -> gtk::ListBoxRow {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.append(&gtk::Image::from_icon_name(icon));
    content.append(
        &gtk::Label::builder()
            .label(title)
            .hexpand(true)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .build(),
    );
    if unread > 0 {
        content.append(
            &gtk::Label::builder()
                .label(unread.to_string())
                .css_classes(["caption", "dim-label", "numeric"])
                .build(),
        );
    }
    gtk::ListBoxRow::builder().child(&content).build()
}

fn heading(address: &str, n: usize) -> gtk::ListBoxRow {
    let content = gtk::Box::builder().spacing(8).margin_top(10).build();
    content.append(
        &gtk::Box::builder()
            .valign(gtk::Align::Center)
            .css_classes(marker_classes(n))
            .build(),
    );
    content.append(
        &gtk::Label::builder()
            .label(address)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["caption-heading", "dim-label"])
            .build(),
    );
    gtk::ListBoxRow::builder()
        .child(&content)
        .selectable(false)
        .activatable(false)
        .build()
}
