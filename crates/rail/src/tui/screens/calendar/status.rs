//! The calendar's sync state in mail's words, glyphs and ranks: the header's one phrase for
//! every account whose calendar is on, and each such account's part of the hint bar, which
//! also counts its changes waiting to be sent.

use std::fmt::Write as _;

use rail_core::ops::{CalendarQueueDepth, CalendarSyncStatus};

use crate::tui::clock::Clock;
use crate::tui::keys::Keymap;
use crate::tui::screens::mail::status::{
    NO_SYNC_YET, RANK_BROKEN, RANK_BUSY, RANK_SYNCED, worst_summary,
};
use crate::tui::screens::mail::{AccountEntry, Glyphs, StatusBar, Summary};
use crate::tui::text::escape;

/// The account's calendar state; `None` while its calendar is off or nothing is known yet.
pub(super) fn calendar_of<'a>(
    bar: &'a StatusBar,
    account: &AccountEntry,
) -> Option<&'a CalendarSyncStatus> {
    bar.status_of(account).and_then(|s| s.calendar.as_ref())
}

/// The header's summary: the daemon when it is not connected, else the worst calendar's state
/// (the first such account on a tie), else `Synced` at the earliest success, else no sync yet.
pub(super) fn summary(
    bar: &StatusBar,
    accounts: &[AccountEntry],
    glyphs: &Glyphs,
    keymap: &Keymap,
    clock: &Clock,
) -> Summary {
    if let Some(text) = bar.daemon_text(keymap) {
        return Summary { text, error: true };
    }
    let on: Vec<(&AccountEntry, &CalendarSyncStatus)> = accounts
        .iter()
        .filter_map(|a| calendar_of(bar, a).map(|c| (a, c)))
        .collect();
    let ranked: Vec<(u8, String)> = on
        .iter()
        .map(|(a, c)| rank(&escape(&a.label), c, glyphs))
        .collect();
    let worst = ranked.iter().map(|(r, _)| *r).max().unwrap_or(RANK_BUSY);
    if worst > RANK_SYNCED {
        return worst_summary(&ranked, worst);
    }
    let earliest = on.iter().filter_map(|(_, c)| c.last_success_at).min();
    let text = match earliest {
        Some(at) => format!("{} Synced {}", glyphs.account, clock.short(at)),
        None => NO_SYNC_YET.to_string(),
    };
    Summary { text, error: false }
}

/// A calendar's rank and the summary phrase it would give.
fn rank(name: &str, c: &CalendarSyncStatus, glyphs: &Glyphs) -> (u8, String) {
    if c.needs_auth {
        return (
            RANK_BROKEN,
            format!("{name} {} needs login", glyphs.problem),
        );
    }
    if c.pass_running {
        return (RANK_BUSY, format!("{} Syncing {name}", glyphs.syncing));
    }
    if c.last_error.is_some() {
        return (
            RANK_BROKEN,
            format!("{name} {} sync failed", glyphs.problem),
        );
    }
    if c.last_success_at.is_none() {
        return (RANK_BUSY, NO_SYNC_YET.to_string());
    }
    (RANK_SYNCED, String::new())
}

/// One account's part of the hint bar: its state as mail's `sync_part` words it, then its
/// changes waiting to be sent as mail counts its outbox.
pub(super) fn account_part(name: &str, c: &CalendarSyncStatus, glyphs: &Glyphs) -> String {
    let mut part = if c.needs_auth {
        format!("{name} {} needs login", glyphs.problem)
    } else if c.pass_running {
        format!("{name} {}", glyphs.syncing)
    } else if c.last_error.is_some() {
        format!("{name} {} sync failed", glyphs.problem)
    } else if c.last_success_at.is_none() {
        format!("{name} - no sync yet")
    } else {
        format!("{name} {}", glyphs.ok)
    };
    part.push_str(&queue_part(c.writes));
    part
}

/// ` sending…`, ` N queued` and ` N failed`, each only when it counts something.
fn queue_part(writes: CalendarQueueDepth) -> String {
    let mut part = String::new();
    if writes.sending > 0 {
        part.push_str(" sending…");
    }
    if writes.queued > 0 {
        let _ = write!(part, " {} queued", writes.queued);
    }
    if writes.failed > 0 {
        let _ = write!(part, " {} failed", writes.failed);
    }
    part
}
