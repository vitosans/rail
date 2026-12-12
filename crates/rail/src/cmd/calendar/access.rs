//! `rail calendar enable|disable <account>` as daemon clients. Enable is a sign-in that asks
//! for the calendar permissions as well, with the URL printed and Ctrl-C cancelling it, like
//! `rail account login`.

use rail_core::ops::op::{CalendarDisable, CalendarEnableBegin};
use rail_core::ops::{CalendarDisableRequest, CalendarEnableRequest};
use rail_core::paths::Paths;

use super::queue::dropped_line;
use crate::cmd::account::{report, saved};
use crate::cmd::pending::{client, interrupts, show, wait_or_cancel};

/// `rail calendar enable <name-or-address>`: sign in again with the calendar permissions; once
/// the daemon has read the calendar list on the new tokens, the account's calendar is on. An
/// unknown account fails before the browser opens.
pub async fn enable(paths: &Paths, who: &str) -> color_eyre::Result<()> {
    let client = client(paths).await?;
    let mut interrupt = interrupts()?;
    let request = CalendarEnableRequest {
        account: who.to_string(),
        open_browser: true,
    };
    let begun = client
        .call::<CalendarEnableBegin>(&request)
        .await
        .map_err(report)?;
    show(&begun);
    let account = saved(wait_or_cancel(&client, &begun.id, &mut interrupt).await?)?;
    println!(
        "Calendar on for \"{}\" ({}); its calendars appear after the next sync.",
        account.name, account.address
    );
    Ok(())
}

/// `rail calendar disable <name-or-address>`: turn the calendar off and delete the account's
/// stored calendars and events. Its tokens and your notes stay.
pub async fn disable(paths: &Paths, who: &str) -> color_eyre::Result<()> {
    let request = CalendarDisableRequest {
        account: who.to_string(),
    };
    let disabled = client(paths)
        .await?
        .call::<CalendarDisable>(&request)
        .await
        .map_err(report)?;
    println!(
        "Calendar off for \"{}\"; its stored calendars and events were removed.",
        disabled.account
    );
    if disabled.dropped > 0 {
        println!("{}", dropped_line(disabled.dropped));
    }
    Ok(())
}
