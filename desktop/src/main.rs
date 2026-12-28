mod actions;
mod attachment;
mod desktop;
mod list;
mod reader;
mod setup;
mod sidebar;
mod web;
mod window;

use std::time::Instant;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

pub const APP_ID: &str = satchel_core::APP_ID;

const CSS: &str = "
.thread { padding: 8px 6px; }
.thread .unread-dot { min-width: 8px; min-height: 8px; border-radius: 4px; background: @accent_bg_color; }
.thread .count { padding: 0 6px; border-radius: 8px; background: alpha(currentColor, 0.1); }
.account-dot { min-width: 8px; min-height: 8px; border-radius: 4px; }
.account-0 { background: @green_4; }
.account-1 { background: @orange_3; }
.account-2 { background: @purple_3; }
.account-3 { background: @red_3; }
.reader-text { background: none; }
.toggle-folders { min-width: 22px; min-height: 22px; padding: 0; margin: -4px 0; }
.link-hint { padding: 4px 10px; border-radius: 0 8px 0 0; }
";

fn main() {
    let started = Instant::now();
    desktop::before_gtk_init();

    // Debug runs (screenshots, timing, demo mail) must not hand off to a running copy.
    let debug_run = [
        "SATCHEL_SCREENSHOT",
        "SATCHEL_EXIT_ON_READY",
        "SATCHEL_DATA",
    ]
    .iter()
    .any(|v| std::env::var_os(v).is_some());
    let icons = include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource"));
    gio::resources_register(
        &gio::Resource::from_data(&glib::Bytes::from_static(icons)).expect("built with the app"),
    );
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .resource_base_path("/io/github/michaelmassoni/Satchel")
        .flags(if debug_run {
            gio::ApplicationFlags::NON_UNIQUE
        } else {
            gio::ApplicationFlags::empty()
        })
        .build();

    app.connect_startup(move |app| {
        if !debug_run {
            attachment::clear_opened();
        }
        desktop::apply_settings();
        let provider = gtk::CssProvider::new();
        provider.load_from_string(CSS);
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().expect("a display"),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        app.set_accels_for_action("win.toggle-sidebar", &["F9"]);
        app.set_accels_for_action("win.refresh", &["<Control>r", "F5"]);
        app.set_accels_for_action("window.close", &["<Control>w"]);
    });
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
        } else if let Err(e) = window::open(app, started) {
            let dialog = adw::AlertDialog::new(Some("Satchel Can't Start"), Some(&e.to_string()));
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

/// Exits without running libraries' own exit handlers. WebKitGTK 2.54 sometimes aborts in its
/// one, after HTML mail has been shown, leaving a crash report. The window has closed the store
/// by now, and every change was already on disk.
#[allow(unsafe_code)]
fn leave(code: i32) -> ! {
    let _ = std::io::Write::flush(&mut std::io::stdout());
    // SAFETY: `_exit` has no preconditions and never returns.
    unsafe { libc::_exit(code) }
}
