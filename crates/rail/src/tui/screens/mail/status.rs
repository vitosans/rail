//! The status bar: each account's sync state from `sync.status` and `sync.progress`, whether
//! the daemon is reachable, one transient notice, and the recent errors `:errors` lists.

use std::collections::{HashSet, VecDeque};

use rail_core::error::ErrorClass;
use rail_core::ops::{AccountSyncStatus, ErrorCode, OpError, OutboxId, RowToken, SyncPhase};

use super::AccountEntry;
use super::header::thousands;
use super::view::Glyphs;
use crate::tui::clock::Clock;
use crate::tui::keys::{Action, Keymap};
use crate::tui::modals::{Check, ErrorRow};
use crate::tui::text::{escape, outside};

/// Ticks (250 ms each) a notice stays: five seconds.
pub const NOTICE_TICKS: usize = 20;
/// Errors `:errors` keeps.
pub const MAX_ERRORS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonState {
    Connecting,
    Connected,
    Unreachable,
    /// The watch was lost, but a request (a body fetch) got through since: the daemon is
    /// back, and live updates wait for `Ctrl-r`.
    Reachable,
}

/// One error as shown: when (Unix seconds) and the escaped text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorEntry {
    pub at: i64,
    pub text: String,
    /// The failed outbox row `Enter` in `:errors` sends again.
    pub retry: Option<rail_core::ops::RowToken>,
    /// The failed create or update `e` in `:errors` opens again.
    pub edit: Option<RowToken>,
    /// A new event Rail could not confirm: `Enter` looks for it first.
    pub checks: Option<Check>,
}

/// The header's one phrase for every account, and whether it is a problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub text: String,
    pub error: bool,
}

/// How bad an account's state is: the worst one names the summary.
pub(in crate::tui::screens) const RANK_SYNCED: u8 = 0;
pub(in crate::tui::screens) const RANK_BUSY: u8 = 1;
const RANK_RETRYING: u8 = 2;
const RANK_STOPPED: u8 = 3;
pub(in crate::tui::screens) const RANK_BROKEN: u8 = 4;

#[derive(Debug, PartialEq, Eq)]
enum NoticeKind {
    Message,
    Selection,
    Error,
}

#[derive(Debug)]
pub struct StatusBar {
    statuses: Vec<AccountSyncStatus>,
    pub daemon: DaemonState,
    /// First active tick, preserved across duplicate snapshots.
    training_since: Option<usize>,
    /// The notice, its expiry tick, and what produced it.
    notice: Option<(String, usize, NoticeKind)>,
    errors: VecDeque<ErrorEntry>,
    /// Accounts whose login hint was shown this session.
    hinted: HashSet<String>,
}

impl Default for StatusBar {
    fn default() -> Self {
        Self {
            statuses: Vec::new(),
            daemon: DaemonState::Connecting,
            training_since: None,
            notice: None,
            errors: VecDeque::new(),
            hinted: HashSet::new(),
        }
    }
}

/// An error on one line: Rail's message, the outside text labelled and escaped, the hint.
pub fn error_line(error: &OpError) -> String {
    let mut line = escape(&error.message);
    if let Some(detail) = &error.detail {
        line.push_str(&format!(" ({})", outside(detail.get())));
    }
    if let Some(hint) = &error.hint {
        line.push_str(&format!(" hint: {}", escape(hint)));
    }
    line
}

impl StatusBar {
    pub fn connected(&mut self, statuses: Vec<AccountSyncStatus>) {
        self.statuses = statuses;
        self.daemon = DaemonState::Connected;
    }

    pub fn progress(&mut self, status: AccountSyncStatus) {
        match self
            .statuses
            .iter_mut()
            .find(|s| s.address == status.address)
        {
            Some(known) => *known = status,
            None => self.statuses.push(status),
        }
    }

    pub fn connecting(&mut self) {
        self.daemon = DaemonState::Connecting;
        self.training_since = None;
    }

    pub(super) fn training_changed(&mut self, active: bool, tick: usize) {
        if active {
            self.training_since.get_or_insert(tick);
        } else {
            self.training_since = None;
        }
    }

    /// Skip the flicker for fits that finish within two ordinary screen ticks.
    pub(super) fn show_training(&self, tick: usize) -> bool {
        self.training_since
            .is_some_and(|since| tick.saturating_sub(since) >= 2)
    }

    /// The daemon went away (or could not be reached).
    pub fn lost(&mut self, error: &OpError, now: i64, tick: usize) {
        self.daemon = DaemonState::Unreachable;
        self.training_since = None;
        self.error(error_line(error), now, tick);
    }

