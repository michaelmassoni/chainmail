//! Preferences: a few choices, and each account's name, signature and addresses.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use chainmail_core::accounts::{ALL_DAYS, Account, COLOURS, Login, Settings};
use gtk::{gio, glib};

use crate::background;
use crate::list::COLOUR_CLASSES;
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
    page.add(&how_far_back(app));
    page.add(&mail_links(app));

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
            .icon_name("chainmail-trash-symbolic")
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

fn how_far_back(app: &Rc<App>) -> adw::PreferencesGroup {
    const CHOICES: [(&str, i64); 4] = [
        ("30 days", 30),
        ("90 days", 90),
        ("1 year", 365),
        ("All mail", ALL_DAYS),
    ];
    let group = adw::PreferencesGroup::builder()
        .title("Offline Mail")
        .description("For your inboxes, sent mail and the folders you open. Older mail stays on the server, where search can find it.")
        .build();
    let days = app.preferences.borrow().days;
    let row = adw::ComboRow::builder()
        .title("Download")
        .model(&gtk::StringList::new(&CHOICES.map(|(title, _)| title)))
        .selected(CHOICES.iter().position(|(_, d)| *d >= days).unwrap_or(1) as u32)
        .build();
    let app = app.clone();
    row.connect_selected_notify(move |row| {
        let Some((_, days)) = CHOICES.get(row.selected() as usize) else {
            return;
        };
        app.change_preferences(|p| p.days = *days);
        let done = app.engine.borrow().set_days(*days);
        if let Err(e) = done {
            app.alert("Couldn't Change This", &e.to_string());
        }
    });
    group.add(&row);
    group
}

const MAIL_LINKS: &str = "x-scheme-handler/mailto";

/// Chainmail as the desktop knows it. `None` if it isn't installed.
fn installed() -> Option<gio::AppInfo> {
    let id = format!("{}.desktop", crate::APP_ID);
    let apps = gio::AppInfo::all();
    apps.into_iter().find(|a| a.id().is_some_and(|i| i == id))
}

fn opens_mail_links() -> bool {
    let id = format!("{}.desktop", crate::APP_ID);
    let app = gio::AppInfo::default_for_type(MAIL_LINKS, false);
    app.and_then(|a| a.id()).is_some_and(|i| i == id)
}

/// There's no switching it off, because something has to open them: another app can take over.
fn mail_links(app: &Rc<App>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    let row = adw::ActionRow::builder().title("Default Mail App").build();
    let button = gtk::Button::builder()
        .label("Make Default")
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&button);
    group.add(&row);
    let show = {
        let (row, button) = (row.clone(), button.clone());
        move || {
            let (is_default, found) = (opens_mail_links(), installed().is_some());
            button.set_visible(!is_default);
            button.set_sensitive(found);
            row.set_subtitle(if is_default {
                "Chainmail opens when you click an email address"
            } else if found {
                "Open Chainmail when you click an email address"
            } else {
                "Chainmail has to be installed first"
            });
        }
    };
    show();
    let app = app.clone();
    button.connect_clicked(move |_| {
        if let Some(chainmail) = installed()
            && let Err(e) = chainmail.set_as_default_for_type(MAIL_LINKS)
        {
            app.alert("Couldn't Change This", e.message());
        }
        show();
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
        .icon_name("chainmail-inbox-symbolic")
        .build();
    let mut edits: Vec<(String, Edit)> = Vec::new();
    let accounts = app.accounts.borrow().clone();
    for (account, colour) in accounts.iter().zip(app.colours()) {
        let (group, edit) = account_group(app, dialog, account, colour);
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
    colour: usize,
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

    let (row, chosen) = colour_row(settings.colour.clone(), colour);
    group.add(&row);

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
        colour: chosen.borrow().clone(),
    };
    (group, Box::new(edit))
}

/// Returns the row, and what's been picked. That's nothing until something is, so the usual colour
/// can still follow the account's position.
fn colour_row(
    saved: Option<String>,
    colour: usize,
) -> (adw::ActionRow, Rc<RefCell<Option<String>>>) {
    let row = adw::ActionRow::builder()
        .title("Colour")
        .subtitle(COLOURS[colour].0)
        .build();
    let grid = gtk::Grid::builder()
        .row_spacing(10)
        .column_spacing(10)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    let popover = gtk::Popover::builder().child(&grid).build();
    let button = gtk::MenuButton::builder()
        .popover(&popover)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let dot = gtk::Box::builder()
        .width_request(20)
        .height_request(20)
        .css_classes(["swatch", COLOUR_CLASSES[colour]])
        .build();
    button.set_child(Some(&dot));
    let chosen = Rc::new(RefCell::new(saved));
    let mut first: Option<gtk::ToggleButton> = None;
    for (n, (name, _)) in COLOURS.iter().enumerate() {
        let swatch = gtk::ToggleButton::builder()
            .tooltip_text(*name)
            .active(n == colour)
            .css_classes(["swatch", COLOUR_CLASSES[n]])
            .build();
        swatch.set_group(first.as_ref());
        first.get_or_insert_with(|| swatch.clone());
        let (row, dot, chosen) = (row.downgrade(), dot.clone(), chosen.clone());
        swatch.connect_toggled(move |swatch| {
            if swatch.is_active() {
                chosen.replace(Some((*name).to_owned()));
                dot.set_css_classes(&["swatch", COLOUR_CLASSES[n]]);
                if let Some(row) = row.upgrade() {
                    row.set_subtitle(name);
                }
            }
        });
        grid.attach(&swatch, (n % 5) as i32, (n / 5) as i32, 1, 1);
    }
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));
    (row, chosen)
}

impl App {
    pub fn change_preferences(
        &self,
        change: impl FnOnce(&mut chainmail_core::accounts::Preferences),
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
        self.refresh();
    }
}

/// Shared between the window and the reading pane.
pub type Shared = Rc<RefCell<chainmail_core::accounts::Preferences>>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn an_account_keeps_its_colour_until_another_is_picked() {
        let (row, chosen) = colour_row(None, 1);
        assert_eq!(row.subtitle().as_deref(), Some("Orange"));
        assert_eq!(*chosen.borrow(), None);
        let button = row.activatable_widget().and_downcast::<gtk::MenuButton>();
        let popover = button.unwrap().popover().unwrap();
        let grid = popover.child().and_downcast::<gtk::Grid>().unwrap();
        let blue = grid.child_at(4, 0).and_downcast::<gtk::ToggleButton>();
        blue.unwrap().set_active(true);
        assert_eq!(chosen.borrow().as_deref(), Some("Blue"));
        assert_eq!(row.subtitle().as_deref(), Some("Blue"));
    }

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn becomes_the_default_mail_app_when_asked() {
        assert!(
            std::env::var_os("CHAINMAIL_DATA").is_some(),
            "run build-aux/ui-tests.sh, or this would change your real settings"
        );
        let app = adw::Application::builder()
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let this = crate::window::open(&app, Instant::now(), true).unwrap();
        assert!(installed().is_some());
        assert!(!opens_mail_links());
        let group = mail_links(&this);
        fn button(widget: &gtk::Widget) -> Option<gtk::Button> {
            let mut child = widget.first_child();
            while let Some(c) = child {
                if let Some(found) = c.clone().downcast().ok().or_else(|| button(&c)) {
                    return Some(found);
                }
                child = c.next_sibling();
            }
            None
        }
        let button = button(group.upcast_ref()).unwrap();
        button.emit_clicked();
        assert!(opens_mail_links());
        assert!(!button.is_visible());
        this.window.destroy();
    }
}
