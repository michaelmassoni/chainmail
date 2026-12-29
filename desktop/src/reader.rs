//! The reading pane: a conversation's messages, then the chosen one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, pango};
use satchel_core::accounts::is_public_domain;
use satchel_core::message;
use satchel_core::store::{Store, StoredMessage, View};
use satchel_core::unsubscribe::{self, Way};

use crate::attachment;
use crate::list::subject;
use crate::preferences::Shared;
use crate::web::{Web, open_link};

pub struct Reader {
    pub page: adw::NavigationPage,
    store: Rc<Store>,
    stack: gtk::Stack,
    title: gtk::Label,
    messages: gtk::ListBox,
    messages_scroll: gtk::ScrolledWindow,
    from: gtk::MenuButton,
    from_label: gtk::Label,
    unsubscribe: gtk::Button,
    star: gtk::Button,
    unread: gtk::Button,
    more: gtk::MenuButton,
    narrow_menu: gio::Menu,
    details: gtk::Label,
    attachments: adw::WrapBox,
    buttons: gtk::Box,
    pub move_to: gtk::MenuButton,
    images: gtk::Box,
    load: adw::SplitButton,
    preferences: Shared,
    body: gtk::Stack,
    text: gtk::TextView,
    web: Web,
    shown: RefCell<Vec<StoredMessage>>,
    pub current: Cell<Option<i64>>,
    html: RefCell<Option<String>>,
}

impl Reader {
    pub fn new(store: Rc<Store>, preferences: Shared) -> Rc<Self> {
        let label = |classes: &[&str]| {
            gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .selectable(true)
                .css_classes(classes.iter().map(|c| c.to_string()).collect::<Vec<_>>())
                .build()
        };
        let (title, details) = (label(&["title-3"]), label(&["caption", "dim-label"]));
        let from_label = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        let from = gtk::MenuButton::builder()
            .child(&from_label)
            .always_show_arrow(true)
            .halign(gtk::Align::Start)
            .css_classes(["flat", "sender-menu"])
            .build();

        let messages = gtk::ListBox::builder()
            .css_classes(["boxed-list"])
            .selection_mode(gtk::SelectionMode::Browse)
            .build();
        let messages_scroll = gtk::ScrolledWindow::builder()
            .child(&messages)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(170)
            .build();
        let attachments = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .build();

        let images = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let note = gtk::Label::builder()
            .label("Remote images are blocked")
            .hexpand(true)
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        let load = adw::SplitButton::builder()
            .label("Load Images")
            .tooltip_text("The sender may be able to tell that you opened this")
            .build();
        images.append(&note);
        images.append(&load);

        let head = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(18)
            .margin_end(18)
            .margin_bottom(10)
            .build();
        head.append(&title);
        head.append(&messages_scroll);
        let unsubscribe = gtk::Button::builder()
            .label("Unsubscribe")
            .action_name("win.unsubscribe")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        from.set_hexpand(true);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        line.append(&from);
        line.append(&unsubscribe);
        head.append(&line);
        head.append(&details);
        head.append(&attachments);
        head.append(&images);

        let text = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(18)
            .right_margin(18)
            .top_margin(8)
            .bottom_margin(18)
            .css_classes(["reader-text"])
            .build();
        let web = Web::new();
        let body = gtk::Stack::builder().vexpand(true).build();
        body.add_named(
            &gtk::ScrolledWindow::builder().child(&text).build(),
            Some("text"),
        );
        body.add_named(&web.widget, Some("web"));

        let open = gtk::Box::new(gtk::Orientation::Vertical, 0);
        open.append(&head);
        open.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        open.append(&body);
        let empty = adw::StatusPage::builder()
            .title("No Message Selected")
            .css_classes(["compact"])
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&open, Some("open"));

