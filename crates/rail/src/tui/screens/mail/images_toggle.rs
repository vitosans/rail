//! `:images`: draw an HTML body's pictures or leave them out, and `:remote-images`: fetch
//! remote pictures always or only once a thread's are loaded, each for the session and in
//! `config.toml`; `I`: always fetch one sender's or one domain's remote pictures, or stop; and asking the daemon for the open messages' pictures, once each. Pictures
//! need rich mode and a terminal Rail could ask about its cells (`MailContext::picker`).

use std::collections::HashSet;

use super::MailScreen;
use super::themes::Saved;
use crate::tui::app::Effect;
use crate::tui::data::{MailEvent, PictureFailure};
use crate::tui::keys::{Action, Binding};
use crate::tui::modals::{Modal, Picker, PickerItem, PickerKind, TrustChoice};
use crate::tui::screens::reader::{
    DecodedPicture, PictureFailed, PictureSource, Reader, domain_entry,
};
use crate::tui::text::escape;

impl MailScreen {
    /// Flip images (the open reader's too), say so, and save: `images = false` when off; on
    /// removes the key, since on is the default.
    pub(super) fn toggle_images(&mut self) -> Vec<Effect> {
        self.ctx.images = !self.ctx.images;
        let picker = self.picker();
        if let Some(reader) = &mut self.reader {
            reader.set_images(picker);
        }
        let (notice, value) = if self.ctx.images {
            ("images: on", None)
        } else {
            ("images: off", Some(false))
        };
        let mut effects = self.flip_and_save(
            Some(notice.to_string()),
            "images",
            Saved::Bool(value),
            |result| MailEvent::ImagesSaved { result },
        );
        effects.extend(self.load_pictures());
        effects
    }

    /// Flip remote pictures (the open reader's too, fetching its pictures when on), say so,
    /// and save: `remote_images = true` when on; off removes the key, since off is the default.
    pub(super) fn toggle_remote_images(&mut self) -> Vec<Effect> {
        self.ctx.remote_images = !self.ctx.remote_images;
        if let Some(reader) = &mut self.reader {
            reader.set_remote(self.ctx.remote_images);
        }
        let (notice, value) = if self.ctx.remote_images {
            ("remote images: on", Some(true))
        } else {
            ("remote images: off", None)
        };
        let mut effects = self.flip_and_save(
            Some(notice.to_string()),
            "remote_images",
            Saved::Bool(value),
            |result| MailEvent::RemoteImagesSaved { result },
        );
        effects.extend(self.load_pictures());
        effects
    }

    /// `I`: when the cursor message's sender is trusted already, by address or by domain, stop
    /// trusting that entry. Otherwise ask whom to trust: the sender, or everyone at their
    /// domain, which is offered only when the receiving server vouched for it.
    pub(super) fn trust_sender(&mut self) -> Vec<Effect> {
        let Some((address, vouched)) = self.reader.as_mut().and_then(Reader::ask_trust) else {
            self.status.notify(
                "Move to a message to choose whose pictures to load.",
                self.tick,
            );
            return Vec::new();
        };
        let domain = domain_entry(&address);
        let listed = |entry: &str| {
            let list = &self.ctx.remote_images_from;
            list.iter().any(|a| a.to_lowercase() == entry)
        };
        if listed(&address) {
            return self.set_trust(address, false);
        }
        if let Some(domain) = domain.clone().filter(|d| listed(d)) {
            return self.set_trust(domain, false);
        }
        let mut items = vec![trust_item(TrustChoice::Sender, &address, "this sender")];
        if let Some(domain) = domain {
            items.push(if vouched {
                trust_item(TrustChoice::Domain, &domain, "everyone at this domain")
            } else {
                trust_item(
                    TrustChoice::UnvouchedDomain,
                    &domain,
                    "not verified for this mail",
                )
            });
        }
        let picker = Picker::new(PickerKind::Trust, items);
        self.modal = Some(Modal::Picker(picker));
        Vec::new()
    }

    /// The `I` chooser's answer for the cursor message's sender.
    pub(super) fn chose_trust(&mut self, choice: TrustChoice) -> Vec<Effect> {
        self.modal = None;
        let Some((id, address, vouched)) = self.reader.as_mut().and_then(Reader::confirmed_trust)
        else {
            self.status.notify(
                "The message changed. Choose its picture permissions again.",
                self.tick,
            );
            return Vec::new();
        };
        let entry = match choice {
            TrustChoice::Sender => address,
            TrustChoice::Domain if vouched => {
                let Some(domain) = domain_entry(&address) else {
                    return Vec::new();
                };
                domain
            }
            TrustChoice::Domain | TrustChoice::UnvouchedDomain => {
                let domain = domain_entry(&address).unwrap_or_default();
                let text = format!(
                    "Not trusting {}: the server did not verify that this mail came from it",
                    escape(&domain)
                );
                self.status.error(text, self.ctx.clock.now(), self.tick);
                return Vec::new();
            }
        };
        if let Some(reader) = &mut self.reader {
            reader.release_message_pictures(id);
        }
        self.set_trust(entry, true)
    }

