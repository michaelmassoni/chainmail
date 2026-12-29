//! Life without a window: staying around for new mail, notifications, and starting at login.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use chainmail_core::store::{Arrival, View};
use gtk::{gio, glib};

use crate::APP_ID;
use crate::window::App;

/// More than this many at once are announced together.
const ONE_BY_ONE: usize = 3;

/// What to do with a conversation, given as its account and thread.
type OnThread = fn(&Rc<App>, &str, &str);

impl App {
    /// Announces new mail, unless you're already looking at Chainmail.
    pub fn announce(&self, new: &[Arrival]) {
        if self.window.is_active() || !self.preferences.borrow().notifications {
            return;
        }
        if new.len() > ONE_BY_ONE {
            let mut from: Vec<&str> = Vec::new();
            for mail in new {
                if !from.contains(&mail.from_name.as_str()) {
                    from.push(&mail.from_name);
                }
            }
            let note = gio::Notification::new(&format!("{} New Messages", new.len()));
            note.set_body(Some(&self.note_text(&from.join(", "))));
            return self.notify("new-mail", &note);
        }
        for mail in new {
            let target = place(&mail.account, &mail.thread).to_variant();
            let note = gio::Notification::new(&harmless(&mail.from_name));
            let subject = crate::list::subject(&mail.subject);
            note.set_body(Some(
                &self.note_text(&format!("{subject}\n{}", start(&mail.opening))),
            ));
            note.set_default_action_and_target_value("app.open-mail", Some(&target));
            note.add_button_with_target_value("Mark as Read", "app.read-mail", Some(&target));
            self.notify(&place(&mail.account, &mail.thread), &note);
        }
    }

    /// Says something needs attention while there's no window to say it in.
    pub fn warn(&self, id: &str, title: &str, text: &str) {
        if !self.window.is_active() {
            let note = gio::Notification::new(title);
            note.set_body(Some(&self.note_text(text)));
            self.notify(id, &note);
        }
    }

    fn notify(&self, id: &str, note: &gio::Notification) {
        if let Some(app) = self.window.application() {
            app.send_notification(Some(id), note);
        }
    }

    /// Text for a notification's body, which some desktops read as markup.
    fn note_text(&self, text: &str) -> String {
        let text = harmless(text);
        if self.notes_have_markup.get() {
            text.replace('&', "&amp;")
        } else {
            text
        }
    }

    pub fn dismiss_notification(&self, account: &str, thread: &str) {
        if let Some(app) = self.window.application() {
            app.withdraw_notification(&place(account, thread));
        }
    }

    pub fn connect_notifications(self: &Rc<Self>) {
        let Some(app) = self.window.application() else {
            return;
        };
        if let Some(bus) = app.dbus_connection() {
            let weak = Rc::downgrade(self);
            bus.call(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "GetCapabilities",
                None,
                None,
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
                move |reply| {
                    let can = reply.ok().and_then(|r| r.get::<(Vec<String>,)>());
                    if let (Some(this), Some((can,))) = (weak.upgrade(), can) {
                        let markup = can.iter().any(|c| c == "body-markup");
                        this.notes_have_markup.set(markup);
                    }
                },
            );
        }
        let actions: [(&str, OnThread); 2] = [
            ("open-mail", |this, account, thread| {
                this.open_thread(account, thread);
                this.window.present();
            }),
            ("read-mail", |this, account, thread| {
                if let Ok(Some(home)) = this.store.home(account, thread) {
                    this.mark_read(account, thread, View::Folder(home.id));
                }
            }),
        ];
        for (name, run) in actions {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, target| {
                let target = target.and_then(|t| t.str()).unwrap_or_default();
                if let (Some(this), Some((account, thread))) =
                    (weak.upgrade(), target.split_once('\u{1f}'))
                {
                    run(&this, account, thread);
                }
            });
            app.add_action(&action);
        }
    }
}

/// Senders choose their name and subject. A desktop that takes them for markup could be made to
/// load a picture from the web, which would tell the sender their mail had arrived.
fn harmless(text: &str) -> String {
    text.replace('<', "\u{2039}").replace('>', "\u{203a}")
}

/// As much of a message as suits a small popup.
fn start(opening: &str) -> String {
    const MOST: usize = 200;
    let mut text: String = opening.chars().take(MOST).collect();
    if text.len() < opening.len() && !text.ends_with('…') {
        text.push('…');
    }
    text
}

fn place(account: &str, thread: &str) -> String {
    format!("{account}\u{1f}{thread}")
}

fn autostart_file() -> PathBuf {
    glib::user_config_dir()
        .join("autostart")
        .join(format!("{APP_ID}.desktop"))
}

pub fn starts_at_login() -> bool {
    autostart_file().exists()
}

pub fn start_at_login(on: bool) -> std::io::Result<()> {
    let file = autostart_file();
    if !on {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let program = program().ok_or(std::io::ErrorKind::NotFound)?;
    let text = autostart_entry(&program.to_string_lossy());
    if std::fs::read_to_string(&file).is_ok_and(|old| old == text) {
        return Ok(());
    }
    std::fs::create_dir_all(file.parent().expect("made with one"))?;
    std::fs::write(&file, text)
}

/// The installed program if there is one, since its path stays the same after updates; otherwise
/// the way this one was started. The full path matters: a session looks for programs in fewer
/// places than a terminal.
fn program() -> Option<PathBuf> {
    glib::find_program_in_path("chainmail").or_else(|| {
        let started_as = PathBuf::from(std::env::args_os().next()?);
        std::path::absolute(started_as).ok().filter(|p| p.exists())
    })
}

fn autostart_entry(program: &str) -> String {
    let mut quoted = String::new();
    for c in program.chars() {
        // The file format takes one level of backslashes away, and then the quotes another.
        match c {
            '\\' => quoted.push_str("\\\\\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Chainmail\nIcon={APP_ID}\n\
         Exec=\"{quoted}\" --background\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_cant_put_markup_in_notifications() {
        let text = harmless("<img src='http://x.example'> & more");
        assert!(!text.contains(['<', '>']));
        assert!(text.contains("& more"));
    }

    #[test]
    fn unusual_paths_survive_in_the_autostart_file() {
        let program = "/home/a b/$x \"y\" 100%/chainmail";
        let file = glib::KeyFile::new();
        file.load_from_data(&autostart_entry(program), glib::KeyFileFlags::NONE)
            .unwrap();
        let exec = file.string("Desktop Entry", "Exec").unwrap();
        let parts = glib::shell_parse_argv(exec.replace("%%", "%")).unwrap();
        assert_eq!(parts, [program, "--background"]);
    }
}
