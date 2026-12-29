//! Leaving a mailing list from the message being read.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use satchel_core::unsubscribe::{self, Way};

use crate::web::open_link;
use crate::window::App;

impl App {
    pub fn unsubscribe(self: &Rc<Self>) {
        let Some((account, _)) = self.open.borrow().clone() else {
            return;
        };
        let message = self.reader.current.get();
        let raw = message.and_then(|id| self.store.raw(id).ok().flatten());
        let raw = raw.unwrap_or_default();
        match unsubscribe::way(&raw) {
            Some(Way::Ask(url)) => {
                let text = format!(
                    "Satchel will ask {} to take you off its mailing list.",
                    url.domain().unwrap_or_default()
                );
                let dialog = adw::AlertDialog::new(Some("Unsubscribe?"), Some(&text));
                dialog.add_responses(&[("cancel", "Cancel"), ("yes", "Unsubscribe")]);
                dialog.set_close_response("cancel");
                let weak = Rc::downgrade(self);
                dialog.connect_response(Some("yes"), move |_, _| {
                    let Some(this) = weak.upgrade().filter(|this| !this.demo) else {
                        return;
                    };
                    let task = this.engine.borrow().unsubscribe(url.clone());
                    glib::spawn_future_local(async move {
                        match task.await {
                            Ok(Ok(())) => this.say("Unsubscribed. It can take a few days to stop."),
                            Ok(Err(e)) => this.alert("Couldn't Unsubscribe", &format!("{e}.")),
                            Err(e) => this.alert("Couldn't Unsubscribe", &e.to_string()),
                        }
                    });
                });
                dialog.present(Some(&self.window));
            }
            Some(Way::Page(url)) => open_link(&self.window, url.as_str()),
            Some(Way::Write(link)) => {
                let accounts = self.accounts.borrow().clone();
                if let Some(account) = accounts.iter().find(|a| a.id() == account) {
                    let draft = unsubscribe::letter(account, &raw, &link);
                    self.compose(draft, account, &[], None);
                }
            }
            None => {}
        }
    }
}
