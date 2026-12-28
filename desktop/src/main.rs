mod desktop;
mod window;

use std::time::Instant;

use adw::prelude::*;
use gtk::{gio, glib};

pub const APP_ID: &str = "io.github.michaelmassoni.Satchel";

fn main() -> glib::ExitCode {
    let started = Instant::now();
    desktop::before_gtk_init();

    // Debug runs (screenshots, timing) must not hand off to a running copy.
    let debug_run = ["SATCHEL_SCREENSHOT", "SATCHEL_EXIT_ON_READY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some());
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(if debug_run {
            gio::ApplicationFlags::NON_UNIQUE
        } else {
            gio::ApplicationFlags::empty()
        })
        .build();

    app.connect_startup(|app| {
        desktop::apply_settings();
        app.set_accels_for_action("win.toggle-sidebar", &["F9"]);
        app.set_accels_for_action("window.close", &["<Control>w"]);
    });
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
        } else {
            window::open(app, started);
        }
    });
    app.run()
}
