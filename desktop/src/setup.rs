//! Adding, repairing and removing accounts.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use satchel_core::accounts::{Account, Login, Security, Server};
use satchel_core::google::GoogleClient;
use satchel_core::keyring::{self, Kind};
use satchel_core::{Error, Secret, autoconfig, engine};

use crate::window::App;

const GOOGLE_PAGE: &str = "https://console.cloud.google.com/auth/overview/personal";

struct Setup {
    app: Rc<App>,
    dialog: adw::Dialog,
    pages: adw::NavigationView,
    message: adw::Banner,
}

/// Opens the "Add Account" dialog, or goes straight to signing in again to `existing`.
pub fn open(app: &Rc<App>, existing: Option<Account>) {
    let setup = Setup::new(app);
    match existing {
        Some(a) if a.is_google() => setup.google(),
        Some(a) => setup.servers(a),
        None => setup.choose(),
    }
    setup.dialog.present(Some(&app.window));
}

/// For screenshots: what someone sees when the servers can't be found.
pub fn preview_not_found(app: &Rc<App>) {
    let setup = Setup::new(app);
    setup.not_found("ann@example.org".into());
    setup.dialog.present(Some(&app.window));
}

impl Setup {
    fn new(app: &Rc<App>) -> Rc<Self> {
        let pages = adw::NavigationView::new();
        pages.set_vexpand(true);
        let message = adw::Banner::builder().button_label("Dismiss").build();
        message.connect_button_clicked(|m| m.set_revealed(false));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&pages);
        content.append(&message);
        let dialog = adw::Dialog::builder()
            .title("Add Account")
            .content_width(420)
            .content_height(480)
            .child(&content)
            .build();
        Rc::new(Self {
            app: app.clone(),
            dialog,
            pages,
            message,
        })
    }

    fn page(&self, title: &str, content: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
        self.message.set_revealed(false);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(content));
        let page = adw::NavigationPage::new(&view, title);
        self.pages.push(&page);
        page
    }

    /// A banner rather than a toast, because toasts cut off text that doesn't fit on one line.
    fn problem(&self, text: &str) {
        self.message.set_title(text);
        self.message.set_revealed(true);
    }

    fn choose(self: &Rc<Self>) {
        let group = adw::PreferencesGroup::new();
        let option = |title: &str, subtitle: &str| {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .activatable(true)
                .build();
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            group.add(&row);
            row
        };
        let this = self.clone();
        option("Google", "Sign in through your browser").connect_activated(move |_| this.google());
        let this = self.clone();
        option("Another Provider", "Your own domain, or any IMAP account")
            .connect_activated(move |_| this.address());
        let page = adw::PreferencesPage::new();
        page.add(&group);
        self.page("Add Account", &page);
    }

    fn google(self: &Rc<Self>) {
        match self.app.engine.borrow().paths().load_google_client() {
            Ok(Some(client)) => self.sign_in(client),
            Ok(None) => self.choose_client(),
            Err(e) => {
                self.choose_client();
                self.problem(&e.to_string());
            }
        }
    }

    fn choose_client(self: &Rc<Self>) {
        let buttons = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        let choose = gtk::Button::builder()
            .label("Choose File…")
            .css_classes(["pill", "suggested-action"])
            .build();
        buttons.append(&choose);
        buttons.append(&gtk::LinkButton::with_label(
            GOOGLE_PAGE,
            "Create one on Google's site",
        ));
        let status = adw::StatusPage::builder()
            .title("Google Client File")
            .description(
                "Google asks each mail app for its own client. Choose the JSON file you \
                 downloaded. You only do this once.",
            )
            .child(&buttons)
            .css_classes(["compact"])
            .build();
        self.page("Google", &status);
        let this = self.clone();
        choose.connect_clicked(move |_| {
            let json = gtk::FileFilter::new();
            json.set_name(Some("JSON files"));
            json.add_suffix("json");
            let dialog = gtk::FileDialog::builder().default_filter(&json).build();
            let this = this.clone();
            let window = this.app.window.clone();
            dialog.open(Some(&window), gio::Cancellable::NONE, move |file| {
                let Some(path) = file.ok().and_then(|f| f.path()) else {
                    return;
                };
                let client = std::fs::read_to_string(path)
                    .map_err(Error::from)
                    .and_then(|text| {
                        let engine = this.app.engine.borrow();
                        engine.paths().save_google_client(&text)
                    });
                match client {
                    Ok(client) => this.sign_in(client),
                    Err(e) => this.problem(&e.to_string()),
                }
            });
        });
    }

    fn sign_in(self: &Rc<Self>, client: GoogleClient) {
        let status = adw::StatusPage::builder()
            .title("Continue in Your Browser")
            .description("Sign in and allow access to Gmail, then come back here.")
            .child(&adw::Spinner::builder().height_request(32).build())
            .css_classes(["compact"])
            .build();
        let page = self.page("Google", &status);

        let (tell, address) = std::sync::mpsc::channel::<String>();
        let task = self.app.engine.borrow().spawn(async move {
            let signed_in = client
                .sign_in(move |url| {
                    let _ = tell.send(url.to_owned());
                })
                .await?;
            keyring::save(
                &signed_in.address,
                Kind::GoogleRefreshToken,
                &signed_in.refresh_token,
            )
            .await?;
            Ok::<_, Error>(signed_in.address)
        });
        // Leaving the page stops waiting for the browser.
        let abort = RefCell::new(Some(task.abort_handle()));
        page.connect_hidden(move |_| {
            if let Some(task) = abort.take() {
                task.abort();
            }
        });
        let this = self.clone();
        glib::spawn_future_local(async move {
            // The address is ready almost at once: the task only has to open a local port.
            for _ in 0..100 {
                if let Ok(url) = address.try_recv() {
                    gtk::UriLauncher::new(&url).launch(
                        Some(&this.app.window),
                        gio::Cancellable::NONE,
                        |_| (),
                    );
                    break;
                }
                glib::timeout_future(std::time::Duration::from_millis(20)).await;
            }
            match task.await {
                Ok(Ok(address)) => this.finish(Account {
                    address,
                    login: Login::Google,
                }),
                Ok(Err(e)) => {
                    this.back();
                    this.problem(&e.to_string());
                }
                Err(_) => {} // the page was closed
            }
        });
    }

    fn back(&self) {
        if !self.pages.pop() {
            self.choose_again();
        }
    }

    /// When repairing an account there is no earlier page to return to.
    fn choose_again(&self) {
        self.dialog.close();
    }

    fn address(self: &Rc<Self>) {
        let entry = adw::EntryRow::builder()
            .title("Email address")
            .input_purpose(gtk::InputPurpose::Email)
            .activates_default(true)
            .build();
        let next = button("Continue");
        let group = adw::PreferencesGroup::new();
        group.add(&entry);
        self.page("Another Provider", &form(&[&group], &next));
        self.dialog.set_default_widget(Some(&next));
        entry.grab_focus();
        let this = self.clone();
        next.connect_clicked(move |next| {
            let address = entry.text().trim().to_owned();
            if !plausible(&address) {
                return this.problem("Enter a full email address");
            }
            next.set_sensitive(false);
            next.set_label("Finding Your Mail Server…");
            let lookup = address.clone();
            let task = this
                .app
                .engine
                .borrow()
                .spawn(async move { autoconfig::find(&lookup).await });
            let (this, next) = (this.clone(), next.clone());
            glib::spawn_future_local(async move {
                let found = task.await.ok().flatten();
                next.set_sensitive(true);
                next.set_label("Continue");
                match found {
                    Some(f) => this.servers(Account {
                        address,
                        login: Login::Password {
                            username: f.username,
                            imap: f.imap,
                            smtp: f.smtp,
                        },
                    }),
                    None => this.not_found(address),
                }
            });
        });
    }

    fn not_found(self: &Rc<Self>, address: String) {
        let server = |port| Server {
            host: String::new(),
            port,
            security: Security::Tls,
        };
        self.servers(Account {
            login: Login::Password {
                username: address.clone(),
                imap: server(993),
                smtp: server(465),
            },
            address,
        });
        self.problem("Couldn't find your mail servers. Your provider's help pages list them.");
    }

    /// Shows the servers before any password is sent to them.
    fn servers(self: &Rc<Self>, account: Account) {
        let Login::Password {
            username,
            imap,
            smtp,
        } = account.login
        else {
            return;
        };
        let entry = |title: &str, text: &str| {
            adw::EntryRow::builder()
                .title(title)
                .text(text)
                .activates_default(true)
                .build()
        };
        let password = adw::PasswordEntryRow::builder()
            .title("Password")
            .activates_default(true)
            .build();
        let name = entry("Username", &username);
        let sign_in = adw::PreferencesGroup::builder()
            .title(glib::markup_escape_text(&account.address))
            .build();
        sign_in.add(&password);
        sign_in.add(&name);

        let port = |value: u16| {
            let row = adw::SpinRow::with_range(1.0, 65535.0, 1.0);
            row.set_title("Port");
            row.set_value(value.into());
            row
        };
        let (imap_host, imap_port) = (entry("Incoming server", &imap.host), port(imap.port));
        let (smtp_host, smtp_port) = (entry("Outgoing server", &smtp.host), port(smtp.port));
        let security = adw::ComboRow::builder()
            .title("Security")
            .model(&gtk::StringList::new(&["TLS", "STARTTLS"]))
            .selected(u32::from(smtp.security == Security::StartTls))
            .build();
        let servers = adw::PreferencesGroup::builder()
            .title("Servers")
            .description("Your password is sent only to these")
            .build();
        servers.add(&imap_host);
        servers.add(&imap_port);
        servers.add(&smtp_host);
        servers.add(&smtp_port);
        servers.add(&security);

        let done = button("Sign In");
        self.page("Sign In", &form(&[&sign_in, &servers], &done));
        self.dialog.set_default_widget(Some(&done));
        password.grab_focus();
        let this = self.clone();
        let address = account.address;
        done.connect_clicked(move |done| {
            let host = |row: &adw::EntryRow| row.text().trim().to_lowercase();
            let account = Account {
                address: address.clone(),
                login: Login::Password {
                    username: name.text().trim().to_owned(),
                    imap: Server {
                        host: host(&imap_host),
                        port: imap_port.value() as u16,
                        security: Security::Tls,
                    },
                    smtp: Server {
                        host: host(&smtp_host),
                        port: smtp_port.value() as u16,
                        security: match security.selected() {
                            0 => Security::Tls,
                            _ => Security::StartTls,
                        },
                    },
                },
            };
            if host(&imap_host).is_empty() || host(&smtp_host).is_empty() {
                return this.problem("Enter both servers");
            }
            let secret = Secret::new(password.text());
            done.set_sensitive(false);
            done.set_label("Signing In…");
            let check = account.clone();
            let task = this.app.engine.borrow().spawn(async move {
                engine::check_password(&check, &secret).await?;
                keyring::save(&check.id(), Kind::Password, &secret).await
            });
            let (this, done) = (this.clone(), done.clone());
            glib::spawn_future_local(async move {
                let result = task.await;
                done.set_sensitive(true);
                done.set_label("Sign In");
                match result {
                    Ok(Ok(())) => this.finish(account),
                    Ok(Err(e)) => this.problem(&e.to_string()),
                    Err(e) => this.problem(&e.to_string()),
                }
            });
        });
    }

    fn finish(&self, account: Account) {
        match self.app.save_account(account) {
            Ok(()) => {
                self.dialog.close();
            }
            Err(e) => self.problem(&e.to_string()),
        }
    }
}

