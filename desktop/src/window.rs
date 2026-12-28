//! The main window: a hideable sidebar, then the message list beside the open message.

use std::cell::Cell;
use std::path::Path;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gio, glib, gsk};

pub fn open(app: &adw::Application, started: Instant) {
    let panes = adw::NavigationSplitView::builder()
        .min_sidebar_width(260.0)
        .max_sidebar_width(420.0)
        .sidebar_width_fraction(0.38)
        .sidebar(&list_page())
        .content(&message_page())
        .build();
    let outer = adw::OverlaySplitView::builder()
        .min_sidebar_width(180.0)
        .max_sidebar_width(240.0)
        .sidebar(&sidebar())
        .content(&panes)
        .build();
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Satchel")
        .default_width(1100)
        .default_height(720)
        .width_request(360)
        .height_request(300)
        .content(&outer)
        .build();
    window.add_action(&gio::PropertyAction::new(
        "toggle-sidebar",
        &outer,
        "show-sidebar",
    ));

    // Medium: the sidebar slides over the mail. Narrow: one pane at a time as well.
    let collapse = |width: f64| {
        let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            width,
            adw::LengthUnit::Sp,
        ));
        breakpoint.add_setter(&outer, "collapsed", Some(&true.to_value()));
        breakpoint
    };
    window.add_breakpoint(collapse(900.0));
    let narrow = collapse(600.0);
    narrow.add_setter(&panes, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(narrow);

    if let Some((w, h)) = debug_size() {
        window.set_default_size(w, h);
    }
    debug_run(&window, started);
    window.present();
}

fn page(header: &adw::HeaderBar, body: &impl IsA<gtk::Widget>) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    view.add_top_bar(header);
    view.set_content(Some(body));
    view
}

fn sidebar() -> adw::ToolbarView {
    let rows = gtk::ListBox::builder()
        .css_classes(["navigation-sidebar"])
        .build();
    let label = gtk::Label::builder()
        .label("All Inboxes")
        .xalign(0.0)
        .build();
    rows.append(&label);
    let header = adw::HeaderBar::builder()
        .title_widget(&adw::WindowTitle::new("Satchel", ""))
        .build();
    page(&header, &rows)
}

fn list_page() -> adw::NavigationPage {
    let header = adw::HeaderBar::new();
    header.pack_start(
        &gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Show Sidebar (F9)")
            .action_name("win.toggle-sidebar")
            .build(),
    );
    let empty = adw::StatusPage::builder()
        .icon_name("mail-unread-symbolic")
        .title("No Mail Yet")
        .description("Accounts arrive in the next milestone")
        .css_classes(["compact"])
        .build();
    adw::NavigationPage::new(&page(&header, &empty), "All Inboxes")
}

fn message_page() -> adw::NavigationPage {
    let empty = adw::StatusPage::builder()
        .title("No Message Selected")
        .css_classes(["compact"])
        .build();
    let header = adw::HeaderBar::builder().show_title(false).build();
    adw::NavigationPage::new(&page(&header, &empty), "Message")
}

/// `SATCHEL_EXIT_ON_READY=1` prints the time to the first frame and quits.
/// `SATCHEL_SCREENSHOT=file.png` saves the window and quits.
fn debug_run(window: &adw::ApplicationWindow, started: Instant) {
    let shot = std::env::var_os("SATCHEL_SCREENSHOT");
    if shot.is_none() && std::env::var_os("SATCHEL_EXIT_ON_READY").is_none() {
        return;
    }
    let window = window.clone();
    window.clone().connect_map(move |_| {
        let clock = window.frame_clock().expect("mapped window");
        let (window, shot) = (window.clone(), shot.clone());
        let done = Cell::new(false);
        clock.connect_after_paint(move |_| {
            if done.replace(true) {
                return;
            }
            println!("first frame: {} ms", started.elapsed().as_millis());
            let (window, shot) = (window.clone(), shot.clone());
            // Let icons and the opening animation settle before a screenshot.
            let wait = Duration::from_millis(if shot.is_some() { 600 } else { 0 });
            glib::timeout_add_local_once(wait, move || {
                if let Some(path) = shot {
                    save(&window, Path::new(&path));
                }
                window.close();
            });
        });
    });
}

fn save(window: &adw::ApplicationWindow, path: &Path) {
    let (width, height) = (window.width(), window.height());
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, width.into(), height.into());
    let texture = snapshot
        .to_node()
        .and_then(|node: gsk::RenderNode| Some(window.renderer()?.render_texture(&node, None)));
    match texture.map(|t| t.save_to_png(path)) {
        Some(Ok(())) => println!("saved {width}x{height}"),
        _ => eprintln!("screenshot failed"),
    }
}

/// `SATCHEL_SIZE=420x720` sets the window size, for checking the narrow layouts.
fn debug_size() -> Option<(i32, i32)> {
    let size = std::env::var("SATCHEL_SIZE").ok()?;
    let (width, height) = size.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}
