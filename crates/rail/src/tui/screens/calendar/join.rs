//! `g j` (`calendar.join`): the chosen event's join link, through mail's "Open this link?"
//! question. The link is the provider's: `safe_link` must take it and its scheme must be https
//! (the provider read keeps only https links, through `https_link`, but the store is not
//! trusted), and only `y` hands it to the browser. Any other link gets mail's refusal, escaped.
//! Nothing chosen, or no link, gives a notice instead; a chosen event not in hand while a new
//! range is read gives nothing.

use url::Url;

use super::CalendarScreen;
use crate::tui::keys::Action;
use crate::tui::modals::{Confirm, Modal, link_confirm, refused_link};
use crate::tui::text::{escape, safe_link};

/// The one scheme a join link may have.
const HTTPS: &str = "https";
const NO_JOIN_LINK: &str = "This event has no join link.";

impl CalendarScreen {
    /// `g j`: with nothing chosen, how to choose; without a link, that there is none; else
    /// "Open this link?" for an https link and the refusal for any other.
    pub(super) fn join(&mut self) {
        if self.choice.id.is_none() {
            let text = self.choose_first();
            self.status.notify(text, self.tick);
            return;
        }
        // While a new range is read the day lists nothing, and with no answer held the event is
        // in hand nowhere: `g j` waits, as `J` and `K` do, and the header says the read is out.
        let Some(event) = self.chosen_event() else {
            return;
        };
        let Some(link) = (event.join_url.as_ref()).map(|link| link.get().clone()) else {
            self.status.notify(NO_JOIN_LINK, self.tick);
            return;
        };
        match join_confirm(&link) {
            Ok(confirm) => self.modal = Some(Modal::Confirm(confirm)),
            Err(text) => {
                tracing::warn!("refused to open a join link Rail does not accept");
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
        }
    }

    /// `y` to "Open this link?": the browser, or the bar's error when it will not start.
    pub(super) fn open_link(&mut self, url: &Url) {
        if let Err(error) = (self.ctx.opener)(url) {
            tracing::warn!(error = %error, "could not start the browser");
            let text = format!(
                "Could not start the browser: {}",
                escape(&error.to_string())
            );
            self.status.error(text, self.ctx.clock.now(), self.tick);
        }
    }

    /// `Choose an event first: J or K`, by the keys in force. `y` says it too.
    pub(super) fn choose_first(&self) -> String {
        let keys = &self.ctx.keymap;
        let next = keys.label(Action::CalendarNextEvent);
        let prev = keys.label(Action::CalendarPrevEvent);
        format!("Choose an event first: {next} or {prev}")
    }
}

/// "Open this link?" for `address` when `safe_link` takes it and it is https; else mail's
/// refusal.
fn join_confirm(address: &str) -> Result<Confirm, String> {
    let is_https = safe_link(address).is_some_and(|url| url.scheme() == HTTPS);
    if !is_https {
        return Err(refused_link(address));
    }
    link_confirm(address)
}