    /// A request reached the daemon: after a lost watch, the daemon is reachable again.
    pub fn answered(&mut self) {
        if self.daemon == DaemonState::Unreachable {
            self.daemon = DaemonState::Reachable;
        }
    }

    /// A request failed in the way a lost link does (the daemon closed the connection or is
    /// not serving): after "reachable again", the daemon is unreachable once more.
    pub fn failed(&mut self, error: &OpError) {
        let link_down = error.code == ErrorCode::Daemon && error.class == ErrorClass::Transient;
        if link_down && self.daemon == DaemonState::Reachable {
            self.daemon = DaemonState::Unreachable;
        }
    }

    pub fn notify(&mut self, text: impl Into<String>, tick: usize) {
        self.notify_for(text, tick, NOTICE_TICKS);
    }

    pub(super) fn selection_notice(&mut self, text: impl Into<String>, tick: usize) {
        self.notice = Some((text.into(), tick + NOTICE_TICKS, NoticeKind::Selection));
    }

    pub(super) fn dismiss_selection(&mut self) {
        if matches!(self.notice, Some((_, _, NoticeKind::Selection))) {
            self.notice = None;
        }
    }

    /// Show `text` (already escaped) and keep it for `:errors`. The caller logs the code.
    pub fn error(&mut self, text: String, now: i64, tick: usize) {
        self.notice = Some((text.clone(), tick + NOTICE_TICKS, NoticeKind::Error));
        self.errors.push_back(ErrorEntry {
            at: now,
            text,
            retry: None,
            edit: None,
            checks: None,
        });
        if self.errors.len() > MAX_ERRORS {
            self.errors.pop_front();
        }
    }

    /// A notice that stays `ticks` ticks.
    pub fn notify_for(&mut self, text: impl Into<String>, tick: usize, ticks: usize) {
        self.notice = Some((text.into(), tick + ticks, NoticeKind::Message));
    }

    /// Drop the notice when it reads `text`; any other notice stays.
    pub fn dismiss(&mut self, text: &str) {
        if self.notice() == Some(text) {
            self.notice = None;
        }
    }

    /// `error`, kept in `:errors` with the outbox row `Enter` retries.
    pub fn error_with_retry(
        &mut self,
        text: String,
        now: i64,
        tick: usize,
        row: rail_core::ops::RowToken,
    ) {
        self.error(text, now, tick);
        if let Some(last) = self.errors.back_mut() {
            last.retry = Some(row);
        }
    }

    /// `error_with_retry`, and `e` in `:errors` opens the failed change `row` again.
    pub fn error_with_edit(&mut self, text: String, now: i64, tick: usize, row: RowToken) {
        self.error_with_retry(text, now, tick, row.clone());
        if let Some(last) = self.errors.back_mut() {
            last.edit = Some(row);
        }
    }

    /// `error_with_retry` for a new event Rail could not confirm, whose retry does `check` first.
    pub fn error_with_check(
        &mut self,
        text: String,
        now: i64,
        tick: usize,
        row: RowToken,
        check: Check,
    ) {
        self.error_with_retry(text, now, tick, row);
        if let Some(last) = self.errors.back_mut() {
            last.checks = Some(check);
        }
    }

    /// What the retry of `row` checks first, by the newest entry offering it.
    pub fn check_of(&self, row: OutboxId) -> Option<Check> {
        let offering = |e: &&ErrorEntry| e.retry.as_ref().is_some_and(|t| t.row == row);
        self.errors.iter().rev().find(offering)?.checks
    }

    /// Some `:errors` line still offers to retry `row`.
    pub fn offers_retry(&self, row: rail_core::ops::OutboxId) -> bool {
        self.errors
            .iter()
            .any(|e| e.retry.as_ref().is_some_and(|t| t.row == row))
    }

    /// A retried row's `:errors` lines no longer offer a retry, an edit or a check.
    pub fn retried(&mut self, row: rail_core::ops::OutboxId) {
        for entry in self
            .errors
            .iter_mut()
            .filter(|e| e.retry.as_ref().is_some_and(|t| t.row == row))
        {
            entry.retry = None;
            entry.edit = None;
            entry.checks = None;
        }
    }

    /// True the first time an account's login hint is asked for this session.
    pub fn first_login_hint(&mut self, account: &str) -> bool {
        self.hinted.insert(account.to_string())
    }