        let view = adw::ToolbarView::new();
        let header = adw::HeaderBar::builder().show_title(false).build();
        let buttons = gtk::Box::builder().spacing(6).visible(false).build();
        let answers = gio::Menu::new();
        answers.append(Some("Reply All"), Some("win.reply-all"));
        answers.append(Some("Forward"), Some("win.forward"));
        buttons.append(
            &adw::SplitButton::builder()
                .icon_name("satchel-reply-symbolic")
                .tooltip_text("Reply")
                .dropdown_tooltip("Reply All or Forward")
                .action_name("win.reply")
                .menu_model(&answers)
                .build(),
        );
        for (icon, text, action) in [
            ("satchel-archive-symbolic", "Archive", "win.archive"),
            ("satchel-trash-symbolic", "Delete", "win.delete"),
        ] {
            buttons.append(
                &gtk::Button::builder()
                    .icon_name(icon)
                    .tooltip_text(text)
                    .action_name(action)
                    .build(),
            );
        }
        let unread = gtk::Button::builder()
            .icon_name("satchel-unread-symbolic")
            .tooltip_text("Mark as Unread")
            .action_name("win.mark-unread")
            .build();
        buttons.append(&unread);
        let star = gtk::Button::builder().action_name("win.star").build();
        buttons.append(&star);
        let move_to = gtk::MenuButton::builder()
            .icon_name("satchel-folder-symbolic")
            .tooltip_text("Move to Folder")
            .build();
        buttons.append(&move_to);
        let more_menu = |narrow: bool| {
            let menu = gio::Menu::new();
            if narrow {
                menu.append(Some("Mark as Unread"), Some("win.mark-unread"));
            }
            for (label, action) in [("Mark as Spam", "win.spam"), ("Not Spam", "win.not-spam")] {
                let item = gio::MenuItem::new(Some(label), Some(action));
                item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
                menu.append_item(&item);
            }
            menu.append(Some("Save as File…"), Some("win.save-message"));
            menu
        };
        let more = gtk::MenuButton::builder()
            .icon_name("satchel-more-symbolic")
            .tooltip_text("More")
            .menu_model(&more_menu(false))
            .build();
        buttons.append(&more);
        let narrow_menu = more_menu(true);
        header.pack_start(&buttons);
        view.add_top_bar(&header);
        view.set_content(Some(&stack));