    /// Save this address or domain and fetch pictures from the confirmed message and other
    /// vouched senders covered by the choice. Unrelated messages keep their own permissions.
    fn set_trust(&mut self, entry: String, trusted: bool) -> Vec<Effect> {
        let list = &mut self.ctx.remote_images_from;
        list.retain(|a| a.to_lowercase() != entry);
        if trusted {
            list.push(entry.clone());
        }
        let senders = self.trusted_senders();
        if let Some(reader) = &mut self.reader {
            reader.set_trusted(senders);
        }
        let choice = if trusted { "always" } else { "ask first" };
        let notice = format!("remote pictures from {}: {choice}", escape(&entry));
        let mut effects = self.flip_and_save(
            Some(notice),
            "remote_images_from",
            Saved::InList(entry, trusted),
            |result| MailEvent::RemoteImagesSaved { result },
        );
        effects.extend(self.load_pictures());
        effects
    }

    /// `remote_images_from` in lower case, as the reader matches senders.
    pub(super) fn trusted_senders(&self) -> HashSet<String> {
        let list = &self.ctx.remote_images_from;
        list.iter().map(|a| a.to_lowercase()).collect()
    }

    /// What a body with remote pictures held back starts with: the keys as bound.
    pub(super) fn remote_hint(&self) -> String {
        let keys = &self.ctx.keymap;
        format!(
            "Remote pictures are not shown; {} loads them, {} always for this sender or domain.",
            keys.label(Action::ReaderLoadImages),
            keys.label(Action::ReaderTrustImages),
        )
    }

    /// What a reader draws pictures with: none with images off or no terminal to ask.
    pub(super) fn picker(&self) -> Option<ratatui_image::picker::Picker> {
        self.ctx.picker.clone().filter(|_| self.ctx.images)
    }

    /// One `attachment.image` or `image.remote` per open message picture not asked for yet,
    /// as many as the reader has room for (`Reader::pictures_wanted`).
    pub(crate) fn load_pictures(&mut self) -> Vec<Effect> {
        let Some(reader) = self.reader.as_ref() else {
            return Vec::new();
        };
        let account = self
            .account_ids
            .iter()
            .position(|id| *id == Some(reader.account_id()))
            .and_then(|i| self.accounts.get(i))
            .map(|a| a.name.clone());
        let Some(account) = account else {
            return Vec::new();
        };
        let Some(reader) = self.reader.as_mut() else {
            return Vec::new();
        };
        let wanted = reader.pictures_wanted();
        if wanted.is_empty() {
            return Vec::new();
        }
        let request = reader.mark_pictures_asked(&wanted);
        wanted
            .into_iter()
            .map(|(id, remote, source)| {
                self.ctx
                    .link
                    .picture(account.clone(), id, remote, source, request.clone())
            })
            .collect()
    }

    /// A picture read: the open reader's own messages only; then the next ones waiting.
    pub(super) fn picture_read(
        &mut self,
        message_id: i64,
        source: PictureSource,
        request: &std::sync::Arc<()>,
        image: Result<DecodedPicture, PictureFailure>,
    ) -> Vec<Effect> {
        if let Some(reader) = self
            .reader
            .as_mut()
            .filter(|r| r.awaiting_picture(message_id, &source, request))
        {
            if matches!(source, PictureSource::Remote(_))
                && matches!(image, Err(PictureFailure::TemporaryNetwork))
            {
                let notice = download_failure_notice(
                    reader.allows_remote_pictures_for_thread(),
                    self.ctx.keymap.bindings(Action::ReaderLoadImages),
                );
                self.status.notify(notice, self.tick);
            }
            let image = image.map_err(|failure| match failure {
                PictureFailure::TemporaryNetwork | PictureFailure::Unavailable => {
                    PictureFailed::Download
                }
                PictureFailure::Undecodable => PictureFailed::Unreadable,
            });
            reader.picture_read(message_id, source, image);
        }
        self.load_pictures()
    }
}

fn download_failure_notice(thread_allowed: bool, load_keys: &[Binding]) -> String {
    let notice = "Could not download a picture.";
    match (thread_allowed, load_keys) {
        (true, [key, ..]) => format!("{notice} Press {key} to retry."),
        _ => notice.to_string(),
    }
}

/// One row of the `I` chooser: the entry, then what it covers.
fn trust_item(choice: TrustChoice, entry: &str, covers: &str) -> PickerItem {
    PickerItem {
        id: choice as i64,
        name: format!("{entry}  ({covers})"),
        checked: false,
        swatch: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unbound_picture_retry_only_reports_the_failure() {
        assert_eq!(
            download_failure_notice(true, &[]),
            "Could not download a picture."
        );
    }
}
