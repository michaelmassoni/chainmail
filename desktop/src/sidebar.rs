//! Accounts and their folders. Clicking an account's name hides or shows its folders.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::pango;
use satchel_core::store::{Folder, Role, View};

use crate::list::marker_classes;

#[derive(Clone)]
enum Entry {
    View(View),
    Account(Rc<Heading>),
}

struct Heading {
    address: String,
    row: gtk::ListBoxRow,
    arrow: gtk::Image,
    unread: Option<gtk::Label>,
    folders: RefCell<Vec<gtk::ListBoxRow>>,
}

impl Heading {
    fn show(&self, open: bool) {
        self.arrow.set_icon_name(Some(if open {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        }));
        // While the folders are hidden, the name shows the inbox's count instead.
        if let Some(unread) = &self.unread {
            unread.set_visible(!open);
        }
        for row in &*self.folders.borrow() {
            row.set_visible(open);
        }
        self.row
            .update_state(&[gtk::accessible::State::Expanded(Some(open))]);
    }
}

pub struct Sidebar {
    pub widget: gtk::ScrolledWindow,
    list: gtk::ListBox,
    /// What each row does, in order.
    entries: Rc<RefCell<Vec<Entry>>>,
    /// Addresses of the accounts whose folders are hidden.
    collapsed: Rc<RefCell<Vec<String>>>,
    shown: RefCell<Vec<(String, Vec<Folder>)>>,
}

impl Sidebar {
    pub fn new(
        collapsed: Vec<String>,
        chosen: impl Fn(View) + 'static,
        toggled: impl Fn(&[String]) + 'static,
    ) -> Self {
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let entries: Rc<RefCell<Vec<Entry>>> = Rc::default();
        let collapsed = Rc::new(RefCell::new(collapsed));
        let (rows, hidden) = (entries.clone(), collapsed.clone());
        list.connect_row_activated(move |_, row| {
            let entry = rows.borrow().get(row.index() as usize).cloned();
            match entry {
                Some(Entry::View(view)) => chosen(view),
                Some(Entry::Account(heading)) => {
                    let mut hidden = hidden.borrow_mut();
                    let was_open = !hidden.contains(&heading.address);
                    if was_open {
                        hidden.push(heading.address.clone());
                    } else {
                        hidden.retain(|a| *a != heading.address);
                    }
                    heading.show(!was_open);
                    toggled(&hidden);
                }
                None => {}
            }
        });
        Self {
            widget: gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build(),
            list,
            entries,
            collapsed,
            shown: RefCell::default(),
        }
    }

    pub fn set(&self, accounts: Vec<(String, Vec<Folder>)>, view: View) {
        if self.list.first_child().is_none() || *self.shown.borrow() != accounts {
            self.rebuild(&accounts);
            self.shown.replace(accounts);
        }
        let position = self
            .entries
            .borrow()
            .iter()
            .position(|e| matches!(e, Entry::View(v) if *v == view));
        let row = position.and_then(|p| self.list.row_at_index(p as i32));
        self.list.select_row(row.as_ref());
    }

    fn rebuild(&self, accounts: &[(String, Vec<Folder>)]) {
        self.list.remove_all();
        let mut entries = vec![Entry::View(View::AllInboxes)];
        let unread = accounts
            .iter()
            .map(|(_, folders)| inbox_unread(folders))
            .sum();
        self.list
            .append(&row("mail-unread-symbolic", "All Inboxes", unread, 0));
        for (n, (address, folders)) in accounts.iter().enumerate() {
            let heading = Rc::new(heading(address, n, inbox_unread(folders)));
            self.list.append(&heading.row);
            entries.push(Entry::Account(heading.clone()));
            for f in folders {
                // Only the inbox and your own folders have a count worth noticing.
                let unread = match f.role {
                    Role::Inbox | Role::Other => f.unread,
                    _ => 0,
                };
                let row = row(icon(f.role), &f.title, unread, f.depth);
                self.list.append(&row);
                heading.folders.borrow_mut().push(row);
                entries.push(Entry::View(View::Folder(f.id)));
            }
            heading.show(!self.collapsed.borrow().contains(address));
        }
        self.entries.replace(entries);
    }
}

fn inbox_unread(folders: &[Folder]) -> u32 {
    let inboxes = folders.iter().filter(|f| f.role == Role::Inbox);
    inboxes.map(|f| f.unread).sum()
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

fn count(unread: u32) -> Option<gtk::Label> {
    (unread > 0).then(|| {
        gtk::Label::builder()
            .label(unread.to_string())
            .css_classes(["caption", "dim-label", "numeric"])
            .build()
    })
}

fn row(icon: &str, title: &str, unread: u32, depth: u32) -> gtk::ListBoxRow {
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
    if let Some(count) = count(unread) {
        content.append(&count);
    }
    gtk::ListBoxRow::builder().child(&content).build()
}

fn heading(address: &str, n: usize, unread: u32) -> Heading {
    let content = gtk::Box::builder().spacing(8).build();
    content.append(
        &gtk::Box::builder()
            .valign(gtk::Align::Center)
            .css_classes(marker_classes(n))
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
    let unread = count(unread);
    if let Some(unread) = &unread {
        content.append(unread);
    }
    let arrow = gtk::Image::builder().css_classes(["dim-label"]).build();
    content.append(&arrow);
    let row = gtk::ListBoxRow::builder()
        .child(&content)
        .selectable(false)
        .margin_top(8)
        .build();
    Heading {
        address: address.to_owned(),
        row,
        arrow,
        unread,
        folders: RefCell::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn clicking_an_account_hides_only_its_folders() {
        let folder = |id, account: &str| Folder {
            id,
            account: account.into(),
            name: "INBOX".into(),
            title: "Inbox".into(),
            depth: 0,
            role: Role::Inbox,
            unread: 2,
            more: false,
        };
        let accounts = |unread| {
            let mut first = folder(1, "ann");
            first.unread = unread;
            vec![
                ("ann".to_owned(), vec![first]),
                ("bob".to_owned(), vec![folder(2, "bob")]),
            ]
        };
        let saved: Rc<RefCell<Vec<String>>> = Rc::default();
        let save = saved.clone();
        let sidebar = Sidebar::new(vec![], |_| (), move |c| *save.borrow_mut() = c.to_vec());
        sidebar.set(accounts(2), View::AllInboxes);
        let visible = |n| sidebar.list.row_at_index(n).unwrap().get_visible();
        let click = || {
            let row = sidebar.list.row_at_index(1).unwrap();
            sidebar.list.emit_by_name::<()>("row-activated", &[&row]);
        };
        click();
        assert_eq!((visible(1), visible(2), visible(4)), (true, false, true));
        assert_eq!(*saved.borrow(), ["ann"]);
        sidebar.set(accounts(3), View::AllInboxes); // new mail arrives
        assert!(!visible(2), "stays hidden");
        click();
        assert!(visible(2));
        assert!(saved.borrow().is_empty());
    }
}
