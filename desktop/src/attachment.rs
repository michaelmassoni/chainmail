//! Attachment buttons: click to open in the default app, or save from the menu.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use chainmail_core::message::{self, Attachment};
use chainmail_core::store::Store;
use gtk::{gdk, gio, glib};

/// Files that could run as programs. One stray click on an email shouldn't be able to do that.
const PROGRAMS: [&str; 22] = [
    "appimage",
    "bash",
    "bat",
    "bin",
    "cmd",
    "com",
    "deb",
    "desktop",
    "exe",
    "flatpak",
    "flatpakref",
    "jar",
    "js",
    "msi",
    "pl",
    "ps1",
    "py",
    "rb",
    "rpm",
    "run",
    "scr",
    "sh",
];

struct Item {
    store: Rc<Store>,
    message: i64,
    attachment: Attachment,
}

pub fn button(store: &Rc<Store>, message: i64, a: &Attachment) -> adw::SplitButton {
    let item = Rc::new(Item {
        store: store.clone(),
        message,
        attachment: a.clone(),
    });
    let menu = gio::Menu::new();
    menu.append(Some("Open"), Some("attachment.open"));
    menu.append(Some("Save As…"), Some("attachment.save"));
    let button = adw::SplitButton::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("chainmail-attachment-symbolic")
                .label(format!("{} ({})", a.name, glib::format_size(a.size as u64)))
                .can_shrink(true)
                .build(),
        )
        .menu_model(&menu)
        .tooltip_text("Open")
        .dropdown_tooltip("More")
        .halign(gtk::Align::Start)
        .build();

    let actions = gio::SimpleActionGroup::new();
    let add = |name: &str, run: fn(&Rc<Item>, &gtk::Widget)| {
        let action = gio::SimpleAction::new(name, None);
        let (item, weak) = (item.clone(), button.downgrade());
        action.connect_activate(move |_, _| {
            if let Some(button) = weak.upgrade() {
                run(&item, button.upcast_ref());
            }
        });
        actions.add_action(&action);
    };
    add("open", Item::open);
    add("save", Item::save);
    button.insert_action_group("attachment", Some(&actions));
    button.connect_clicked(move |button| item.open(button.upcast_ref()));

    let right_click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let weak = button.downgrade();
    right_click.connect_pressed(move |gesture, _, _, _| {
        if let Some(button) = weak.upgrade() {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            button.popup();
        }
    });
    button.add_controller(right_click);
    button
}

impl Item {
    fn data(&self) -> Option<Vec<u8>> {
        let raw = self.store.raw(self.message).ok().flatten()?;
        message::attachment(&raw, self.attachment.index)
    }

    fn open(self: &Rc<Self>, from: &gtk::Widget) {
        let name = &self.attachment.name;
        let extension = Path::new(name).extension().and_then(|e| e.to_str());
        if extension.is_some_and(|e| PROGRAMS.contains(&e.to_lowercase().as_str())) {
            return self.offer_save(
                from,
                "This File Could Run a Program",
                "Chainmail won't open it directly. Save it only if you trust the sender.",
            );
        }
        let Some(data) = self.data() else {
            return failed(
                from,
                "Couldn't Open Attachment",
                "The message is no longer here.",
            );
        };
        // One folder per attachment, so two called "invoice.pdf" can both be open.
        let dir = opened_dir().join(format!("{}-{}", self.message, self.attachment.index));
        let path = match write(&dir, name, &data) {
            Ok(path) => path,
            Err(e) => return failed(from, "Couldn't Open Attachment", &e.to_string()),
        };
        let window = from.root().and_downcast::<gtk::Window>();
        let (this, from) = (self.clone(), from.clone());
        gtk::FileLauncher::new(Some(&gio::File::for_path(path))).launch(
            window.as_ref(),
            gio::Cancellable::NONE,
            move |result| {
                if let Err(e) = result
                    && !e.matches(gtk::DialogError::Dismissed)
                {
                    this.offer_save(&from, "No App Could Open This File", e.message());
                }
            },
        );
    }