        let reader = Rc::new(Self {
            page: adw::NavigationPage::new(&view, "Message"),
            store,
            stack,
            title,
            messages,
            messages_scroll,
            from,
            from_label,
            unsubscribe,
            star,
            unread,
            more,
            narrow_menu,
            details,
            attachments,
            buttons,
            move_to,
            images,
            load,
            preferences,
            body,
            text,
            web,
            shown: RefCell::default(),
            current: Cell::default(),
            html: RefCell::default(),
        });
        make_links_clickable(&reader.text);
        let weak = Rc::downgrade(&reader);
        reader.load.connect_clicked(move |_| {
            if let Some(reader) = weak.upgrade() {
                reader.load_images();
            }
        });
        let weak = Rc::downgrade(&reader);
        reader.messages.connect_row_selected(move |_, row| {
            if let (Some(reader), Some(row)) = (weak.upgrade(), row) {
                let message = reader.shown.borrow().get(row.index() as usize).cloned();
                if let Some(message) = message {
                    reader.show_message(&message);
                }
            }
        });
        reader
    }

    /// In a narrow window not every button fits, so one moves into the menu.
    pub fn save_space(&self, narrow: &adw::Breakpoint) {
        narrow.add_setter(&self.unread, "visible", Some(&false.to_value()));
        narrow.add_setter(&self.more, "menu-model", Some(&self.narrow_menu.to_value()));
    }

    pub fn load_images(&self) {
        self.images.set_visible(false);
        if let Some(html) = &*self.html.borrow() {
            self.web.show(html, true);
        }
    }

    /// When the chosen message arrived.
    pub fn date(&self) -> Option<i64> {
        let shown = self.shown.borrow();
        let message = shown.iter().find(|m| Some(m.id) == self.current.get())?;
        Some(message.date)
    }

    /// Opens a menu by name, for screenshots.
    pub fn open_menu(&self, name: &str) {
        match name {
            "sender" => self.from.popup(),
            "trust" => self.load.popup(),
            _ => self.move_to.popup(),
        }
    }

    pub fn open_popover(&self) -> Option<gtk::Popover> {
        let menus = [
            self.from.popover(),
            self.load.popover(),
            self.move_to.popover(),
        ];
        menus.into_iter().flatten().find(|p| p.is_visible())
    }

    pub fn clear(&self) {
        self.buttons.set_visible(false);
        self.stack.set_visible_child_name("empty");
        self.web.clear();
        self.shown.take();
        self.current.set(None);
        self.html.take();
    }

    /// Shows a conversation, starting at its newest message. If it's already open, only new
    /// messages are added, and the one being read stays put.
    pub fn show(&self, account: &str, thread: &str, view: View) {
        let list = self.store.thread(account, thread, view).unwrap_or_default();
        let Some(newest) = list.last().cloned() else {
            return self.clear();
        };
        self.show_star(list.iter().any(|m| m.starred));
        let same = {
            let shown = self.shown.borrow();
            shown.len() == list.len() && shown.iter().zip(&list).all(|(a, b)| a.id == b.id)
        };
        if same {
            return;
        }
        let keep = self
            .current
            .get()
            .and_then(|id| list.iter().position(|m| m.id == id));
        self.title.set_text(subject(&newest.subject));
        // Emptying the list must not count as choosing a message.
        self.shown.take();
        self.messages.remove_all();
        for m in &list {
            self.messages.append(&message_row(m));
        }
        self.messages_scroll.set_visible(list.len() > 1);
        let choose = keep.unwrap_or(list.len() - 1);
        let message = list[choose].clone();
        self.shown.replace(list);
        self.stack.set_visible_child_name("open");
        self.buttons.set_visible(true);
        self.messages
            .select_row(self.messages.row_at_index(choose as i32).as_ref());
        self.scroll_to_chosen();
        self.show_message(&message);
    }

    fn show_star(&self, starred: bool) {
        let (icon, text) = if starred {
            ("satchel-starred-symbolic", "Remove Star")
        } else {
            ("satchel-star-symbolic", "Star")
        };
        self.star.set_icon_name(icon);
        self.star.set_tooltip_text(Some(text));
        if starred {
            self.star.add_css_class("starred");
        } else {
            self.star.remove_css_class("starred");
        }
    }

    #[cfg(test)]
    pub fn is_starred(&self) -> bool {
        self.star.has_css_class("starred")
    }

    /// Brings the chosen message into view in a long conversation, once the rows have a size.
    fn scroll_to_chosen(&self) {
        let (scroll, frames) = (self.messages_scroll.clone(), Cell::new(0));
        self.messages.add_tick_callback(move |list, _| {
            frames.set(frames.get() + 1);
            if frames.get() < 3 {
                return glib::ControlFlow::Continue;
            }
            if let Some(at) = list.selected_row().and_then(|r| r.compute_bounds(list)) {
                let (top, height) = (f64::from(at.y()), f64::from(at.height()));
                scroll.vadjustment().clamp_page(top, top + height);
            }
            glib::ControlFlow::Break
        });
    }

    fn show_message(&self, m: &StoredMessage) {
        if self.current.replace(Some(m.id)) == Some(m.id) {
            return;
        }
        // The real address is always visible, because the name can say anything.
        let from = if m.from_name == m.from_address {
            m.from_address.clone()
        } else {
            format!("{} <{}>", m.from_name, m.from_address)
        };
        self.from_label.set_text(&from);
        self.from
            .set_menu_model(Some(&sender_menu(&m.from_address)));
        let date = glib::DateTime::from_unix_local(m.date)
            .and_then(|d| d.format("%A %-d %B %Y, %H:%M"))
            .unwrap_or_default();
        self.details.set_text(&if m.recipients.is_empty() {
            date.to_string()
        } else {
            format!("To {}\n{date}", m.recipients)
        });

        let raw = self.store.raw(m.id).ok().flatten().unwrap_or_default();
        let body = message::body(&raw);
        self.attachments.remove_all();
        self.attachments.set_visible(!body.attachments.is_empty());
        for a in &body.attachments {
            self.attachments
                .append(&attachment::button(&self.store, m.id, a));
        }
        let remote = body.html.as_deref().is_some_and(message::has_remote_images);
        let spam = self.store.is_spam(m.id).unwrap_or(true);
        // Answering spam only tells its sender that someone is there.
        let way = unsubscribe::way(&raw).filter(|_| !spam);
        self.unsubscribe.set_visible(way.is_some());
        self.unsubscribe.set_tooltip_text(way.map(|way| match way {
            Way::Ask(_) => "Leave this mailing list",
            Way::Page(_) => "Leave this mailing list on its website",
            Way::Write(_) => "Leave this mailing list by sending a message",
        }));
        // Trust in a sender means nothing if this isn't really from them.
        let trusted = self.preferences.borrow().loads_images(&m.from_address)
            && !message::looks_forged(&raw)
            && !spam;
        self.images.set_visible(remote && !trusted);
        self.load.set_menu_model(Some(&trust_menu(&m.from_address)));
        match &body.html {
            Some(html) => {
                self.web.show(html, remote && trusted);
                self.body.set_visible_child_name("web");
            }
            None => {
                self.web.clear();
                show_text(&self.text, body.text.trim());
                self.body.set_visible_child_name("text");
            }
        }
        self.html.replace(body.html);
    }
}

/// A menu item that runs a window action on some text.
fn item(label: &str, action: &str, text: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&text.to_variant()));
    item
}

fn sender_menu(address: &str) -> gio::Menu {
    let menu = gio::Menu::new();
    let link = format!(
        "mailto:{}",
        glib::Uri::escape_string(address, Some("@"), false)
    );
    menu.append_item(&item("New Message", "win.compose", &link));
    menu.append_item(&item("Copy Address", "win.copy", address));
    menu
}

