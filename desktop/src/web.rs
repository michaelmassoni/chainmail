//! Shows HTML mail without trusting it.
//!
//! Two independent barriers stop a message contacting anyone: the content policy that
//! `chainmail_core::message::html_page` puts first, and a web view whose only route to the network
//! is a proxy that doesn't exist. "Load images" uses a second view that does have a network.

use std::cell::OnceCell;

use adw::prelude::*;
use chainmail_core::message::html_page;
use gtk::glib;
use webkit::prelude::*;
use webkit::{
    NavigationPolicyDecision, NavigationType, NetworkProxyMode, NetworkProxySettings,
    NetworkSession, PolicyDecisionType, WebView,
};

const NOWHERE: &str = "http://127.0.0.1:9";

/// Created on first use: starting WebKit is slow, and plain text mail never needs it.
pub struct Web {
    pub widget: gtk::Overlay,
    stack: gtk::Stack,
    hint: gtk::Label,
    offline: OnceCell<WebView>,
    online: OnceCell<WebView>,
}

impl Web {
    pub fn new() -> Self {
        let hint = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::End)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .css_classes(["osd", "caption", "link-hint"])
            .can_target(false)
            .visible(false)
            .build();
        let stack = gtk::Stack::new();
        let widget = gtk::Overlay::builder().child(&stack).build();
        widget.add_overlay(&hint);
        Self {
            widget,
            stack,
            hint,
            offline: OnceCell::new(),
            online: OnceCell::new(),
        }
    }

    pub fn show(&self, html: &str, remote_images: bool) {
        let cell = if remote_images {
            &self.online
        } else {
            &self.offline
        };
        let view = cell.get_or_init(|| {
            let view = view(remote_images, &self.hint);
            self.stack.add_child(&view);
            view
        });
        self.hint.set_visible(false);
        view.load_html(&html_page(html, remote_images), None);
        self.stack.set_visible_child(view);
    }

    /// Drops the current message from memory and stops anything still loading.
    pub fn clear(&self) {
        for view in [&self.offline, &self.online]
            .into_iter()
            .filter_map(|v| v.get())
        {
            view.load_html("", None);
        }
    }
}

fn view(network: bool, hint: &gtk::Label) -> WebView {
    // Where the desktop gives no DPI, WebKit works out a zoom of NaN for every view but the first,
    // which then looks blank.
    if let Some(settings) = gtk::Settings::default()
        && settings.gtk_xft_dpi() <= 0
    {
        settings.set_gtk_xft_dpi(96 * 1024);
    }
    let session = NetworkSession::new_ephemeral();
    if !network {
        // The empty list matters: by default, local addresses skip the proxy.
        let nowhere = NetworkProxySettings::new(Some(NOWHERE), &[]);
        session.set_proxy_settings(NetworkProxyMode::Custom, Some(&nowhere));
    }
    let settings = webkit::Settings::builder()
        .enable_javascript(false)
        .enable_javascript_markup(false)
        .enable_dns_prefetching(false)
        .enable_media(false)
        .enable_webgl(false)
        .enable_webrtc(false)
        .enable_page_cache(false)
        .enable_developer_extras(false)
        .build();
    let view = WebView::builder()
        .network_session(&session)
        .settings(&settings)
        .hexpand(true)
        .vexpand(true)
        .build();
    view.connect_decide_policy(|view, decision, kind| {
        if kind == PolicyDecisionType::Response {
            return false;
        }
        let action = decision
            .downcast_ref::<NavigationPolicyDecision>()
            .and_then(|d| d.navigation_action());
        let Some(action) = action else {
            decision.ignore();
            return true;
        };
        let uri = action.request().and_then(|r| r.uri()).unwrap_or_default();
        // Our own `load_html` is the only navigation allowed inside the view.
        if uri == "about:blank" && kind == PolicyDecisionType::NavigationAction {
            return false;
        }
        if action.navigation_type() == NavigationType::LinkClicked && action.is_user_gesture() {
            open_link(view, &uri);
        }
        decision.ignore();
        true
    });
    // Right-click offers copying, not "open in new window", "download" or "reload".
    view.connect_context_menu(|_, menu, _| {
        use webkit::ContextMenuAction as A;
        for item in menu.items() {
            if !matches!(
                item.stock_action(),
                A::Copy | A::SelectAll | A::CopyLinkToClipboard | A::CopyImageToClipboard
            ) {
                menu.remove(&item);
            }
        }
        menu.items().is_empty()
    });
    let hint = hint.clone();
    view.connect_mouse_target_changed(move |_, target, _| {
        let link = target.link_uri();
        hint.set_visible(link.is_some());
        hint.set_text(&link.unwrap_or_default());
    });
    view
}

