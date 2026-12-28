//! The reading pane: a conversation's messages, then the chosen one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, pango};
use satchel_core::message::{self, Attachment};
use satchel_core::store::{Store, StoredMessage};

use crate::list::subject;
use crate::web::{Web, open_link};

pub struct Reader {
    pub page: adw::NavigationPage,
    store: Rc<Store>,
    stack: gtk::Stack,
    title: gtk::Label,
    messages: gtk::ListBox,
    messages_scroll: gtk::ScrolledWindow,
    from: gtk::Label,
    details: gtk::Label,
    attachments: gtk::FlowBox,
    images: gtk::Box,
    body: gtk::Stack,
    text: gtk::TextView,
    web: Web,
    shown: RefCell<Vec<StoredMessage>>,
    current: Cell<Option<i64>>,
    html: RefCell<Option<String>>,
}

impl Reader {
    pub fn new(store: Rc<Store>) -> Rc<Self> {
        let label = |classes: &[&str]| {
            gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .selectable(true)
                .css_classes(classes.iter().map(|c| c.to_string()).collect::<Vec<_>>())
                .build()
        };
        let (title, from, details) = (
            label(&["title-3"]),
            label(&["heading"]),
            label(&["caption", "dim-label"]),
        );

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
        let attachments = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(6)
            .column_spacing(6)
            .row_spacing(6)
            .build();

        let images = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let note = gtk::Label::builder()
            .label("Remote images are blocked")
            .hexpand(true)
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        let load = gtk::Button::builder()
            .label("Load Images")
            .tooltip_text("The sender may be able to tell that you opened this")
            .css_classes(["flat", "caption"])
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
        head.append(&from);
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
        view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
        view.set_content(Some(&stack));

        let reader = Rc::new(Self {
            page: adw::NavigationPage::new(&view, "Message"),
            store,
            stack,
            title,
            messages,
            messages_scroll,
            from,
            details,
            attachments,
            images,
            body,
            text,
            web,
            shown: RefCell::default(),
            current: Cell::default(),
            html: RefCell::default(),
        });
        make_links_clickable(&reader.text);
        let weak = Rc::downgrade(&reader);
        load.connect_clicked(move |_| {
            if let Some(reader) = weak.upgrade() {
                reader.images.set_visible(false);
                if let Some(html) = &*reader.html.borrow() {
                    reader.web.show(html, true);
                }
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

    pub fn clear(&self) {
        self.stack.set_visible_child_name("empty");
        self.web.clear();
        self.shown.take();
        self.current.set(None);
        self.html.take();
    }

    /// Shows a conversation, starting at its newest message. If it's already open, only new
    /// messages are added, and the one being read stays put.
    pub fn show(&self, account: &str, thread: &str) {
        let list = self.store.thread(account, thread).unwrap_or_default();
        let Some(newest) = list.last().cloned() else {
            return self.clear();
        };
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
        self.messages
            .select_row(self.messages.row_at_index(choose as i32).as_ref());
        self.scroll_to_chosen();
        self.show_message(&message);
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
        self.from.set_text(&from);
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
            self.attachments.append(&self.attachment_button(m.id, a));
        }
        let remote = body.html.as_deref().is_some_and(message::has_remote_images);
        self.images.set_visible(remote);
        match &body.html {
            Some(html) => {
                self.web.show(html, false);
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

    fn attachment_button(&self, message: i64, a: &Attachment) -> gtk::Button {
        let content = adw::ButtonContent::builder()
            .icon_name("document-save-symbolic")
            .label(format!("{} ({})", a.name, glib::format_size(a.size as u64)))
            .build();
        let button = gtk::Button::builder()
            .child(&content)
            .tooltip_text("Save…")
            .build();
        let (store, a) = (self.store.clone(), a.clone());
        button.connect_clicked(move |button| {
            let window = button.root().and_downcast::<gtk::Window>();
            let dialog = gtk::FileDialog::builder().initial_name(&a.name).build();
            let (store, index, parent) = (store.clone(), a.index, window.clone());
            dialog.save(window.as_ref(), gio::Cancellable::NONE, move |file| {
                // An error here only means the dialog was closed.
                let Ok(file) = file else { return };
                let data = store
                    .raw(message)
                    .ok()
                    .flatten()
                    .and_then(|raw| message::attachment(&raw, index))
                    .unwrap_or_default();
                let after = move |result: Result<_, (_, glib::Error)>| {
                    if let Err((_, e)) = result {
                        let dialog = adw::AlertDialog::new(
                            Some("Couldn't Save Attachment"),
                            Some(e.message()),
                        );
                        dialog.add_response("close", "Close");
                        dialog.present(parent.as_ref());
                    }
                };
                file.replace_contents_async(
                    data,
                    None,
                    false,
                    gio::FileCreateFlags::REPLACE_DESTINATION,
                    gio::Cancellable::NONE,
                    after,
                );
            });
        });
        button
    }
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
        while let Some((start, end)) = find_link(rest) {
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

/// The byte range of the first web address in `text`.
fn find_link(text: &str) -> Option<(usize, usize)> {
    let start = ["https://", "http://"]
        .iter()
        .filter_map(|s| text.find(s))
        .min()?;
    let stop = |c: char| c.is_whitespace() || "<>\"".contains(c);
    let link = &text[start..];
    let link = &link[..link.find(stop).unwrap_or(link.len())];
    // Punctuation at the end belongs to the sentence, unless it closes a bracket in the link.
    let mut link = link.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
    if link.ends_with(')') && !link.contains('(') {
        link = link.trim_end_matches(')');
    }
    Some((start, start + link.len()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_end_where_people_expect() {
        let link = |t: &'static str| find_link(t).map(|(a, b)| &t[a..b]);
        assert_eq!(
            link("See https://a.example/x."),
            Some("https://a.example/x")
        );
        assert_eq!(link("(http://a.example)"), Some("http://a.example"));
        assert_eq!(
            link("<https://a.example/B_(c)>"),
            Some("https://a.example/B_(c)")
        );
        assert_eq!(link("no links"), None);
    }
}
