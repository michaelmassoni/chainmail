//! The window for writing a message. It's saved as you go, in case something goes wrong, and closing
//! it asks whether to keep that as a draft.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use satchel_core::accounts::Account;
use satchel_core::compose::{self, Draft, File};
use satchel_core::store::Store;

use crate::web::Web;
use crate::window::App;

/// Most servers stop at 25 MB, and attachments grow by a third on the way.
const LARGE: u64 = 18_000_000;

pub struct Composer {
    app: Rc<App>,
    pub window: adw::Window,
    pub id: Cell<Option<i64>>,
    from: gtk::DropDown,
    /// What each choice in `from` means: an account and an address. After these come the choices
    /// for typing another address.
    senders: RefCell<Vec<(Account, String)>>,
    chosen: Cell<u32>,
    pub to: gtk::Entry,
    cc: gtk::Entry,
    bcc: gtk::Entry,
    subject: gtk::Entry,
    pub body: gtk::TextView,
    files: adw::WrapBox,
    /// The message being forwarded, below the text.
    original: gtk::Box,
    preview: Web,
    /// The parts of the draft that aren't shown, such as what it replies to.
    draft: RefCell<Draft>,
    save_due: Cell<bool>,
    /// The message and its files as they were when it opened.
    opened: RefCell<Option<(Draft, Vec<i64>)>>,
    /// It was a draft already, and not started just now.
    reopened: bool,
    asking: Cell<bool>,
    /// Set once there's nothing left to save.
    finished: Cell<bool>,
}

impl App {
    /// Starts a message. For forwarding, `files` are copied in, and `original` goes along below
    /// the text.
    pub fn compose(
        self: &Rc<Self>,
        draft: Draft,
        account: &Account,
        files: &[File],
        original: Option<&[u8]>,
    ) {
        let composer = Composer::new(self, draft, account, None);
        for file in files {
            composer.attach(file);
        }
        if let Some(raw) = original {
            composer.include(raw);
        }
        composer.opened.replace(Some(composer.state()));
        composer.window.present();
    }

    /// The account to write from when there's nothing to go by: that of the folder being shown,
    /// or else the first.
    pub fn default_account(&self) -> Option<Account> {
        let shown = self.shown_account();
        let accounts = self.accounts.borrow();
        accounts
            .iter()
            .find(|a| Some(a.id()) == shown)
            .or_else(|| accounts.first())
            .cloned()
    }

    /// Starts a message from a `mailto:` link, or a blank one from an empty string.
    pub fn compose_link(self: &Rc<Self>, link: &str) {
        match self.default_account() {
            Some(account) => self.compose(compose::mailto(&account, link), &account, &[], None),
            None => crate::setup::open(self, None),
        }
    }

    /// Opens a draft or unsent message again.
    pub fn edit(self: &Rc<Self>, id: i64) {
        let open = self
            .composers
            .borrow()
            .iter()
            .find(|c| c.id.get() == Some(id))
            .cloned();
        if let Some(composer) = open {
            return composer.window.present();
        }
        let message = self.store.outgoing(id).ok().flatten();
        let Some(message) = message else { return };
        match self.store.reopen(id) {
            Ok(true) => {}
            Ok(false) => return self.say("It's being sent right now"),
            Err(e) => return self.alert("Couldn't Open the Message", &e.to_string()),
        }
        let account = self
            .accounts
            .borrow()
            .iter()
            .find(|a| a.id() == message.account)
            .cloned();
        if let Some(account) = account {
            let problem = message.problem.clone();
            let composer = Composer::new(self, message.draft, &account, Some((id, problem)));
            composer.opened.replace(Some(composer.state()));
            composer.window.present();
        }
        self.refresh();
    }
}