    pub fn tick(&mut self, tick: usize) {
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, until, _)| tick >= *until)
        {
            self.notice = None;
        }
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_ref().map(|(text, _, _)| text.as_str())
    }

    pub fn notice_is_error(&self) -> bool {
        matches!(self.notice, Some((_, _, NoticeKind::Error)))
    }

    pub fn errors(&self) -> impl DoubleEndedIterator<Item = &ErrorEntry> {
        self.errors.iter()
    }

    /// The `:errors` list's rows, newest first, each with its time and any retry.
    pub fn error_rows(&self, clock: &Clock) -> Vec<ErrorRow> {
        let rows = self.errors.iter().rev().map(|e| ErrorRow {
            text: format!("{}  {}", clock.short(e.at), e.text),
            retry: e.retry.clone(),
            edit: e.edit.clone(),
            checks: e.checks,
        });
        rows.collect()
    }

    pub(in crate::tui::screens) fn status_of(
        &self,
        account: &AccountEntry,
    ) -> Option<&AccountSyncStatus> {
        self.statuses
            .iter()
            .find(|s| s.address.eq_ignore_ascii_case(&account.address))
    }

    /// The header's summary: the daemon when it is not connected, else the worst account's
    /// state (the first such account on a tie), failed outbox rows before a stopped account,
    /// `stopped` alone when every account is, and `Synced` at the earliest success time when
    /// nothing is wrong.
    pub fn summary(
        &self,
        accounts: &[AccountEntry],
        glyphs: &Glyphs,
        keymap: &Keymap,
        clock: &Clock,
    ) -> Summary {
        if let Some(text) = self.daemon_text(keymap) {
            return Summary { text, error: true };
        }
        let ranked: Vec<(u8, String)> = accounts
            .iter()
            .map(|a| rank(&escape(&a.label), self.status_of(a), glyphs))
            .collect();
        let failed: u64 = accounts
            .iter()
            .filter_map(|a| self.status_of(a))
            .map(|s| s.outbox.failed)
            .sum();
        let worst = ranked.iter().map(|(r, _)| *r).max().unwrap_or(RANK_BUSY);
        if failed > 0 && worst <= RANK_STOPPED {
            let text = format!("{} {failed} failed", glyphs.problem);
            return Summary { text, error: true };
        }
        if worst == RANK_STOPPED && ranked.iter().all(|(r, _)| *r == RANK_STOPPED) {
            return Summary {
                text: "stopped".to_string(),
                error: true,
            };
        }
        if worst > RANK_SYNCED {
            return worst_summary(&ranked, worst);
        }
        let earliest = accounts
            .iter()
            .filter_map(|a| self.status_of(a))
            .filter_map(|s| s.last_success_at)
            .min();
        let text = match earliest {
            Some(at) => format!("{} Synced {}", glyphs.account, clock.short(at)),
            None => NO_SYNC_YET.to_string(),
        };
        Summary { text, error: false }
    }

    /// The daemon's state when it is not plainly connected.
    pub(in crate::tui::screens) fn daemon_text(&self, keymap: &Keymap) -> Option<String> {
        let refresh = keymap.label(Action::ListRefresh);
        match self.daemon {
            DaemonState::Connected => None,
            DaemonState::Connecting => Some("connecting to the daemon…".to_string()),
            DaemonState::Unreachable => Some(format!("daemon unreachable ({refresh} retries)")),
            DaemonState::Reachable => Some(format!(
                "daemon reachable again ({refresh} resumes live updates)"
            )),
        }
    }

    /// The bar's text (every part escaped): the notice, then each account.
    #[cfg(test)]
    pub fn line(&self, accounts: &[AccountEntry], glyphs: &Glyphs) -> String {
        let mut parts: Vec<String> = self.notice().map(str::to_string).into_iter().collect();
        for account in accounts {
            let status = self.status_of(account);
            parts.push(account_part(&escape(&account.label), status, glyphs));
        }
        parts.join("  ·  ")
    }
}

pub(in crate::tui::screens) const NO_SYNC_YET: &str = "– no sync yet";

/// The first account at the worst rank gives the phrase.
pub(in crate::tui::screens) fn worst_summary(ranked: &[(u8, String)], worst: u8) -> Summary {
    let text = ranked
        .iter()
        .find(|(r, _)| *r == worst)
        .map_or_else(|| NO_SYNC_YET.to_string(), |(_, text)| text.clone());
    Summary {
        text,
        error: worst >= RANK_STOPPED,
    }
}