fn trust_menu(address: &str) -> gio::Menu {
    let menu = gio::Menu::new();
    let always = |who: &str| format!("Always Load From {who}");
    menu.append_item(&item(&always(address), "win.trust-images", address));
    if let Some((_, domain)) = address.rsplit_once('@')
        && !is_public_domain(domain)
    {
        let everyone = always(&format!("Everyone at {domain}"));
        menu.append_item(&item(&everyone, "win.trust-images", &format!("@{domain}")));
    }
    menu
}

fn message_row(m: &StoredMessage) -> gtk::ListBoxRow {
    let label = |text: &str, classes: &[&str]| {
        gtk::Label::builder()
            .label(text)
            .ellipsize(pango::EllipsizeMode::End)
            .xalign(0.0)
            .css_classes(classes.iter().map(|c| c.to_string()).collect::<Vec<_>>())
            .build()
    };
    let row = gtk::Box::builder()
        .spacing(10)
        .margin_start(10)
        .margin_end(10)
        .margin_top(7)
        .margin_bottom(7)
        .build();
    row.append(&label(
        &m.from_name,
        if m.seen {
            &["caption"]
        } else {
            &["caption-heading"]
        },
    ));
    let preview = label(&m.preview, &["caption", "dim-label"]);
    preview.set_hexpand(true);
    row.append(&preview);
    let date = glib::DateTime::from_unix_local(m.date)
        .and_then(|d| d.format("%-d %b, %H:%M"))
        .unwrap_or_default();
    let date = label(&date, &["caption", "dim-label", "numeric"]);
    date.set_ellipsize(pango::EllipsizeMode::None);
    row.append(&date);
    gtk::ListBoxRow::builder().child(&row).build()
}

/// Plain text with quoted lines dimmed and web addresses marked as links.
fn show_text(view: &gtk::TextView, text: &str) {
    let buffer = gtk::TextBuffer::new(None);
    let quote = gtk::TextTag::builder()
        .name("quote")
        .foreground_rgba(&{
            let mut colour = view.color();
            colour.set_alpha(0.6);
            colour
        })
        .build();
    let link = gtk::TextTag::builder()
        .name("link")
        .foreground_rgba(&adw::StyleManager::default().accent_color_rgba())
        .underline(pango::Underline::Single)
        .build();
    buffer.tag_table().add(&quote);
    buffer.tag_table().add(&link);
    for line in text.split_inclusive('\n') {
        let quoted = line.starts_with('>');
        let mut rest = line;
        while let Some((start, end)) = message::find_link(rest) {
            insert(&buffer, &rest[..start], quoted.then_some(&quote));
            insert(&buffer, &rest[start..end], Some(&link));
            rest = &rest[end..];
        }
        insert(&buffer, rest, quoted.then_some(&quote));
    }
    view.set_buffer(Some(&buffer));
}

fn insert(buffer: &gtk::TextBuffer, text: &str, tag: Option<&gtk::TextTag>) {
    let mut end = buffer.end_iter();
    match tag {
        Some(tag) => buffer.insert_with_tags(&mut end, text, &[tag]),
        None => buffer.insert(&mut end, text),
    }
}

fn make_links_clickable(view: &gtk::TextView) {
    let link_at = |view: &gtk::TextView, x: f64, y: f64| {
        let (x, y) = view.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let at = view.iter_at_location(x, y)?;
        let tag = view.buffer().tag_table().lookup("link")?;
        if !at.has_tag(&tag) {
            return None;
        }
        let (mut start, mut end) = (at, at);
        if !start.starts_tag(Some(&tag)) {
            start.backward_to_tag_toggle(Some(&tag));
        }
        end.forward_to_tag_toggle(Some(&tag));
        Some(start.text(&end).to_string())
    };
    let click = gtk::GestureClick::new();
    click.connect_released(move |gesture, _, x, y| {
        let Some(view) = gesture.widget().and_downcast::<gtk::TextView>() else {
            return;
        };
        if view.buffer().has_selection() {
            return;
        }
        if let Some(link) = link_at(&view, x, y) {
            open_link(&view, &link);
        }
    });
    view.add_controller(click);
    let motion = gtk::EventControllerMotion::new();
    motion.connect_motion(move |controller, x, y| {
        if let Some(view) = controller.widget().and_downcast::<gtk::TextView>() {
            let over = link_at(&view, x, y).is_some();
            view.set_cursor_from_name(Some(if over { "pointer" } else { "text" }));
        }
    });
    view.add_controller(motion);
}
