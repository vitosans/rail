//! Test-only access to the pure split dialog, without a second production Undo owner.

use super::*;

pub(crate) fn test_teach_epoch() -> SplitTeachEpoch {
    SplitTeachEpoch {
        generation: RuntimeGeneration(1),
        rebuild_id: "00000000-0000-4000-8000-000000000014".parse().unwrap(),
    }
}

pub(crate) fn test_teach_reply(thread: ThreadRef, rules: SplitRulesListResponse) -> SplitReply {
    SplitReply::TeachRead(SplitTeachReadResponse {
        thread,
        rules,
        epoch: test_teach_epoch(),
        lessons: Default::default(),
        proposals: Default::default(),
    })
}

impl SplitUi {
    pub(in crate::tui::screens::mail) fn set_teach_epoch(&mut self, epoch: SplitTeachEpoch) {
        self.set_teach_authority(epoch, Default::default(), Default::default());
    }

    pub fn view(
        &self,
        frame: &mut ratatui::Frame,
        area: ratatui::layout::Rect,
        theme: &crate::tui::theme::Theme,
        icons: rail_core::config::Icons,
    ) {
        let clock =
            crate::tui::clock::Clock::fixed(crate::tui::test_util::NOW, jiff::tz::TimeZone::UTC);
        self.view_at(frame, area, theme, icons, &clock, TeachUndo::Unavailable);
    }

    pub fn selected_id(&self) -> Option<SplitId> {
        self.selected
    }
    pub fn error(&self) -> Option<&'static str> {
        self.error
    }
    pub fn editor(&self) -> Option<&Editor> {
        self.editor.as_ref()
    }
    pub fn editor_mut(&mut self) -> Option<&mut Editor> {
        self.editor.as_mut()
    }
    pub fn route(&self) -> Option<&RouteDraft> {
        self.route.as_ref()
    }
    pub fn route_mut(&mut self) -> Option<&mut RouteDraft> {
        self.route.as_mut()
    }
    pub fn undo(&mut self, undo_token: UndoToken) -> Option<SplitEffect> {
        self.send(SplitCommand::Undo(SplitUndoRequest { undo_token }))
    }
}
