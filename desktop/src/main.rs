mod actions;
mod attachment;
mod background;
mod compose;
mod desktop;
mod former;
mod list;
mod menu;
mod preferences;
mod reader;
mod search;
mod select;
mod setup;
mod sidebar;
mod unsubscribe;
mod web;
mod window;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

pub const APP_ID: &str = chainmail_core::APP_ID;

const CSS: &str = "
.thread { padding: 8px 6px; }
.thread .unread-dot { min-width: 8px; min-height: 8px; border-radius: 4px; background: @accent_bg_color; }
.thread .count { padding: 0 6px; border-radius: 8px; background: alpha(currentColor, 0.1); }
.account-dot { min-width: 8px; min-height: 8px; border-radius: 4px; }
.swatch, .swatch > button { min-width: 24px; min-height: 24px; padding: 0; border-radius: 12px; }
.swatch:checked { outline: 2px solid currentColor; outline-offset: 2px; }
.reader-text { background: none; }
.sender-menu > button { padding: 2px 8px; margin-left: -8px; min-height: 0; }
.has-menu { background: alpha(currentColor, 0.1); }
.place { padding: 0 6px; border-radius: 8px; background: alpha(currentColor, 0.08); }
.filter, .filter > button { min-height: 24px; padding: 0 8px; border-radius: 12px; font-size: 0.9em; }
menubutton.filter { padding: 0; }
menubutton.filter > button { background: alpha(currentColor, 0.1); }
.dragged { padding: 6px 12px; }
.field { min-height: 42px; }
.field entry { outline: none; padding: 0 2px; }
.suggestions > contents { padding: 0; }
.sender-choice > button { background: none; box-shadow: none; padding-left: 2px; }
.starred { color: #e5a50a; }
.file { padding: 4px 6px 4px 10px; }
row.takes-mail:drop(active) { background: alpha(@accent_bg_color, 0.35); box-shadow: none; }
.toggle-folders { min-width: 22px; min-height: 22px; padding: 0; margin: -4px 0; }
.link-hint { padding: 4px 10px; border-radius: 0 8px 0 0; }
";

fn main() {
    let started = Instant::now();
    desktop::before_gtk_init();

    // Debug runs (screenshots, timing, demo mail) must not hand off to a running copy.
    let debug_run = [
        "CHAINMAIL_SCREENSHOT",
        "CHAINMAIL_EXIT_ON_READY",
        "CHAINMAIL_DATA",
    ]
    .iter()
    .any(|v| std::env::var_os(v).is_some());
    let icons = include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource"));
    gio::resources_register(
        &gio::Resource::from_data(&glib::Bytes::from_static(icons)).expect("built with the app"),
    );
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .resource_base_path("/io/github/michaelmassoni/Chainmail")
        .flags(if debug_run {
            gio::ApplicationFlags::NON_UNIQUE | gio::ApplicationFlags::HANDLES_COMMAND_LINE
        } else {
            gio::ApplicationFlags::HANDLES_COMMAND_LINE
        })
        .build();

    app.connect_startup(move |app| {
        if !debug_run {
            attachment::clear_opened();
        }
        desktop::apply_settings();
        let provider = gtk::CssProvider::new();
        let mut css = CSS.to_owned();
        for (n, (_, rgb)) in chainmail_core::accounts::COLOURS.iter().enumerate() {
            css += &format!(".account-{n}, .account-{n}:hover {{ background: #{rgb:06x}; }}\n");
        }
        provider.load_from_string(&css);
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().expect("a display"),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        app.set_accels_for_action("win.toggle-sidebar", &["F9"]);
        app.set_accels_for_action("win.refresh", &["<Control>r", "F5"]);
        app.set_accels_for_action("window.close", &["<Control>w"]);
        app.set_accels_for_action("win.compose::", &["<Control>n"]);
        app.set_accels_for_action("win.search", &["<Control>f"]);
        app.set_accels_for_action("win.shortcuts", &["<Control>question"]);
        app.set_accels_for_action("app.quit", &["<Control>q"]);
        let weak = app.downgrade();
        let quit = move |ask: bool| {
            let Some(app) = weak.upgrade() else { return };
            let action = if ask { "win.quit" } else { "win.quit-now" };
            match main_window(&app) {
                Some(main) => drop(WidgetExt::activate_action(&main, action, None)),
                None => app.quit(),
            }
        };
        let action = gio::SimpleAction::new("quit", None);
        let on_action = quit.clone();
        action.connect_activate(move |_, _| on_action(true));
        app.add_action(&action);
        // Logging out: finish properly, so nothing is cut off half-way. There's no time for
        // questions, so drafts are saved.
        glib_unix::unix_signal_add_local(libc::SIGTERM, move || {
            quit(false);
            glib::ControlFlow::Continue
        });
    });
    // `chainmail mailto:…` starts a message, also when Chainmail is already running.
    // `chainmail --background` starts without a window, for starting at login.
    let quiet = Rc::new(Cell::new(false));
    let hide = quiet.clone();
    app.connect_command_line(move |app, line| {
        hide.set(line.arguments().iter().any(|a| a == "--background"));
        app.activate();
        hide.set(false);
        for argument in line.arguments().iter().skip(1) {
            let link = argument.to_string_lossy();
            if link.to_lowercase().starts_with("mailto:")
                && let Some(main) = main_window(app)
            {
                let _ = WidgetExt::activate_action(&main, "win.compose", Some(&link.to_variant()));
            }
        }
        glib::ExitCode::SUCCESS
    });
    app.connect_activate(move |app| {
        if let Some(window) = main_window(app) {
            if !quiet.get() {
                window.present();
            }
        } else if let Err(e) = window::open(app, started, !quiet.get()) {
            let dialog = adw::AlertDialog::new(Some("Chainmail Can't Start"), Some(&e.to_string()));
            dialog.add_response("close", "Close");
            let window = adw::ApplicationWindow::builder().application(app).build();
            window.present();
            let handle = window.clone();
            dialog.connect_response(None, move |_, _| handle.close());
            dialog.present(Some(&window));
        }
    });
    let code = app.run();
    leave(code.get().into());
}

/// The window with the mail in it, as opposed to one for writing a message.
fn main_window(app: &adw::Application) -> Option<adw::ApplicationWindow> {
    let windows = app.windows().into_iter();
    windows.filter_map(|w| w.downcast().ok()).next()
}

/// Exits without running libraries' own exit handlers. WebKitGTK 2.54 sometimes aborts in its
/// one, after HTML mail has been shown, leaving a crash report. The window has closed the store
/// by now, and every change was already on disk.
#[allow(unsafe_code)]
fn leave(code: i32) -> ! {
    let _ = std::io::Write::flush(&mut std::io::stdout());
    // SAFETY: `_exit` has no preconditions and never returns.
    unsafe { libc::_exit(code) }
}
