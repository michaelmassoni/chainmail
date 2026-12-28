//! Preferences: a few choices, and each account's name, signature and addresses.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use satchel_core::accounts::{Account, Login, Settings};

use crate::background;
use crate::setup;
use crate::sidebar::{COMBINED, icon};
use crate::window::App;

/// Opens at the accounts page if `accounts` is set.
pub fn open(app: &Rc<App>, accounts: bool) {
    let dialog = adw::PreferencesDialog::builder()
        .title("Preferences")
        .content_width(560)
        .build();
    let general = general(app);
    let (page, edits) = accounts_page(app, &dialog);
    dialog.add(&general);
    dialog.add(&page);
    if accounts {
        dialog.set_visible_page(&page);
    }
    let app_ = app.clone();
    dialog.connect_closed(move |_| {
        for (id, edit) in &edits {
            app_.save_settings(id, edit());
        }
    });
    dialog.present(Some(&app.window));
}

fn general(app: &Rc<App>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("General")
        .icon_name("preferences-system-symbolic")
        .build();
    let folders = adw::PreferencesGroup::builder()
        .title("Combined Folders")
        .description("One list for all your accounts. Shown once you have more than one.")
        .build();
    for (role, title) in COMBINED {
        let on = app.preferences.borrow().combined_folders.contains(&role);
        let row = adw::SwitchRow::builder().title(title).active(on).build();
        row.add_prefix(&gtk::Image::from_icon_name(icon(role)));
        let app = app.clone();
        row.connect_active_notify(move |row| {
            let on = row.is_active();
            app.change_preferences(|p| p.combine(role, on));
        });
        folders.add(&row);
    }
    page.add(&folders);

    page.add(&running(app));

    let images = adw::PreferencesGroup::builder()
        .title("Remote Images")
        .description(
            "Loaded without asking for these senders. Add more from the arrow beside Load Images.",
        )
        .build();
    let trusted = app.preferences.borrow().images_from.clone();
    if trusted.is_empty() {
        images.add(
            &adw::ActionRow::builder()
                .title("No senders yet")
                .css_classes(["dim-label"])
                .build(),
        );
    }
    for sender in trusted {
        let title = match sender.strip_prefix('@') {
            Some(domain) => format!("Everyone at {domain}"),
            None => sender.clone(),
        };
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&title))
            .build();
        let remove = gtk::Button::builder()
            .icon_name("satchel-trash-symbolic")
            .tooltip_text("Stop Loading Automatically")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        row.add_suffix(&remove);
        images.add(&row);
        let app = app.clone();
        remove.connect_clicked(move |_| {
            app.change_preferences(|p| p.images_from.retain(|s| *s != sender));
            row.set_visible(false);
        });
    }
    page.add(&images);
    page
}

fn running(app: &Rc<App>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title("New Mail").build();
    let switch = |title: &str, subtitle: &str, on: bool| {
        let row = adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .active(on)
            .build();
        group.add(&row);
        row
    };
    let (background, notify) = {
        let p = app.preferences.borrow();
        (p.background, p.notifications)
    };
    let app_ = app.clone();
    switch("Notifications", "", notify).connect_active_notify(move |row| {
        let on = row.is_active();
        app_.change_preferences(|p| p.notifications = on);
    });
    let app_ = app.clone();
    switch(
        "Keep Running When Closed",
        "Mail keeps arriving after you close the window. Quit is in the menu.",
        background,
    )
    .connect_active_notify(move |row| {
        let on = row.is_active();
        app_.change_preferences(|p| p.background = on);
    });
    let app = app.clone();
    switch(
        "Start at Login",
        "Without opening the window",
        background::starts_at_login(),
    )
    .connect_active_notify(move |row| {
        if row.is_active() != background::starts_at_login()
            && let Err(e) = background::start_at_login(row.is_active())
        {
            app.alert("Couldn't Change This", &e.to_string());
            row.set_active(background::starts_at_login());
        }
    });
    group
}

type Edit = Box<dyn Fn() -> Settings>;

