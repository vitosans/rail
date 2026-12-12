//! What every command that begins a browser sign-in shares: the daemon client, the printed
//! URL, Ctrl-C, and the wait for the sign-in to finish.

use rail_core::daemon::DaemonClient;
use rail_core::ops::op::PendingWait;
use rail_core::ops::{BeginResponse, PendingId, PendingState, WaitRequest, WaitResponse};
use rail_core::paths::Paths;
use tokio::signal::unix::{Signal, SignalKind, signal};

use super::account::{cancel, report};
use crate::daemon_link;

pub(crate) async fn client(paths: &Paths) -> color_eyre::Result<DaemonClient> {
    daemon_link::connector(paths).client().await.map_err(report)
}

/// The daemon has already asked the browser to open; the URL is printed too, so a failed
/// opener still leaves the user a way in.
pub(crate) fn show(begun: &BeginResponse) {
    println!(
        "Open this URL in your browser if it does not open by itself:\n\n  {}\n",
        begun.url
    );
    if !begun.opened {
        eprintln!("rail: could not start the browser; open the URL above by hand");
    }
}

/// Ctrl-C from now on, delivered to `wait_or_cancel` instead of ending the process. Taken just
/// before the login begins, so a Ctrl-C that arrives while it starts still cancels it; one while
/// the daemon is still being reached ends the command as usual, with nothing begun.
pub(crate) fn interrupts() -> color_eyre::Result<Signal> {
    Ok(signal(SignalKind::interrupt())?)
}

/// Wait for the login to finish. Ctrl-C cancels it, unless the save has already started, in
/// which case the save is waited for: it is never interrupted.
pub(crate) async fn wait_or_cancel(
    client: &DaemonClient,
    id: &PendingId,
    interrupt: &mut Signal,
) -> color_eyre::Result<WaitResponse> {
    let wait = WaitRequest {
        id: id.clone(),
        timeout_secs: None,
    };
    loop {
        tokio::select! {
            answer = client.call::<PendingWait>(&wait) => {
                let answer = answer.map_err(report)?;
                if answer.state.is_finished() {
                    return Ok(answer);
                }
            }
            _ = interrupt.recv() => {
                let answer = cancel(client, id).await?;
                if answer.state != PendingState::Saving {
                    return Ok(answer);
                }
            }
        }
    }
}