/// An account's rank and the summary phrase it would give.
fn rank(name: &str, s: Option<&AccountSyncStatus>, glyphs: &Glyphs) -> (u8, String) {
    let Some(s) = s else {
        return (RANK_BUSY, NO_SYNC_YET.to_string());
    };
    let needs_login = (
        RANK_BROKEN,
        format!("{} {name} needs login", glyphs.problem),
    );
    if s.needs_auth {
        return needs_login;
    }
    match s.phase {
        SyncPhase::Idle if s.last_pass_failed => (
            RANK_BROKEN,
            format!("{} {name} sync failed", glyphs.problem),
        ),
        SyncPhase::Idle if s.last_success_at.is_none() => (RANK_BUSY, NO_SYNC_YET.to_string()),
        SyncPhase::Idle => (RANK_SYNCED, String::new()),
        SyncPhase::Stopped => (RANK_STOPPED, format!("{name} stopped")),
        SyncPhase::Retrying => (RANK_RETRYING, format!("{} retrying", glyphs.syncing)),
        SyncPhase::Backfill => {
            let count = match s.backfill_estimate {
                Some(total) => format!("{}/{}", thousands(s.backfill_fetched), thousands(total)),
                None => thousands(s.backfill_fetched),
            };
            (RANK_BUSY, format!("{} Backfill {count}", glyphs.syncing))
        }
        SyncPhase::Labels | SyncPhase::Delta | SyncPhase::Bodies | SyncPhase::Prune => {
            (RANK_BUSY, format!("{} Syncing {name}", glyphs.syncing))
        }
        SyncPhase::Unsupported => (RANK_BUSY, NO_SYNC_YET.to_string()),
        SyncPhase::NeedsAuth => needs_login,
    }
}

pub(super) fn account_part(
    name: &str,
    status: Option<&AccountSyncStatus>,
    glyphs: &Glyphs,
) -> String {
    let Some(s) = status else {
        return format!("{name} …");
    };
    let mut part = sync_part(name, s, glyphs);
    if s.outbox.sending > 0 {
        part.push_str(" sending…");
    } else if s.outbox.saving > 0 {
        part.push_str(&format!(" saving to {}…", s.kind.provider_name()));
    }
    if s.outbox.pending > 0 {
        part.push_str(&format!(" {} queued", s.outbox.pending));
    }
    if s.outbox.failed > 0 {
        part.push_str(&format!(" {} failed", s.outbox.failed));
    }
    part
}