/// Returns the page, and for each account how to read what's been entered.
fn accounts_page(
    app: &Rc<App>,
    dialog: &adw::PreferencesDialog,
) -> (adw::PreferencesPage, Vec<(String, Edit)>) {
    let page = adw::PreferencesPage::builder()
        .title("Accounts")
        .icon_name("satchel-inbox-symbolic")
        .build();
    let mut edits: Vec<(String, Edit)> = Vec::new();
    let accounts = app.accounts.borrow().clone();
    for account in &accounts {
        let (group, edit) = account_group(app, dialog, account);
        page.add(&group);
        edits.push((account.id(), edit));
    }
    let last = adw::PreferencesGroup::new();
    let add = adw::ButtonRow::builder()
        .title("Add Account…")
        .start_icon_name("list-add-symbolic")
        .build();
    let (app, dialog) = (app.clone(), dialog.clone());
    add.connect_activated(move |_| {
        dialog.close();
        setup::open(&app, None);
    });
    last.add(&add);
    page.add(&last);
    (page, edits)
}

fn account_group(
    app: &Rc<App>,
    dialog: &adw::PreferencesDialog,
    account: &Account,
) -> (adw::PreferencesGroup, Edit) {
    let group = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&account.address))
        .build();
    let settings = &account.settings;
    let name = adw::EntryRow::builder()
        .title("Your name, as others see it")
        .text(&settings.name)
        .build();
    group.add(&name);

    let signature = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .height_request(66)
        .css_classes(["reader-text"])
        .build();
    signature.update_property(&[gtk::accessible::Property::Label("Signature")]);
    signature.buffer().set_text(&settings.signature);
    let area = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_start(12)
        .margin_end(12)
        .margin_top(8)
        .margin_bottom(8)
        .build();
    area.append(
        &gtk::Label::builder()
            .label("Signature")
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    area.append(&signature);
    group.add(
        &adw::PreferencesRow::builder()
            .child(&area)
            .activatable(false)
            .focusable(false)
            .build(),
    );

    let domain = account.address.rsplit_once('@').map_or("", |(_, d)| d);
    let any = adw::SwitchRow::builder()
        .title("Send From Any Address")
        .subtitle(glib::markup_escape_text(&format!(
            "For when everything at {domain} is yours. Replies come from the address the message was sent to."
        )))
        .active(settings.any_address)
        // Gmail replaces addresses it doesn't know.
        .visible(account.login != Login::Google)
        .build();
    group.add(&any);

    let remove = adw::ButtonRow::builder().title("Remove Account…").build();
    remove.add_css_class("destructive-action");
    let (app, account, dialog) = (app.clone(), account.clone(), dialog.clone());
    remove.connect_activated(move |_| setup::confirm_removal(&app, &account, &dialog));
    group.add(&remove);

    let buffer = signature.buffer();
    let edit = move || Settings {
        name: name.text().trim().to_owned(),
        signature: buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .trim_end()
            .to_owned(),
        any_address: any.is_active(),
    };
    (group, Box::new(edit))
}

impl App {
    pub fn change_preferences(
        &self,
        change: impl FnOnce(&mut satchel_core::accounts::Preferences),
    ) {
        change(&mut self.preferences.borrow_mut());
        let saved = self
            .engine
            .borrow()
            .paths()
            .save_preferences(&self.preferences.borrow());
        if let Err(e) = saved {
            self.alert("Couldn't Save Preferences", &e.to_string());
        }
        self.refresh();
    }

    fn save_settings(&self, id: &str, settings: Settings) {
        let mut accounts = self.accounts.borrow().clone();
        // It may have been removed from this very dialog.
        let Some(account) = accounts.iter_mut().find(|a| a.id() == id) else {
            return;
        };
        if account.settings == settings {
            return;
        }
        account.settings = settings;
        if let Err(e) = self.engine.borrow().paths().save_accounts(&accounts) {
            self.alert("Couldn't Save Account", &e.to_string());
        }
        self.accounts.replace(accounts);
    }
}

/// Shared between the window and the reading pane.
pub type Shared = Rc<RefCell<satchel_core::accounts::Preferences>>;