    fn save(self: &Rc<Self>, from: &gtk::Widget) {
        let window = from.root().and_downcast::<gtk::Window>();
        let dialog = gtk::FileDialog::builder()
            .initial_name(&self.attachment.name)
            .build();
        let (this, from) = (self.clone(), from.clone());
        dialog.save(window.as_ref(), gio::Cancellable::NONE, move |file| {
            // An error here only means the dialog was closed.
            let Ok(file) = file else { return };
            let title = "Couldn't Save Attachment";
            let Some(data) = this.data() else {
                return failed(&from, title, "The message is no longer here.");
            };
            file.replace_contents_async(
                data,
                None,
                false,
                gio::FileCreateFlags::REPLACE_DESTINATION,
                gio::Cancellable::NONE,
                move |result| {
                    if let Err((_, e)) = result {
                        failed(&from, title, e.message());
                    }
                },
            );
        });
    }

    fn offer_save(self: &Rc<Self>, from: &gtk::Widget, title: &str, text: &str) {
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_responses(&[("cancel", "Cancel"), ("save", "Save As…")]);
        dialog.set_close_response("cancel");
        let (this, parent) = (self.clone(), from.clone());
        dialog.connect_response(Some("save"), move |_, _| this.save(&parent));
        dialog.present(Some(from));
    }
}

fn failed(from: &gtk::Widget, title: &str, text: &str) {
    let dialog = adw::AlertDialog::new(Some(title), Some(text));
    dialog.add_response("close", "Close");
    dialog.present(Some(from));
}

/// In memory, private to the user, and emptied at logout.
fn opened_dir() -> PathBuf {
    glib::user_runtime_dir().join("chainmail")
}

/// Forgets attachments opened last time. Not done on closing, as they may still be on screen.
pub fn clear_opened() {
    let _ = std::fs::remove_dir_all(opened_dir());
}

/// Read-only, so nobody edits a temporary copy and loses their work.
fn write(dir: &Path, name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let path = dir.join(name);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&path)?
        .write_all(data)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chainmail_core::store::{Incoming, Role, View};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    #[test]
    fn opened_copies_are_private_and_replaceable() {
        let dir = std::env::temp_dir().join(format!("chainmail-open-{}", std::process::id()));
        write(&dir, "a.pdf", b"one").unwrap();
        let path = write(&dir, "a.pdf", b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o400);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn clicked(name: &str) -> Option<Vec<u8>> {
        let opened = std::env::var("CHAINMAIL_TEST_OPENED").expect("run build-aux/ui-tests.sh");
        let _ = std::fs::remove_file(&opened);
        let raw = format!(
            "MIME-Version: 1.0\r\nContent-Type: application/pdf\r\n\
             Content-Disposition: attachment; filename=\"{name}\"\r\n\r\n%PDF-1.4 invented"
        );
        let mut store = Store::in_memory().unwrap();
        store
            .set_folders("ann", &[("INBOX".into(), "Inbox".into(), Role::Inbox)])
            .unwrap();
        let folder = store.folders("ann").unwrap()[0].id;
        let new = Incoming {
            uid: 1,
            key: "1",
            thread: None,
            date: 0,
            seen: true,
            flagged: false,
            meta: &message::meta(raw.as_bytes()),
            raw: raw.as_bytes(),
        };
        store.add("ann", folder, &new).unwrap();
        let thread = &store.threads(View::Folder(folder)).unwrap()[0].thread;
        let id = store.thread("ann", thread, View::All(Role::Inbox)).unwrap()[0].id;
        let attachments = message::body(raw.as_bytes()).attachments;
        let button = button(&Rc::new(store), id, &attachments[0]);
        let window = gtk::Window::builder().child(&button).build();
        window.present();
        button.emit_by_name::<()>("clicked", &[]);
        let end = Instant::now() + Duration::from_secs(3);
        let mut seen = None;
        while Instant::now() < end && seen.is_none() {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(5));
            seen = std::fs::read(&opened).ok().filter(|d| !d.is_empty());
        }
        window.destroy();
        seen
    }

    #[gtk::test]
    #[ignore = "needs a display: build-aux/ui-tests.sh"]
    fn clicking_opens_documents_but_not_programs() {
        adw::init().unwrap();
        let opened = clicked("Agreement (signed).pdf");
        assert!(opened.unwrap().starts_with(b"%PDF-1.4 invented"));
        // Declared as a PDF, but the name decides which app a desktop would start.
        assert_eq!(clicked("Agreement.pdf.desktop"), None);
    }
}