/// Opens web links in the user's browser, starts a message for mail links, and does nothing else.
pub fn open_link(widget: &impl IsA<gtk::Widget>, uri: &str) {
    let allowed = glib::Uri::peek_scheme(uri)
        .is_some_and(|s| ["http", "https"].contains(&s.to_lowercase().as_str()));
    if uri.to_lowercase().starts_with("mailto:") {
        let _ = widget.activate_action("win.compose", Some(&uri.to_variant()));
    } else if allowed {
        let window = widget.root().and_downcast::<gtk::Window>();
        gtk::UriLauncher::new(uri).launch(window.as_ref(), gtk::gio::Cancellable::NONE, |_| ());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// A web server that notes every path anyone asks for.
    fn tracker() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut data = [0; 2048];
                let n = stream.read(&mut data).unwrap_or(0);
                let request = String::from_utf8_lossy(&data[..n]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or("(connection)");
                log.lock().unwrap().push(path.to_owned());
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            }
        });
        (base, seen)
    }

    fn hostile(base: &str) -> String {
        format!(
            r#"<html><head>
            <link rel="stylesheet" href="{base}/css"><link rel="preload" as="image" href="{base}/preload">
            <link rel="preconnect" href="{base}"><link rel="prefetch" href="{base}/prefetch">
            <link rel="icon" href="{base}/icon"><base href="{base}/base/">
            <meta http-equiv="refresh" content="0;url={base}/refresh">
            <meta http-equiv="Content-Security-Policy" content="default-src * 'unsafe-inline'">
            <style>@import "{base}/import"; @font-face {{ font-family: f; src: url({base}/font); }}
            body {{ background: url({base}/background); font-family: f; }}</style>
            <script src="{base}/script"></script><script>new Image().src = "{base}/inline"; fetch("{base}/fetch")</script>
            </head><body background="{base}/attribute" onload="fetch('{base}/onload')">
            <img src="{base}/image"><img srcset="{base}/srcset 1x"><img src="relative" onerror="fetch('{base}/onerror')">
            <iframe src="{base}/iframe"></iframe><object data="{base}/object"></object><embed src="{base}/embed">
            <video src="{base}/video" poster="{base}/poster" autoplay></video><audio src="{base}/audio" autoplay></audio>
            <svg><image href="{base}/svg"/><use href="{base}/use#x"/></svg>
            <form action="{base}/form"><input type="image" src="{base}/input"></form>text</body></html>"#
        )
    }

    fn spin(time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn requests(run: impl FnOnce(&Web, &str)) -> Vec<String> {
        let (base, seen) = tracker();
        let web = Web::new();
        let window = gtk::Window::builder()
            .child(&web.widget)
            .default_width(600)
            .default_height(400)
            .build();
        window.present();
        run(&web, &hostile(&base));
        spin(Duration::from_secs(4));
        window.destroy();
        let mut seen = seen.lock().unwrap().clone();
        seen.sort();
        seen.dedup();
        seen
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn a_second_view_isnt_blank() {
        let webs = [Web::new(), Web::new()];
        let windows = webs.each_ref().map(|web| {
            let window = gtk::Window::builder().child(&web.widget).build();
            window.present();
            web.show("text", false);
            spin(Duration::from_millis(500));
            window
        });
        for web in &webs {
            assert_eq!(web.offline.get().unwrap().zoom_level(), 1.0);
        }
        windows.iter().for_each(|w| w.destroy());
    }

    /// See docs/development.md for running this off-screen.
    #[gtk::test]
    #[ignore = "needs a display"]
    fn hostile_mail_contacts_nobody() {
        assert_eq!(
            requests(|web, html| web.show(html, false)),
            [""; 0],
            "with both barriers"
        );
        assert_eq!(
            requests(|web, html| {
                web.show("", false);
                web.offline.get().unwrap().load_html(html, None);
            }),
            [""; 0],
            "the missing network must be enough by itself"
        );
        // Also proves the test can see requests when they do happen.
        let loaded = requests(|web, html| web.show(html, true));
        assert!(loaded.contains(&"/image".to_owned()), "{loaded:?}");
        let images = [
            "/image",
            "/srcset",
            "/background",
            "/attribute",
            "/svg",
            "/input",
            "/preload",
            "/poster",
            "/icon",
            "(connection)",
            "",
        ];
        let others: Vec<_> = loaded
            .iter()
            .filter(|p| !images.contains(&p.as_str()))
            .collect();
        assert!(others.is_empty(), "only images may load: {others:?}");
    }
}
