# Troubleshooting

Common problems and messages, and what to do about each, grouped by area. Microsoft's own sign-in
error codes are at the end.

- [Start here](#start-here)
- [Logins and tokens](#logins-and-tokens)
- [The daemon](#the-daemon)
- [Sync](#sync)
- [Microsoft 365](#microsoft-365)
- [A folder cannot be synced](#a-folder-cannot-be-synced)
- [Drafts and writing](#drafts-and-writing)
- [Display](#display)
- [Microsoft sign-in errors](#microsoft-sign-in-errors)

## Start here

Start with `rail doctor`.

Every error Rail prints is followed by a line starting `hint:` that says what to do next. Words
from outside Rail (a provider's or the system's) are quoted on a line of their own.

## Logins and tokens

| Symptom | Fix |
|---|---|
| A token refresh fails with "refresh token rejected", or `rail doctor` shows tokens `missing` | `rail account login <name>`. Common after a revoked grant, a sign-in frequency policy, or tokens deleted from the keyring. |
| `the signed-in mailbox does not match this account's address` | Log in again and select the account's mailbox. For Google Workspace, configure its primary mailbox address rather than a custom alias. Existing credentials are kept. |
| Gmail asks you to log in again every week | The OAuth consent screen is still in "Testing"; publish it ("In production"). |
| No Secret Service (tty-only Linux, containers) | Set `secrets = "file"` under `[general]` before adding accounts, or move existing tokens with `rail secrets set file`. |
| "1Password is locked" or `op` not signed in | Unlock the app, or turn on its CLI integration; `rail doctor` checks with `op whoami`. |
| `macOS is keeping Rail's daemon from the 1Password app's data` (macOS, usually after an upgrade, with the daemon started at login) | macOS refuses the login daemon the 1Password app's data without asking, so `op` cannot see the app. Run `rail daemon uninstall` and start Rail from a terminal, or give the `rail` binary Full Disk Access (System Settings → Privacy & Security) and restart the daemon. See [Tokens in 1Password](configuration.md#tokens-in-1password). |
| The login URL did not open in a browser | Select it on screen and open it while Rail is still running. |

## The daemon

| Symptom | Fix |
|---|---|
| `no operation named "…"` | The daemon is from an earlier build. Rail now replaces an older build by itself; if you still see this, run `rail daemon stop`. |
| `rail doctor` fails because the daemon cannot start, e.g. the socket path is too long | Set `RAIL_RUNTIME_DIR` to a shorter directory. |
| "a Rail daemon is already running with different directories" | Run `rail daemon stop` from the shell that started it, or use the same `RAIL_*` settings. |
| "another Rail daemon is using this mail store" | A daemon started with another `RAIL_RUNTIME_DIR` already works on this data directory, and one mail store has one daemon. The line under the message names that daemon's runtime directory: stop it with `RAIL_RUNTIME_DIR=<that directory> rail daemon stop`, or run your command with the same `RAIL_RUNTIME_DIR`. To run two setups side by side, give each its own `RAIL_DATA_DIR` as well. `rail`, `rail doctor`, every other command and `rail daemon status` say the same thing. A session without `XDG_RUNTIME_DIR` (cron, `su`, some ssh setups) uses the state directory as its runtime directory, so it gets this refusal while a daemon from a normal session is running: set `XDG_RUNTIME_DIR` or `RAIL_RUNTIME_DIR` there to the directory the message names. |
| "another Rail daemon is using this mail store" after about 5 seconds, with a hint about a daemon left from an earlier session | A daemon outlived its runtime directory: on Linux a logout can remove `/run/user/<uid>` and leave the process, which still holds the mail store and can no longer be reached, so `rail daemon stop` does not find it. The line under the message gives its process id: stop it with `kill <that id>` (or find it with `pgrep -f 'rail daemon run'`), then run your command again. |
| "Rail was upgraded; restart this program" | An older `rail mcp` or wizard is still open after an upgrade; restart it. After a rebuild, if restarting does not help, this `rail` is the older build: run `rail daemon stop` (or use the newer binary). |
| `rail daemon install` says no user service manager answers | Some containers have no `systemctl --user`; the daemon still starts on demand. |
| Accounts with secrets in 1Password stop syncing after you log in again, and `rail daemon install` or `rail doctor` warns that the daemon started at login cannot read secrets from 1Password | The login unit's `PATH` has only system directories, so it does not find a Homebrew `op` in `/opt/homebrew/bin` (Apple Silicon) or `/home/linuxbrew/.linuxbrew/bin` (Linux); on an Intel Mac Homebrew links into `/usr/local/bin`, which is on it. Install 1Password's own package (on macOS it puts a root-owned `op` in `/usr/local/bin`), or set `[onepassword] op_path` to an `op` in a directory only you can write, then run `rail daemon install` again. When the warning says your `op_path` is refused, the daemon runs `op_path` and nothing else, so the package alone changes nothing: remove `op_path` from `config.toml` when you switch to the package, or point it at an `op` in a directory only you can write, then run `rail daemon install` again. |
| `rail doctor` warns that the login unit differs from the unit this install would write | The unit on disk is not the one `rail daemon install` would write now: another path for the binary (even another spelling of the same one), other directories or another `op_path`. You moved or reinstalled `rail` elsewhere, or the unit was written by Rail 0.12.0 or older and a Homebrew or Nix upgrade removed the versioned path it recorded; run `rail daemon install` again. |

More on the daemon: [The background daemon](configuration.md#the-background-daemon).

## Sync

| Symptom | Fix |
|---|---|
| A first sync is taking hours | Expected for a large mailbox; set `history_days` to sync only recent mail. `rail doctor` and `rail_sync_status` show progress. |

See [Sync settings](configuration.md#sync-settings).

## IMAP and SMTP connections

| Symptom | Fix |
|---|---|
| `IMAP connection timed out`, `failed to read the IMAP server greeting` or `unexpected EOF waiting for IMAP greeting`, with the hint `the server may use implicit TLS on this port` | Rail connected in clear and was waiting for the IMAP greeting: it never came, or what came was not a greeting. A server with implicit TLS on a port other than 993 does that. Set `imap_tls = "implicit"` for the account, or pass `--imap-tls implicit` to `rail account add imapsmtp`. Rail gives this hint only while it waits for the greeting, so nothing was sent on that connection, no password included. A sync failure shows the message without the hint; `rail account add` and the wizard show both. |
| `SMTP connection test timed out`, with no hint | Rail cannot tell how far an SMTP connection made in clear got, so it gives no advice here. The causes include a firewall, a server that stopped answering, and a server with implicit TLS on a port other than 465, which never greets a connection made in clear: for that one set `smtp_tls = "implicit"`, or pass `--smtp-tls implicit`. With `smtp_tls = "off"` the password may already have been sent unencrypted when the wait ended; the other modes send it only once TLS is up. |
| `the IMAP TLS handshake failed`, or `SMTP network error`, with the hint `the server may speak clear text first on this port` | Rail started TLS at once and the server answered with bytes that are not TLS, such as a clear-text greeting. If the server expects STARTTLS on that port, set `imap_tls = "starttls"` or `smtp_tls = "starttls"`. The same messages without the hint have another cause, named in the detail: a certificate that is expired or not trusted, a connection that was refused or closed, a name that does not resolve. Changing the TLS mode does not fix those. |
| An IMAP/SMTP account `needs a login` | The server refused the stored password, and Rail does not send it again. `rail sync` and `rail doctor` name both ways out: `rail secrets password <name>` stores a new password, and `rail account login <name>` asks for it and tests both servers first. Either starts the sync again. |
| `the IMAP server refuses passwords on an unencrypted connection; set imap_tls = "required" for this account`, and `rail sync` does not try again | The account has `imap_tls = "off"` and the server takes no password without TLS (`LOGINDISABLED`). Rail sent no password and paused the account's sync, so it stops connecting. Set `imap_tls = "required"` (or another mode with TLS) for the account in `config.toml`; the change starts the sync again. |
| The account's sync stays paused after the mail server's administrator fixed the server (for example `the IMAP server takes no password login, even over TLS (LOGINDISABLED)`, and password logins are allowed again) | Rail cannot see that the server changed, and a paused account is not tried by a poll or by `rail sync`. One of three things makes it try again: `rail secrets password <name>` (the same password will do), a changed value in the account's entry in `config.toml`, or a restart of the daemon with `rail daemon stop` (the next `rail` command starts it again). Then `rail sync <name>`. Actions queued meanwhile are sent once the sync has worked. |

See [TLS modes](accounts.md#tls-modes).

## Microsoft 365

| Symptom | Fix |
|---|---|
| `Microsoft 365 refused access: an administrator may need to grant consent (see "Work or school accounts and admin consent" in docs/accounts.md)` | An administrator grants consent, as in [Work or school accounts and admin consent](accounts.md#work-or-school-accounts-and-admin-consent), then run `rail account login <name>` if the login also fails. |
| `Microsoft 365 refused access to this message.` | Press `Ctrl-r` to sync. If Outlook reported that the message left its folder, Rail looks for it in the synced folders. When Outlook could not say where it is, Rail keeps the copy and asks again at each sync, for up to 100 such messages an account; copies beyond that stay until a full resync. Rail stops retrying these lookups when it starts a full resync. If Rail cannot confirm that a message is gone, its local copy may remain. A permission error alone keeps the cached copy. If actions fail across the account, check [administrator consent](accounts.md#work-or-school-accounts-and-admin-consent). |
| `this mailbox cannot be reached through Microsoft Graph (on-premises, unlicensed or inactive)` | The mailbox must be an Exchange Online mailbox with a licence. |
| `Outlook uses folders, not labels: press m to move.` | Expected: Outlook has folders, not labels. Press `m` to move the thread to a folder. |
| `This mailbox has no Archive folder; press m to move.` | The mailbox has no Archive folder and Rail never makes one. Press `m` to move the thread to a folder. |
| `This mailbox has no Deleted Items folder.` | `d` found no Deleted Items folder in the last folder listing, which an Exchange Online mailbox always has; Rail put the thread back. Press `Ctrl-r` to sync, or `m` to move the thread to a folder. |
| `Could not …: Rail holds no messages of this Microsoft 365 conversation` | The thread's messages left the store before the action was sent (another device moved or deleted them). Press `Ctrl-r`; the next sync shows where they are now. |
| `a folder cannot be synced: its sync link is longer than 4 KiB` | See [A folder cannot be synced](#a-folder-cannot-be-synced). |
| `the folder for this move no longer exists in Microsoft 365` | The folder was deleted in Outlook before the move was sent; Rail put the thread back. Press `m` and pick another folder. |
| `Microsoft 365 is busy or unavailable (HTTP 429)`, or `retrying` in `rail sync` | Microsoft is throttling the mailbox. Rail waits as long as Microsoft asks (up to two minutes at a time) and tries again. |
| A reply from Microsoft 365 is not in the Outlook conversation | The message it answered was gone from Outlook for good (Deleted Items emptied) before the send, so Rail sent the reply as a new message. |

When local copies appear to be missing, Rail checks each folder's changes once more for
moves that happened during the scan. If mail changed, a folder could not be read, or a
filtered folder listing hit Microsoft's 5,000-entry limit, Rail keeps the unconfirmed copies.
It also keeps messages whose lookup was refused alongside a mailbox permission error.
The first sync after upgrading an all-history account
(`history_days = 0`) rereads its folders once to check copies retained by older versions.
Accounts with a history window continue from their saved folder links. Older starred or
snoozed mail can therefore remain cached.

## A folder cannot be synced

The message is `a folder cannot be synced: its sync link is longer than 4 KiB`. It shows in the
header as `⚠ name sync failed`, and `:errors` names the folder after it, as
`(from outside Rail (the provider or the system): "Projects")`.

**Why.** Microsoft answered three times in a row with a sync link for that folder longer than Rail
keeps.

**What happens:**

- Rail stops syncing that folder until the daemon restarts (`rail daemon stop`). Every other
  folder goes on, and the mail Rail holds from it stays.
- Until the restart, or until the folder is deleted in Outlook, every pass counts as failed:
  `rail doctor`'s last-success time stops advancing and its sync check fails, and `rail sync`
  exits 1.
- Mail deleted on the server while the folder is given up on stays in Rail. A full resync (when
  Microsoft expires a sync link, a synced folder is deleted, or `history_days` grows) that runs
  while the folder is still given up on removes nothing, and a restart alone does not remove it
  either. It goes with the first full resync after a restart.

Please report it if it comes back.

## Drafts and writing

| Symptom | Fix |
|---|---|
| `reply_to: this draft keeps attachments forwarded from another message` | A `draft.save` update named another message than the one the draft's forwarded attachments come from. Remove the forwarded attachments from the update, or leave `reply_to` out (or as it was). Rail's own composer never sends such an update. |
| `reply_to: a new message answers no message` | A `draft.save` request had `kind: new` together with a `reply_to`. Leave `reply_to` out of a new message, or set `kind` to `reply`, `reply_all` or `forward`. Rail's own composer never sends that pair. |
| `Gmail no longer has this draft` | The draft was deleted in Gmail since Rail last synced, and its row goes after the next sync. A draft you already opened stays on this computer, and `s` saves it to Gmail again. |
| `Microsoft 365 no longer has this draft` | The draft was deleted in Outlook since Rail last synced, and its row goes after the next sync. A draft you already opened stays on this computer, and `s` saves it to Outlook again. |
| `draft: saving to Gmail, try again in a moment` | A save of this draft to Gmail is still on its way, so it cannot be discarded yet. Wait for `saving to Gmail…` to leave the status bar and press `d` again. |
| `draft: saving to Microsoft 365, try again in a moment` | A save of this draft to Outlook's Drafts is still on its way, so it cannot be discarded yet. Wait for `saving to Microsoft 365…` to leave the status bar and press `d` again. |
| Two copies of one draft in Gmail's Drafts | Creating a Gmail draft is tried once; a failure that hid a success can leave a second copy. Delete the extra one in Gmail. |
| The editor opens and Rail comes straight back with the message unchanged | A graphical editor that returns at once. Give it its wait flag in `general.editor`, e.g. `editor = "code --wait"`. |
| `cannot run "vi"` (or your editor's name) when writing | No editor was found: `general.editor`, `$VISUAL` and `$EDITOR` are unset or name a program that is not installed, and `vi` is missing. Set `general.editor`. |
| The editor's text is still on screen after it closes | Rail could not take the terminal back from the editor. It repaints the whole screen on the next frame and logs `could not take the terminal back from the editor` in `rail.log`. |
| `Could not send: Gmail refused the request (HTTP 400)` | Gmail refused the message and did not say why. The review opens again: check the addresses with `t` and send again. |

See [Writing mail](writing.md).

## Display

| Symptom | Fix |
|---|---|
| Colours look wrong or a theme does nothing inside tmux | Add `set -as terminal-features ",xterm-256color:RGB"` (tmux 3.2+) or `set -ga terminal-overrides ",*:Tc"` to `~/.tmux.conf`, and make sure `COLORTERM=truecolor` reaches the shell inside tmux. |
| Pictures are drawn in coarse half blocks inside tmux | Rail was started in a tmux session with no client attached, so it did not ask the terminal how it draws pictures. Restart Rail from an attached session. |

See [Themes](reading.md#themes) and [Pictures](reading.md#pictures).

## Microsoft sign-in errors

| Code | Meaning | What to do |
|---|---|---|
| `AADSTS65001` | Nobody has consented to Rail's permissions yet. | An administrator grants admin consent; non-administrators send them the URL the wizard shows. |
| `AADSTS90094` | Your organisation requires an administrator to approve apps. | Same: send the admin-consent URL, then retry with `r`. |
| `AADSTS50076`, `AADSTS50079` | MFA or another policy step is required. | Complete the prompt in the browser; if it keeps failing, ask your administrator. |
| `AADSTS50194` | A single-tenant app was used with the `common` endpoint. | Set the tenant to your tenant ID or domain. |
| `AADSTS50020` | The account belongs to a different tenant than the app. | Use an account from the app's tenant, or register the app for multiple organisations. |
| `AADSTS700016` | The application is not found in that tenant. | Check the client ID (Application (client) ID, not Object ID) and the tenant. |
| `AADSTS7000218` | Microsoft expected a client secret. | Enable "Allow public client flows" under **Authentication**. |
| `AADSTS50011` | The redirect URI does not match the registration. | Add `http://127.0.0.1` under **Mobile and desktop applications**. |
| `AADSTS53003` | A Conditional Access policy blocked the login. | Ask your administrator; the policy, not Rail, decides. |

See [Work or school accounts and admin consent](accounts.md#work-or-school-accounts-and-admin-consent).