impl Composer {
    fn new(
        app: &Rc<App>,
        draft: Draft,
        account: &Account,
        existing: Option<(i64, Option<String>)>,
    ) -> Rc<Self> {
        let entry = |label: &str| {
            let entry = gtk::Entry::builder().has_frame(false).hexpand(true).build();
            entry.update_property(&[gtk::accessible::Property::Label(label)]);
            entry
        };
        let (to, cc, bcc) = (entry("To"), entry("Cc"), entry("Bcc"));
        let subject = entry("Subject");
        let from = gtk::DropDown::builder()
            .hexpand(true)
            .css_classes(["sender-choice"])
            .build();

        let more = gtk::Button::builder()
            .label("Cc/Bcc")
            .valign(gtk::Align::Center)
            .build();
        let to_row = field("To", &to);
        to_row.append(&more);
        let copies = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for (label, entry) in [("Cc", &cc), ("Bcc", &bcc)] {
            copies.append(&field(label, entry));
            copies.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        let show_copies = !draft.cc.is_empty() || !draft.bcc.is_empty();
        copies.set_visible(show_copies);
        more.set_visible(!show_copies);
        let (rows, first) = (copies.clone(), cc.clone());
        more.connect_clicked(move |more| {
            rows.set_visible(true);
            more.set_visible(false);
            first.grab_focus();
        });

        let body = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .left_margin(18)
            .right_margin(18)
            .top_margin(12)
            .bottom_margin(18)
            .css_classes(["reader-text"])
            .build();
        let files = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .visible(false)
            .build();

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let line = || gtk::Separator::new(gtk::Orientation::Horizontal);
        content.append(&field("From", &from));
        content.append(&line());
        content.append(&to_row);
        content.append(&line());
        content.append(&copies);
        content.append(&field("Subject", &subject));
        content.append(&line());
        content.append(&files);
        content.append(
            &gtk::ScrolledWindow::builder()
                .child(&body)
                .vexpand(true)
                .build(),
        );

        let original = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .visible(false)
            .build();
        let about = gtk::Box::builder()
            .margin_start(18)
            .margin_end(10)
            .css_classes(["field"])
            .build();
        let answers = draft.answers;
        about.append(
            &gtk::Label::builder()
                .label(if answers {
                    "Original message"
                } else {
                    "Forwarded message"
                })
                .hexpand(true)
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
        about.append(
            &gtk::Button::builder()
                .label("Quote as Text")
                .tooltip_text("Put it in the message as plain text, to answer between its lines")
                .valign(gtk::Align::Center)
                .margin_end(6)
                .visible(answers)
                .action_name("compose.quote-as-text")
                .build(),
        );
        about.append(
            &gtk::Button::builder()
                .label("Leave Out")
                .valign(gtk::Align::Center)
                .action_name("compose.leave-out")
                .build(),
        );
        let preview = Web::new();
        original.append(&line());
        original.append(&about);
        original.append(&preview.widget);
        content.append(&original);

        let header = adw::HeaderBar::new();
        let attach = gtk::Button::builder()
            .icon_name("satchel-attachment-symbolic")
            .tooltip_text("Attach Files")
            .action_name("compose.attach")
            .build();
        let discard = gtk::Button::builder()
            .icon_name("satchel-trash-symbolic")
            .tooltip_text("Discard")
            .action_name("compose.discard")
            .build();
        let send = gtk::Button::builder()
            .label("Send")
            .tooltip_text("Send (Ctrl+Enter)")
            .action_name("compose.send")
            .css_classes(["suggested-action"])
            .build();
        header.pack_start(&attach);
        header.pack_start(&discard);
        header.pack_end(&send);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        let id = existing.as_ref().map(|(id, _)| *id);
        if let Some(problem) = existing.and_then(|(_, problem)| problem) {
            let banner = adw::Banner::builder()
                .title(&problem)
                .use_markup(false)
                .revealed(true)
                .build();
            view.add_top_bar(&banner);
        }
        view.set_content(Some(&content));
        let window = adw::Window::builder()
            .title("New Message")
            .default_width(640)
            .default_height(600)
            .width_request(340)
            .content(&view)
            .build();
        if let Some(app) = app.window.application() {
            window.set_application(Some(&app));
        }

        to.set_text(&draft.to);
        cc.set_text(&draft.cc);
        bcc.set_text(&draft.bcc);
        subject.set_text(&draft.subject);
        body.buffer().set_text(&draft.body);
        body.buffer().place_cursor(&body.buffer().start_iter());
        let this = Rc::new(Self {
            app: app.clone(),
            window,
            id: Cell::new(id),
            from,
            senders: RefCell::default(),
            chosen: Cell::default(),
            to,
            cc,
            bcc,
            subject,
            body,
            files,
            original,
            preview,
            draft: RefCell::new(draft),
            opened: RefCell::default(),
            reopened: id.is_some(),
            asking: Cell::default(),
            save_due: Cell::default(),
            finished: Cell::default(),
        });
        this.fill_senders(account);
        this.connect();
        this.show_files();
        this.show_original();
        this.show_title();
        if this.to.text().is_empty() {
            this.to.grab_focus();
        } else {
            this.body.grab_focus();
        }
        app.composers.borrow_mut().push(this.clone());
        this
    }

    fn connect(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();
        let action = |name: &str, run: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    run(&this);
                }
            });
            actions.add_action(&action);
        };
        action("send", Self::send);
        action("attach", Self::choose_files);
        action("discard", Self::discard);
        action("leave-out", Self::leave_out);
        action("quote-as-text", Self::quote_as_text);
        self.window.insert_action_group("compose", Some(&actions));
        let shortcuts = gtk::ShortcutController::new();
        // Before the text box, which would otherwise insert a line.
        shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
        for (keys, action) in [
            ("<Control>Return", "compose.send"),
            ("<Control>KP_Enter", "compose.send"),
            ("<Control>w", "window.close"),
        ] {
            shortcuts.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(keys),
                Some(gtk::NamedAction::new(action)),
            ));
        }
        self.window.add_controller(shortcuts);

        for entry in [&self.to, &self.cc, &self.bcc] {
            suggest(entry, &self.app.store);
        }
        for entry in [&self.to, &self.cc, &self.bcc, &self.subject] {
            let weak = Rc::downgrade(self);
            entry.connect_changed(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.show_title();
                    this.save_soon();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.body.buffer().connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.save_soon();
            }
        });
        let weak = Rc::downgrade(self);
        self.from.connect_selected_notify(move |from| {
            if let Some(this) = weak.upgrade() {
                this.choose_sender(from.selected());
            }
        });
        let files = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        // Otherwise the text box would take the file names as text.
        files.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        files.connect_drop(move |_, value, _, _| {
            let (Some(this), Ok(list)) = (weak.upgrade(), value.get::<gdk::FileList>()) else {
                return false;
            };
            this.read_files(list.files());
            true
        });
        self.window.add_controller(files);

        let weak = Rc::downgrade(self);
        self.window
            .connect_close_request(move |_| match weak.upgrade() {
                Some(this) => this.closing(),
                None => glib::Propagation::Proceed,
            });
    }

    fn show_title(&self) {
        let subject = self.subject.text();
        self.window.set_title(Some(if subject.trim().is_empty() {
            "New Message"
        } else {
            &subject
        }));
    }

    /// Lists every address that can send: each account, and for a catch-all domain the ones
    /// used before.
    fn fill_senders(&self, account: &Account) {
        let accounts = self.app.accounts.borrow().clone();
        let current = self.draft.borrow().from.clone();
        let mut senders: Vec<(Account, String)> = Vec::new();
        for a in &accounts {
            let mut addresses = vec![a.address.clone()];
            if a.settings.any_address {
                addresses.extend(self.app.store.sent_from(&a.id()).unwrap_or_default());
            }
            if a.id() == account.id() {
                addresses.push(current.clone());
            }
            for address in addresses {
                let known = senders
                    .iter()
                    .any(|(_, known)| known.eq_ignore_ascii_case(&address));
                if !known && compose::can_send_from(a, &address) {
                    senders.push((a.clone(), address));
                }
            }
        }
        let names = gtk::StringList::default();
        for (_, address) in &senders {
            names.append(address);
        }
        for a in accounts.iter().filter(|a| a.settings.any_address) {
            names.append(&format!("Other address at {}…", domain(&a.address)));
        }
        let position = |address: &str| {
            senders
                .iter()
                .position(|(_, a)| a.eq_ignore_ascii_case(address))
        };
        let selected = position(&current)
            .or_else(|| position(&account.address))
            .unwrap_or(0) as u32;
        self.chosen.set(selected);
        self.senders.replace(senders);
        self.from.set_model(Some(&names));
        self.from.set_selected(selected);
    }

    fn sender(&self) -> (Account, String) {
        self.senders.borrow()[self.chosen.get() as usize].clone()
    }

    fn choose_sender(self: &Rc<Self>, selected: u32) {
        let senders = self.senders.borrow().len() as u32;
        if selected == self.chosen.get() || selected == gtk::INVALID_LIST_POSITION {
            return;
        }
        if selected >= senders {
            self.from.set_selected(self.chosen.get());
            let account = self
                .app
                .accounts
                .borrow()
                .iter()
                .filter(|a| a.settings.any_address)
                .nth((selected - senders) as usize)
                .cloned();
            if let Some(account) = account {
                self.ask_sender(account);
            }
            return;
        }
        let (old, _) = self.sender();
        self.chosen.set(selected);
        let (new, _) = self.sender();
        if old.id() != new.id() {
            let text = self.text();
            let changed =
                compose::swap_signature(&text, &old.settings.signature, &new.settings.signature);
            if changed != text {
                let buffer = self.body.buffer();
                let at = buffer.cursor_position();
                buffer.set_text(&changed);
                buffer.place_cursor(&buffer.iter_at_offset(at));
            }
        }
        self.save_soon();
    }

    fn ask_sender(self: &Rc<Self>, account: Account) {
        let name = adw::EntryRow::builder()
            .title(format!("Name before @{}", domain(&account.address)))
            .activates_default(true)
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&name);
        let dialog = adw::AlertDialog::builder()
            .heading("Send From Another Address")
            .extra_child(&group)
            .default_response("use")
            .close_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("use", "Use")]);
        dialog.set_response_appearance("use", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("use", false);
        let whole = {
            let account = account.clone();
            move |typed: &str| {
                let typed = typed.trim();
                let address = if typed.contains('@') {
                    typed.to_owned()
                } else {
                    format!("{typed}@{}", domain(&account.address))
                };
                compose::can_send_from(&account, &address).then_some(address)
            }
        };
        let (weak, check) = (dialog.downgrade(), whole.clone());
        name.connect_changed(move |name| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("use", check(&name.text()).is_some());
            }
        });
        dialog.set_focus(Some(&name));
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("use"), move |_, _| {
            if let (Some(this), Some(address)) = (weak.upgrade(), whole(&name.text())) {
                this.send_from(&account, address);
            }
        });
        dialog.present(Some(&self.window));
    }

    pub fn send_from(self: &Rc<Self>, account: &Account, address: String) {
        let (old, _) = self.sender();
        self.draft.borrow_mut().from = address;
        // The list is rebuilt around the new address, then the old account's signature goes.
        self.fill_senders(account);
        let now = self.chosen.get();
        let before = self
            .senders
            .borrow()
            .iter()
            .position(|(a, _)| a.id() == old.id());
        if let Some(before) = before {
            self.chosen.set(before as u32);
            self.choose_sender(now);
        }
        self.save_soon();
    }

    fn text(&self) -> String {
        let buffer = self.body.buffer();
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .into()
    }

    pub fn current(&self) -> Draft {
        Draft {
            from: self.sender().1,
            to: self.to.text().into(),
            cc: self.cc.text().into(),
            bcc: self.bcc.text().into(),
            subject: self.subject.text().into(),
            body: self.text(),
            ..self.draft.borrow().clone()
        }
    }

    fn is_blank(&self) -> bool {
        self.current().is_blank(&self.sender().0.settings.signature)
            && self.files.first_child().is_none()
    }

    fn save_soon(self: &Rc<Self>) {
        if self.save_due.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(2), move || {
            if let Some(this) = weak.upgrade() {
                this.save_due.set(false);
                // If this fails, closing or sending tries again and says why.
                if !this.finished.get() && (this.id.get().is_some() || !this.is_blank()) {
                    let _ = this.save();
                }
            }
        });
    }

    /// Saves the draft and returns its ID.
    fn save(&self) -> satchel_core::Result<i64> {
        let (id, _) =
            self.app
                .store
                .save_draft(self.id.get(), &self.sender().0.id(), &self.current())?;
        self.id.set(Some(id));
        self.app.refresh();
        Ok(id)
    }

    fn state(&self) -> (Draft, Vec<i64>) {
        let files = self
            .id
            .get()
            .and_then(|id| self.app.store.attached(id).ok());
        let files = files.unwrap_or_default().into_iter().map(|(id, ..)| id);
        (self.current(), files.collect())
    }

    /// Whether closing it would leave something of yours undecided.
    pub fn is_unsaved(&self) -> bool {
        !self.finished.get() && !self.is_blank() && *self.opened.borrow() != Some(self.state())
    }

    /// Closes it without asking. What was written is saved, but nothing is left behind of a message
    /// that was only opened. False if it couldn't be saved.
    pub fn keep(self: &Rc<Self>) -> bool {
        let worth_keeping = !self.is_blank() && (self.reopened || self.is_unsaved());
        let result = match self.id.get() {
            _ if worth_keeping => self.save().map(|_| self.app.say("Draft saved in Unsent")),
            Some(id) => self.app.store.discard(id).map(drop),
            None => Ok(()),
        };
        if let Err(e) = result {
            self.alert("Couldn't Save the Draft", &e.to_string());
            self.app.draft_answered(false);
            return false;
        }
        self.close();
        true
    }

    fn closing(self: &Rc<Self>) -> glib::Propagation {
        if self.finished.get() {
            return glib::Propagation::Proceed;
        }
        if !self.is_unsaved() {
            self.keep();
            return glib::Propagation::Stop;
        }
        if self.asking.replace(true) {
            return glib::Propagation::Stop;
        }
        let dialog = adw::AlertDialog::new(
            Some("Save as a Draft?"),
            Some("If you discard this message, it will be deleted from this computer."),
        );
        dialog.add_responses(&[
            ("cancel", "Keep Writing"),
            ("discard", "Discard"),
            ("save", "Save Draft"),
        ]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, answer| {
            let Some(this) = weak.upgrade() else { return };
            this.asking.set(false);
            match answer {
                "save" => drop(this.keep()),
                "discard" => this.delete(),
                _ => this.app.draft_answered(false),
            }
        });
        // Shown during the closing itself, it would be closed right away.
        let window = self.window.clone();
        glib::timeout_add_local_once(Duration::ZERO, move || dialog.present(Some(&window)));
        glib::Propagation::Stop
    }

    /// Deletes it and closes the window.
    fn delete(&self) {
        match self.id.get().map(|id| self.app.store.discard(id)) {
            Some(Err(e)) => {
                self.alert("Couldn't Discard the Message", &e.to_string());
                self.app.draft_answered(false);
            }
            _ => self.close(),
        }
    }

    /// Closes the window, without saving.
    fn close(&self) {
        self.finished.set(true);
        self.app
            .composers
            .borrow_mut()
            .retain(|c| c.window != self.window);
        self.window.destroy();
        self.app.refresh();
        self.app.draft_answered(true);
    }

    fn discard(self: &Rc<Self>) {
        if self.is_blank() {
            return self.window.close();
        }
        let dialog = adw::AlertDialog::new(
            Some("Discard Message?"),
            Some("It will be deleted from this computer."),
        );
        dialog.add_responses(&[("cancel", "Keep"), ("discard", "Discard")]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("discard"), move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.delete();
            }
        });
        dialog.present(Some(&self.window));
    }

    fn send(self: &Rc<Self>) {
        let size: u64 = self
            .id
            .get()
            .and_then(|id| self.app.store.attached(id).ok())
            .unwrap_or_default()
            .iter()
            .map(|(_, _, size)| size)
            .sum();
        if size <= LARGE {
            return self.send_now();
        }
        let dialog = adw::AlertDialog::new(
            Some("Send Large Message?"),
            Some("Most mail servers refuse messages over 25 MB."),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("send", "Send Anyway")]);
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("send"), move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.send_now();
            }
        });
        dialog.present(Some(&self.window));
    }

    fn send_now(self: &Rc<Self>) {
        let store = &self.app.store;
        // Before this one is held, or it would be let go along with the last.
        self.app.settle();
        let work = || {
            let id = self.save()?;
            // Unchanged since an earlier try, it keeps its ID.
            let message_id = store.outgoing(id)?.and_then(|m| m.message_id);
            let name = self.sender().0.settings.name;
            let original = store.original(id)?;
            let built = compose::build(
                &self.current(),
                &name,
                store.files(id)?,
                original.as_deref(),
                message_id,
            )?;
            Ok::<_, satchel_core::Error>((id, store.queue(id, &built)?))
        };
        match work() {
            Ok((id, true)) => {
                self.close();
                self.app.sending(id);
            }
            Ok((_, false)) => self.close(), // it had already gone
            Err(e) => self.alert("Can't Send Yet", &sentence(&e.to_string())),
        }
    }

    fn alert(&self, title: &str, text: &str) {
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_response("close", "Close");
        dialog.present(Some(&self.window));
    }

    fn choose_files(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        gtk::FileDialog::builder()
            .title("Attach Files")
            .build()
            .open_multiple(Some(&self.window), gio::Cancellable::NONE, move |list| {
                // An error here only means the dialog was closed.
                if let (Some(this), Ok(list)) = (weak.upgrade(), list) {
                    this.read_files(list.iter::<gio::File>().flatten().collect());
                }
            });
    }

    fn read_files(self: &Rc<Self>, list: Vec<gio::File>) {
        for file in list {
            let weak = Rc::downgrade(self);
            let name = file
                .basename()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "attachment".into());
            file.load_contents_async(gio::Cancellable::NONE, move |result| {
                let Some(this) = weak.upgrade() else { return };
                match result {
                    Ok((data, _)) => {
                        let (kind, _) = gio::content_type_guess(Some(&name), &data[..]);
                        let kind = gio::content_type_get_mime_type(&kind)
                            .unwrap_or_else(|| "application/octet-stream".into());
                        this.attach(&File {
                            name,
                            kind: kind.into(),
                            data: data.to_vec(),
                        });
                    }
                    Err(e) => this.alert(&format!("Couldn't Attach {name}"), e.message()),
                }
            });
        }
    }

    fn attach(self: &Rc<Self>, file: &File) {
        let result = self.save().and_then(|id| self.app.store.attach(id, file));
        if let Err(e) = result {
            self.alert(&format!("Couldn't Attach {}", file.name), &e.to_string());
        }
        self.show_files();
    }

    fn include(&self, raw: &[u8]) {
        let kept = self
            .save()
            .and_then(|id| self.app.store.set_original(id, Some(raw)));
        if let Err(e) = kept {
            self.draft.borrow_mut().intro = None;
            self.alert("Couldn't Include the Message", &e.to_string());
        }
        self.show_original();
    }

    fn leave_out(self: &Rc<Self>) {
        self.draft.borrow_mut().intro = None;
        let done = self
            .save()
            .and_then(|id| self.app.store.set_original(id, None));
        if let Err(e) = done {
            self.alert("Couldn't Save the Draft", &e.to_string());
        }
        self.show_original();
    }

    /// Gives up the original's formatting, so it can be edited and answered line by line.
    fn quote_as_text(self: &Rc<Self>) {
        let raw = self
            .id
            .get()
            .and_then(|id| self.app.store.original(id).ok()?);
        let intro = self.draft.borrow().intro.clone();
        if let (Some(raw), Some(intro)) = (raw, intro) {
            let buffer = self.body.buffer();
            let quote = compose::quote_as_text(&intro, &raw);
            buffer.insert(&mut buffer.end_iter(), &quote);
            buffer.place_cursor(&buffer.start_iter());
            self.leave_out();
            self.body.grab_focus();
        }
    }

    fn show_original(&self) {
        let included = self.draft.borrow().intro.is_some();
        let raw = self.id.get().filter(|_| included);
        let raw = raw.and_then(|id| self.app.store.original(id).ok().flatten());
        let html = raw.and_then(|raw| satchel_core::message::body(&raw).html);
        self.original.set_visible(html.is_some());
        match html {
            Some(html) => self.preview.show(&html, false),
            None => self.preview.clear(),
        }
    }

    fn show_files(self: &Rc<Self>) {
        while let Some(child) = self.files.first_child() {
            self.files.remove(&child);
        }
        let list = self.id.get().map(|id| self.app.store.attached(id));
        let list = list.and_then(Result::ok).unwrap_or_default();
        self.files.set_visible(!list.is_empty());
        for (file, name, size) in list {
            let chip = gtk::Box::builder()
                .spacing(6)
                .css_classes(["card", "file"])
                .build();
            chip.append(&gtk::Image::from_icon_name("satchel-attachment-symbolic"));
            chip.append(
                &gtk::Label::builder()
                    .label(format!("{name} ({})", glib::format_size(size)))
                    .ellipsize(pango::EllipsizeMode::Middle)
                    .build(),
            );
            let remove = gtk::Button::builder()
                .icon_name("window-close-symbolic")
                .tooltip_text("Remove")
                .css_classes(["flat", "circular", "toggle-folders"])
                .valign(gtk::Align::Center)
                .build();
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade()
                    && let Some(id) = this.id.get()
                {
                    if let Err(e) = this.app.store.detach(id, file) {
                        this.alert("Couldn't Remove the File", &e.to_string());
                    }
                    this.show_files();
                }
            });
            chip.append(&remove);
            self.files.append(&chip);
        }
    }
}