fn sync_part(name: &str, s: &AccountSyncStatus, glyphs: &Glyphs) -> String {
    if s.needs_auth {
        return format!("{name} {} needs login", glyphs.problem);
    }
    match s.phase {
        SyncPhase::Unsupported => format!("{name} - no sync yet"),
        SyncPhase::Backfill => match s.backfill_estimate {
            Some(total) => format!(
                "{name} {} {}/{}",
                glyphs.syncing,
                thousands(s.backfill_fetched),
                thousands(total)
            ),
            None => format!(
                "{name} {} {}",
                glyphs.syncing,
                thousands(s.backfill_fetched)
            ),
        },
        SyncPhase::Labels | SyncPhase::Delta | SyncPhase::Bodies | SyncPhase::Prune => {
            format!("{name} {}", glyphs.syncing)
        }
        SyncPhase::Retrying => format!("{name} {} retrying", glyphs.syncing),
        SyncPhase::Stopped => format!("{name} stopped"),
        SyncPhase::NeedsAuth => format!("{name} {} needs login", glyphs.problem),
        SyncPhase::Idle if s.last_pass_failed => format!("{name} {} sync failed", glyphs.problem),
        SyncPhase::Idle => format!("{name} {}", glyphs.ok),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::clock::Clock;
    use crate::tui::test_util::{NOW, keymap, status, work_and_home};
    use jiff::tz::TimeZone;
    use rail_core::config::Icons;

    fn bar(statuses: Vec<AccountSyncStatus>) -> StatusBar {
        let mut bar = StatusBar::default();
        bar.connected(statuses);
        bar
    }

    #[test]
    fn dismissing_a_selection_notice_preserves_the_current_message_or_error() {
        let mut bar = StatusBar::default();
        bar.selection_notice("3 selected", 0);
        bar.dismiss_selection();
        assert_eq!(bar.notice(), None);

        bar.notify("archived 3", 1);
        bar.dismiss_selection();
        assert_eq!(bar.notice(), Some("archived 3"));

        bar.error("action failed".into(), NOW, 2);
        bar.dismiss_selection();
        assert_eq!(bar.notice(), Some("action failed"));
        assert!(bar.notice_is_error());
    }

    #[test]
    fn quick_fits_stay_quiet_and_reconnect_retires_old_training() {
        let mut bar = StatusBar::default();
        bar.training_changed(true, 4);
        assert!(!bar.show_training(5));
        bar.training_changed(false, 5);
        assert!(!bar.show_training(8));
        bar.training_changed(true, 10);
        bar.training_changed(true, 12);
        assert!(bar.show_training(12));
        bar.connecting();
        assert!(!bar.show_training(13));
    }

    fn summary_of(bar: &StatusBar) -> Summary {
        bar.summary(
            &work_and_home(),
            &Glyphs::of(Icons::Unicode),
            &keymap(),
            &Clock::fixed(NOW, TimeZone::UTC),
        )
    }

    #[test]
    fn every_account_synced_says_synced_at_the_earliest_time() {
        let mut work = status("work", "w@example.com", SyncPhase::Idle);
        work.last_success_at = Some(NOW - 60);
        let mut home = status("home", "h@example.com", SyncPhase::Idle);
        home.last_success_at = Some(NOW - 3_600);
        let s = summary_of(&bar(vec![work, home]));
        assert_eq!(
            s.text, "● Synced 11:40",
            "the earliest of the two, as Clock::short shows it"
        );
        assert!(!s.error);
    }

    #[test]
    fn the_worst_account_names_the_summary() {
        let cases: Vec<(SyncPhase, &str, bool)> = vec![
            (SyncPhase::Delta, "⟳ Syncing home", false),
            (SyncPhase::Retrying, "⟳ retrying", false),
            (SyncPhase::Stopped, "home stopped", true),
            (SyncPhase::NeedsAuth, "! home needs login", true),
        ];
        for (phase, text, error) in cases {
            let s = summary_of(&bar(vec![
                status("work", "w@example.com", SyncPhase::Idle),
                status("home", "h@example.com", phase),
            ]));
            assert_eq!(s.text, text, "{phase:?}");
            assert_eq!(s.error, error, "{phase:?}");
        }
    }

    #[test]
    fn a_backfill_shows_its_count_and_sync_failed_beats_syncing() {
        let mut home = status("home", "h@example.com", SyncPhase::Backfill);
        home.backfill_fetched = 1_200;
        home.backfill_estimate = Some(5_000);
        let s = summary_of(&bar(vec![
            status("work", "w@example.com", SyncPhase::Idle),
            home,
        ]));
        assert_eq!(s.text, "⟳ Backfill 1,200/5,000");
        let mut work = status("work", "w@example.com", SyncPhase::Idle);
        work.last_pass_failed = true;
        let s = summary_of(&bar(vec![
            work,
            status("home", "h@example.com", SyncPhase::Delta),
        ]));
        assert_eq!(s.text, "! work sync failed");
        assert!(s.error);
    }

    #[test]
    fn backfill_counts_carry_thousands_separators_in_the_summary_and_the_bar() {
        let mut home = status("home", "h@example.com", SyncPhase::Backfill);
        home.backfill_fetched = 1_200;
        home.backfill_estimate = Some(5_000);
        let glyphs = Glyphs::of(Icons::Unicode);
        assert_eq!(
            account_part("home", Some(&home), &glyphs),
            "home ⟳ 1,200/5,000"
        );
        home.backfill_fetched = 22_853;
        home.backfill_estimate = None;
        assert_eq!(account_part("home", Some(&home), &glyphs), "home ⟳ 22,853");
        let s = summary_of(&bar(vec![
            status("work", "w@example.com", SyncPhase::Idle),
            home,
        ]));
        assert_eq!(s.text, "⟳ Backfill 22,853");
    }

    #[test]
    fn failed_rows_are_summed_and_beat_a_stopped_account() {
        let mut work = status("work", "w@example.com", SyncPhase::Stopped);
        work.outbox.failed = 2;
        let mut home = status("home", "h@example.com", SyncPhase::Idle);
        home.outbox.failed = 1;
        let s = summary_of(&bar(vec![work, home]));
        assert_eq!(s.text, "! 3 failed");
        assert!(s.error);
    }

    #[test]
    fn every_account_stopped_is_just_stopped_and_a_lost_daemon_beats_everything() {
        let s = summary_of(&bar(vec![
            status("work", "w@example.com", SyncPhase::Stopped),
            status("home", "h@example.com", SyncPhase::Stopped),
        ]));
        assert_eq!(s.text, "stopped");
        let mut lost = bar(vec![status("work", "w@example.com", SyncPhase::Idle)]);
        lost.daemon = DaemonState::Unreachable;
        let s = summary_of(&lost);
        assert_eq!(s.text, "daemon unreachable (Ctrl-r retries)");
        assert!(s.error);
    }

    #[test]
    fn no_status_yet_and_no_success_time_say_no_sync_yet() {
        let s = summary_of(&bar(Vec::new()));
        assert_eq!(s.text, "– no sync yet");
        let mut fresh = status("work", "w@example.com", SyncPhase::Idle);
        fresh.last_success_at = None;
        let mut other = status("home", "h@example.com", SyncPhase::Idle);
        other.last_success_at = None;
        assert_eq!(summary_of(&bar(vec![fresh, other])).text, "– no sync yet");
        let synced = status("work", "w@example.com", SyncPhase::Idle);
        let mut never = status("home", "h@example.com", SyncPhase::Idle);
        never.last_success_at = None;
        let s = summary_of(&bar(vec![synced, never]));
        assert_eq!(s.text, "– no sync yet", "one account that never synced");
        assert!(!s.error);
    }

    fn row(row: i64) -> RowToken {
        let client_token = format!("t{row}");
        RowToken { row, client_token }
    }

    /// Each entry as its retry's and its edit's rows, and its check.
    fn kept(bar: &StatusBar) -> Vec<(Option<i64>, Option<i64>, Option<Check>)> {
        let id = |token: &Option<RowToken>| token.as_ref().map(|t| t.row);
        let entries = bar.errors().map(|e| (id(&e.retry), id(&e.edit), e.checks));
        entries.collect()
    }

    #[test]
    fn an_entry_to_edit_or_check_keeps_its_retry_until_retried_clears_all_three() {
        let mut bar = StatusBar::default();
        bar.error_with_edit("edit".into(), NOW, 0, row(1));
        bar.error_with_check("gone".into(), NOW, 0, row(2), Check::Again);
        bar.error_with_check("doubt".into(), NOW, 0, row(2), Check::SendsAgain);
        bar.error_with_edit("other".into(), NOW, 0, row(3));
        bar.error_with_retry("retry".into(), NOW, 0, row(4));
        let edit = |id: i64| (Some(id), Some(id), None);
        let check = |check| (Some(2), None, Some(check));
        let retry = (Some(4), None, None);
        let mut all = vec![edit(1), check(Check::Again)];
        all.extend([check(Check::SendsAgain), edit(3), retry]);
        assert_eq!(kept(&bar), all);
        assert_eq!(bar.check_of(2), Some(Check::SendsAgain), "the newest");
        assert_eq!((bar.check_of(1), bar.check_of(4)), (None, None));
        bar.retried(1);
        bar.retried(2);
        let cleared = (None, None, None);
        assert_eq!(kept(&bar), [cleared, cleared, cleared, edit(3), retry]);
        assert_eq!(bar.check_of(2), None);
    }

    #[test]
    fn the_rows_copy_each_entrys_edit_and_check_newest_first() {
        let mut bar = StatusBar::default();
        bar.error_with_edit("edit".into(), NOW, 0, row(1));
        bar.error_with_check("gone".into(), NOW, 0, row(2), Check::Again);
        bar.error("plain".into(), NOW, 0);
        let rows = bar.error_rows(&Clock::fixed(NOW, TimeZone::UTC));
        let copied: Vec<_> = rows.into_iter().map(|r| (r.edit, r.checks)).collect();
        let edit = (Some(row(1)), None);
        assert_eq!(copied, [(None, None), (None, Some(Check::Again)), edit]);
    }

    #[test]
    fn ascii_glyphs_and_an_escaped_account_name() {
        let mut bar = StatusBar::default();
        bar.connected(vec![status("work", "w@example.com", SyncPhase::Delta)]);
        let accounts = vec![crate::tui::screens::mail::AccountEntry {
            name: "Evil\u{7}Corp".into(),
            label: "Evil\u{7}Corp".into(),
            address: "w@example.com".into(),
            kind: rail_core::config::AccountKind::Gmail,
            color: None,
        }];
        let s = bar.summary(
            &accounts,
            &Glyphs::of(Icons::Ascii),
            &keymap(),
            &Clock::fixed(NOW, TimeZone::UTC),
        );
        assert_eq!(
            s.text, "~ Syncing Evil\\u{7}Corp",
            "escape writes the bell as its escape"
        );
    }
}