/// Lists the accounts, each with a remove button.
pub fn manage(app: &Rc<App>) {
    let dialog = adw::PreferencesDialog::builder().title("Accounts").build();
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    for account in app.accounts.borrow().iter() {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&account.address))
            .subtitle(match &account.login {
                Login::Google => "Google".into(),
                Login::Password { imap, .. } => glib::markup_escape_text(&imap.host),
            })
            .build();
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Remove…")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        row.add_suffix(&remove);
        group.add(&row);
        let (app, account, dialog) = (app.clone(), account.clone(), dialog.clone());
        remove.connect_clicked(move |_| confirm_removal(&app, &account, &dialog));
    }
    page.add(&group);
    dialog.add(&page);
    dialog.present(Some(&app.window));
}

fn confirm_removal(app: &Rc<App>, account: &Account, parent: &adw::PreferencesDialog) {
    let alert = adw::AlertDialog::new(
        Some("Remove Account?"),
        Some(&format!(
            "{} will be removed from this computer, along with its downloaded mail. \
             Nothing is deleted from the server.",
            account.address
        )),
    );
    alert.add_responses(&[("cancel", "Cancel"), ("remove", "Remove")]);
    alert.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    alert.set_close_response("cancel");
    let (app, account, dialog) = (app.clone(), account.clone(), parent.clone());
    alert.connect_response(Some("remove"), move |_, _| {
        dialog.close();
        app.remove_account(&account);
    });
    alert.present(Some(parent));
}

fn button(label: &str) -> gtk::Button {
    gtk::Button::builder()
        .label(label)
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build()
}

fn form(groups: &[&adw::PreferencesGroup], action: &gtk::Button) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    for group in groups {
        page.add(*group);
    }
    let last = adw::PreferencesGroup::new();
    last.add(action);
    page.add(&last);
    page
}

fn plausible(address: &str) -> bool {
    address.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && domain.contains('.')
            && domain
                .chars()
                .all(|c| c.is_alphanumeric() || c == '.' || c == '-')
    }) && !address.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::plausible;

    #[test]
    fn only_real_looking_domains_are_looked_up() {
        assert!(plausible("ann@example.com"));
        for bad in [
            "ann",
            "ann@",
            "@example.com",
            "ann@example.com/x",
            "a b@example.com",
        ] {
            assert!(!plausible(bad), "{bad}");
        }
    }
}