fn domain(address: &str) -> &str {
    address.rsplit_once('@').map_or("", |(_, d)| d)
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    format!("{}{}.", first.unwrap_or_default(), chars.as_str())
}

/// One line of the form: a label and what goes with it.
fn field(label: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::builder()
        .spacing(6)
        .margin_start(18)
        .margin_end(10)
        .css_classes(["field"])
        .build();
    row.append(
        &gtk::Label::builder()
            .label(label)
            .width_chars(7)
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build(),
    );
    row.append(widget);
    row
}

/// Suggests people while typing in an address field.
fn suggest(entry: &gtk::Entry, store: &Rc<Store>) {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Browse)
        .css_classes(["navigation-sidebar"])
        .build();
    let popover = gtk::Popover::builder()
        .child(&list)
        .autohide(false)
        .has_arrow(false)
        .can_focus(false)
        .halign(gtk::Align::Start)
        .css_classes(["suggestions"])
        .build();
    popover.set_parent(entry);
    let owned = popover.clone();
    entry.connect_destroy(move |_| owned.unparent());

    let found: Rc<RefCell<Vec<String>>> = Rc::default();
    let filling = Rc::new(Cell::new(false));
    let choose = {
        let (found, filling) = (found.clone(), filling.clone());
        let (entry, popover) = (entry.downgrade(), popover.downgrade());
        move |n: i32| {
            let (Some(entry), Some(popover)) = (entry.upgrade(), popover.upgrade()) else {
                return;
            };
            let Some(person) = found.borrow().get(n as usize).cloned() else {
                return;
            };
            let (text, cursor) = complete(&entry.text(), entry.position() as usize, &person);
            filling.set(true);
            entry.set_text(&text);
            entry.set_position(cursor as i32);
            filling.set(false);
            popover.popdown();
        }
    };
    let pick = choose.clone();
    list.connect_row_activated(move |_, row| pick(row.index()));

    let (rows, pop, people, store) = (list.clone(), popover.downgrade(), found, store.clone());
    entry.connect_changed(move |entry| {
        let Some(popover) = pop.upgrade() else { return };
        // Only while typing, not when a draft is being filled in.
        let typing = entry.delegate().is_some_and(|d| d.is_focus());
        if filling.get() || !typing {
            return;
        }
        // The cursor only moves once this has finished.
        let (entry, rows, people, store) =
            (entry.clone(), rows.clone(), people.clone(), store.clone());
        glib::idle_add_local_once(move || {
            let text = entry.text();
            let (_, token, _) = around(&text, entry.position() as usize);
            let token = token.trim();
            let list = if token.is_empty() {
                Vec::new()
            } else {
                store.people(token).unwrap_or_default()
            };
            rows.remove_all();
            let mut kept = Vec::new();
            for (name, address) in list {
                if compose::includes(&text, &address) {
                    continue;
                }
                let person = compose::person(&name, &address);
                rows.append(
                    &gtk::Label::builder()
                        .label(&person)
                        .xalign(0.0)
                        .ellipsize(pango::EllipsizeMode::End)
                        .max_width_chars(50)
                        .build(),
                );
                kept.push(person);
            }
            rows.select_row(rows.row_at_index(0).as_ref());
            if kept.is_empty() {
                popover.popdown();
            } else {
                popover.popup();
            }
            people.replace(kept);
        });
    });

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let pop = popover.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(popover) = pop.upgrade().filter(|p| p.is_visible()) else {
            return glib::Propagation::Proceed;
        };
        let at = list.selected_row().map_or(0, |r| r.index());
        match key {
            gdk::Key::Down | gdk::Key::Up => {
                let to = if key == gdk::Key::Down {
                    at + 1
                } else {
                    at - 1
                };
                if let Some(row) = list.row_at_index(to) {
                    list.select_row(Some(&row));
                }
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::Tab => choose(at),
            gdk::Key::Escape => popover.popdown(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    entry.add_controller(keys);
    let focus = gtk::EventControllerFocus::new();
    let pop = popover.downgrade();
    focus.connect_leave(move |_| {
        if let Some(popover) = pop.upgrade() {
            popover.popdown();
        }
    });
    entry.add_controller(focus);
}

/// The address being typed at `cursor` (in characters), with what's before and after it.
fn around(text: &str, cursor: usize) -> (&str, &str, &str) {
    let at = text
        .char_indices()
        .nth(cursor)
        .map_or(text.len(), |(i, _)| i);
    let start = at - compose::split(&text[..at]).last().map_or(0, |t| t.len());
    let end = start
        + compose::split(&text[start..])
            .first()
            .map_or(0, |t| t.len());
    (&text[..start], &text[start..end], &text[end..])
}

/// Puts a chosen person in place of what was typed. Returns the text and cursor position.
fn complete(text: &str, cursor: usize, person: &str) -> (String, usize) {
    let (before, _, after) = around(text, cursor);
    let mut out = before.trim_end().to_owned();
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(person);
    out.push_str(", ");
    let cursor = out.chars().count();
    out.push_str(after.trim_start_matches([',', ';', ' ']));
    (out, cursor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::Answer;
    use satchel_core::store::{OutgoingState, Role, View};

    fn wait(ms: u64) {
        let end = std::time::Instant::now() + Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn writing_saves_sends_and_can_be_undone() {
        assert!(
            std::env::var_os("SATCHEL_DATA").is_some(),
            "run build-aux/ui-tests.sh, or this would open your real mail"
        );
        let app = adw::Application::builder()
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let this = crate::window::open(&app, std::time::Instant::now(), true).unwrap();
        wait(300);
        let composer = || {
            let list = this.composers.borrow();
            list.last().unwrap().clone()
        };
        // Answers the question about saving, which must be there.
        let answer = |c: &Rc<Composer>, response: &str| {
            if c.window.visible_dialog().is_none() {
                c.window.close();
                wait(100);
            }
            let dialog = c.window.visible_dialog().expect("it asks");
            dialog.emit_by_name_with_details::<()>(
                "response",
                glib::Quark::from_str(response),
                &[&response],
            );
            dialog.force_close();
        };
        let press = |c: &Composer, name: &str| {
            WidgetExt::activate_action(&c.window, name, None).unwrap();
        };

        // A blank message leaves nothing behind.
        this.compose_link("");
        composer().window.close();
        assert!(this.composers.borrow().is_empty());
        assert!(this.store.unsent().unwrap().is_empty());

        // So does one that was only opened, and one that's discarded.
        this.compose_link("mailto:bob@example.com");
        composer().window.close();
        assert!(this.composers.borrow().is_empty());
        this.compose_link("mailto:bob@example.com");
        let c = composer();
        c.body.buffer().set_text("Never mind");
        c.save().unwrap();
        answer(&c, "cancel");
        assert_eq!(this.composers.borrow().len(), 1);
        answer(&c, "discard");
        drop(c);
        assert!(this.composers.borrow().is_empty());
        assert!(this.store.unsent().unwrap().is_empty());

        // Closing can keep a draft, and it opens again as it was, in just one window.
        this.compose_link("mailto:bob@example.com?subject=Plans");
        let c = composer();
        c.attach(&File {
            name: "a.txt".into(),
            kind: "text/plain".into(),
            data: b"hello".to_vec(),
        });
        let id = c.id.get().unwrap();
        answer(&c, "save");
        drop(c);
        this.show_view(View::Unsent);
        assert_eq!(this.list.len(), 1);
        this.list.selection.set_selected(0);
        wait(100);
        let c = composer();
        assert_eq!(
            (c.id.get(), c.to.text().as_str()),
            (Some(id), "bob@example.com")
        );
        assert_eq!(c.window.title().unwrap(), "Plans");
        this.edit(id);
        assert!(Rc::ptr_eq(&c, &composer()));

        // With a catch-all domain it can come from any address there, and from no other.
        let work = this.accounts.borrow()[1].clone();
        assert!(work.settings.any_address);
        c.send_from(&work, "shop@example.org".into());
        assert_eq!(c.current().from, "shop@example.org");
        assert_eq!(c.sender().0.id(), work.id());

        // A mistyped address stops it, and says so.
        c.to.set_text("bob");
        press(&c, "compose.send");
        assert!(c.window.is_visible());
        let state = || this.store.outgoing(id).unwrap().unwrap().state;
        assert_eq!(state(), OutgoingState::Draft);
        c.to.set_text("bob@example.com");
        c.send_now();
        assert!(!c.window.is_visible());
        drop(c);
        let queued = this.store.outgoing(id).unwrap().unwrap();
        assert_eq!(queued.state, OutgoingState::Queued);
        assert_eq!(queued.account, work.id());

        // Undo brings the window back, with nothing sent.
        let undo = this.undo.borrow().clone().unwrap();
        undo.emit_by_name::<()>("button-clicked", &[]);
        undo.dismiss();
        assert_eq!(state(), OutgoingState::Draft);
        let c = composer();
        assert_eq!(c.current().from, "shop@example.org");
        c.close();
        this.store.discard(id).unwrap();

        // Replying fills in who and what, with the cursor above the quote.
        this.show_view(View::All(Role::Inbox));
        this.list.selection.set_selected(0);
        wait(200);
        this.answer(Answer::Reply);
        let c = composer();
        assert!(c.current().subject.starts_with("Re: "));
        assert!(c.text().contains("\n> "));
        assert!(c.current().in_reply_to.is_some());
        assert!(!c.original.is_visible(), "plain text stays editable");
        assert_eq!(c.body.buffer().cursor_position(), 0);
        c.close();

        // A forward takes the original along, unless it's left out.
        let html = (0..this.list.len())
            .find(|n| this.list.get(*n).unwrap().thread.subject == "Your order is on its way")
            .unwrap();
        this.list.selection.set_selected(html);
        wait(200);
        // So does a reply, unless it's to be quoted as text.
        this.answer(Answer::Reply);
        let c = composer();
        assert!(c.original.is_visible() && !c.text().contains("> "));
        press(&c, "compose.quote-as-text");
        assert!(!c.original.is_visible() && c.text().contains("\n> "));
        assert_eq!(c.body.buffer().cursor_position(), 0);
        answer(&c, "discard");
        this.answer(Answer::Forward);
        let c = composer();
        let id = c.id.get().unwrap();
        assert!(c.original.is_visible());
        c.to.set_text("bob@example.com");
        answer(&c, "save");
        this.edit(id);
        let c = composer();
        assert!(c.original.is_visible(), "still there in a saved draft");
        assert!(!c.is_unsaved());
        press(&c, "compose.leave-out");
        assert!(c.is_unsaved());
        assert!(!c.original.is_visible());
        assert!(this.store.original(id).unwrap().is_none());
        c.close();
        this.store.discard(id).unwrap();
        this.list.selection.set_selected(0);
        wait(200);
        // The tests share their mail, and another starts from an unread message.
        WidgetExt::activate_action(&this.window, "win.mark-unread", None).unwrap();
        drop(c);

        // Quitting asks first, and goes on once that's answered.
        this.compose_link("");
        let c = composer();
        c.subject.set_text("Half a thought");
        this.quit();
        assert!(!app.windows().is_empty());
        wait(50);
        answer(&c, "cancel");
        wait(50);
        assert!(!app.windows().is_empty() && !this.leaving.get());
        this.quit();
        wait(50);
        answer(&c, "discard");
        wait(200);
        assert!(app.windows().is_empty());
        assert!(this.store.unsent().unwrap().is_empty());
    }

    #[test]
    fn completing_replaces_only_what_is_being_typed() {
        let bob = "Bob <bob@example.com>";
        assert_eq!(
            complete("bo", 2, bob),
            ("Bob <bob@example.com>, ".into(), 23)
        );
        assert_eq!(
            complete("\"Dee, D\" <d@example.com>, bo, é@example.com", 27, bob).0,
            "\"Dee, D\" <d@example.com>, Bob <bob@example.com>, é@example.com"
        );
        assert_eq!(around("é, zo", 5), ("é,", " zo", ""));
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            sentence("add someone to send it to"),
            "Add someone to send it to."
        );
    }
}
