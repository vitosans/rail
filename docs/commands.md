# Commands

Every `rail` command, its flags and its exit codes.

- [Overview](#overview)
- [`rail`](#rail)
- [Accounts](#accounts)
- [Calendar](#calendar)
- [`rail secrets set`](#rail-secrets-set)
- [`rail sync`](#rail-sync)
- [`rail search`](#rail-search)
- [`rail doctor`](#rail-doctor)
- [The daemon](#the-daemon)
- [`rail mcp`](#rail-mcp)

## Overview

| Command | What it does |
|---|---|
| `rail` | Opens the mail screen, or the setup wizard when no account is configured. |
| `rail setup` | Opens the setup wizard to add an account. |
| `rail account add` | Adds an account, through the wizard or with flags. |
| `rail account login <account>` | Logs in again to an existing account. |
| `rail account list` | Lists accounts and whether their tokens are stored. |
| `rail account remove <account>` | Removes an account's config entry and tokens. |
| `rail calendar enable <account>`, `disable <account>` | Turns an account's calendar on or off. |
| `rail calendar list`, `agenda`, `show <id>` | Lists the calendars, prints the coming days' events, or one event. |
| `rail calendar invitations` | Lists the meeting invitations in mail. |
| `rail calendar rsvp <id> <answer>` | Answers an invitation: an event, or one in mail. |
| `rail calendar new`, `edit <id>`, `delete <id>` | Adds an event, changes one, or deletes one. |
| `rail calendar queue`, `undo <row>`, `retry <row>` | Lists calendar changes waiting to be sent, takes one back, or sends a failed one again. |
| `rail calendar note <when>`, `notes` | Edits, sets, removes or prints your private note for a day or an event, or lists your notes. |
| `rail secrets set` | Changes where tokens are kept. |
| `rail sync` | Wakes the sync and shows progress. |
| `rail search <query>` | Searches the store and each account's server. |
| `rail doctor` | Checks that everything is in order. |
| `rail daemon status`, `stop`, `run`, `install`, `uninstall` | Manage the background daemon. |
| `rail mcp` | Serves Rail's tools to an AI agent. |

## `rail`

Opens the mail screen when an account is configured, otherwise the setup wizard.

- Both need a terminal: in a pipe they print a hint and exit 2.
- A bad `config.toml` or `[keys]` entry is reported with its line before the terminal changes
  (exit 1).

See [Reading mail](reading.md) and [The setup wizard](accounts.md#the-setup-wizard).

## Accounts

| Command | What it does |
|---|---|
| `rail setup` | Opens the setup wizard to add an account. |
| `rail account add [gmail\|m365]` | With no flags, opens the wizard (with that provider chosen, if given). |
| `rail account add <gmail\|m365> --address <addr> --client-id <id> [--client-secret <secret>] [--tenant <tenant>] [--name <name>] [--color <colour>] [--store-secret-in-1password]` | Adds an account without the wizard, then opens the browser login. A partial set of flags exits 1 and names the missing one. |
| `rail account login <account>` | Logs in again to an existing account (name or address) and replaces its tokens; `config.toml` is untouched. |
| `rail account list` | Lists accounts and whether their tokens are stored, without reading the tokens. |
| `rail account remove <account>` | Removes the account's config entry and tokens; its mail stays in the store. Asks `Remove? [y/N]`; refuses (exit 1) when stdin or stdout is not a terminal. |

Where the `--client-id` and the rest come from: [Account setup](accounts.md).

## Calendar

| Command | What it does |
|---|---|
| `rail calendar enable <account>` | Logs in again to the account (name or address), asking for the calendar permissions as well as mail's, reads its calendar list once, then sets `calendar = true` for it in `config.toml`. Prints the sign-in URL; Ctrl-C cancels. If the sign-in, the permissions or the read fail, nothing changes and it exits 1. |
| `rail calendar disable <account>` | Removes `calendar` from the account and deletes its stored calendars and events; its tokens stay. Your notes stay. Its changes not sent yet are dropped, and, when any were dropped, a second line counts them (`1 change not sent yet was dropped.`). Safe to run again. |
| `rail calendar list [--account <account>]` | One line per calendar of each account with its calendar on: the account, the name, `primary` and `read-only` when they apply, when it last synced, and its `#` number, which `new --calendar` takes. |
| `rail calendar agenda [--from <YYYY-MM-DD>] [--days <1-60>] [--account <account>]` | The events of `--days` days (default 7) from `--from` (default today), under a heading per day, in the system's time zone: `09:00-09:30  <summary>  <your answer>  #<id>`. An answer not sent yet says where it is: `accepted (queued)` or `accepted (sending)`; when it failed, the answer the event shows without it is followed by `(not sent)`, so an invitation not answered before reads `needs reply (not sent)`. On an event you organize, your change not sent yet follows `organizer` the same way, as `(changes queued)`, `(changes sending)` or `(changes not sent)`, and a deletion that failed as `(deletion not sent)`. A new event has no number until a sync reads it back, and ends with `queued` instead of `#<id>`. Your note for a day follows its heading as `note: <first line>`, and an event you have a note on says `note` before its `#<id>`; a note's first line is cut as `notes` cuts it. A day no pass covered says `(not synced)`. Too many events for one answer end with `Showing the first N events; …`, and too many notes with `(more notes than one answer holds; narrow --days)`. |
| `rail calendar show <id>` | One event (the `#` number `agenda` prints): when, where, the organizer, your answer (with the same marks as `agenda`, and `(deletion queued)` or `(deletion sending)` while a deletion of an event you organize waits), the join link, the attendees and the description, then, when you have a note on the event, `Your note:` and the whole note, before the `#` number. An unknown number exits 1 with `no calendar event #<id>`. |
| `rail calendar invitations [--account <account>]` | One line per meeting invitation in mail received in the last 31 days, or whose start is still to come, newest first: `Wed 2025-10-08 08:30  Budget sync  from sam@example.com  no answer in Rail  m4812`. A repeating meeting is listed by its first occurrence, and an invitation whose time Rail cannot place is listed for 31 days after it arrived; a named `m<id>` is answered whatever its age. Before the answer it says `on your calendar: …` when the meeting on your calendar is not what the email says, and after the organizer a warning when the receiving server did not verify the organizer's address. A list cut short ends with `More invitations exist; …`. An unknown account, or one with its calendar off, exits 1. |
| `rail calendar rsvp m<id> <accept\|tentative\|decline> [--note <text>]` | Answers the invitation in mail `invitations` lists as `m<id>`, sent at once like an event's answer: `Accepted "<summary>" (m4812). Queued as r14: …`, then the address it is emailed to if Google Calendar does not have the meeting, or why it may not reach the organizer. `--series` exits 1: an invitation sets what it answers. A cancelled or replaced invitation, or a message without one, exits 1 with the reason. An id in neither form exits 2 with `An id is an event number such as 812 or an invitation such as m4812.`; one starting with `-` that is not a number is read as an option, and exits 2 as an unknown one. |
| `rail calendar rsvp <id> <accept\|tentative\|decline> [--series] [--note <text>]` | Answers an invitation (the `#` number `agenda` prints). The answer is queued and sent at once: `Accepted "<summary>" (#812). Queued as r14: …`, and `rail calendar undo r14` takes it back while it waits. `--series` answers every occurrence of the event's series; unless the occurrence you answer from already has that answer, a second change for that occurrence alone follows (`Queued as r14 and r15`), and `rail calendar undo r14 r15` takes both back. `--note` sends a note with the answer, one line of at most 500 characters. An event that already has the answer, answered without `--series` and with no note, prints `You already accepted "<summary>" (#812).` and queues nothing; with `--series` the answer is always queued. An event you organize, are not a guest of, or that was cancelled exits 1 with the reason, and so does `--series` on an event that does not repeat, and an event on a Google calendar someone else shared with you. An unknown number exits 1 with `no calendar event #<id>`. |
| `rail calendar new [--calendar <id>] [--file <path>\|-]` | Adds an event, sent at once: `Added "<title>" to <calendar> (<account>). Queued as r15: …`. Without `--file` it opens your editor on a new event's file, prints what saving does and asks `Save? [y/N]`, so it needs a terminal; anything but a yes prints `nothing was saved` and exits 1, and a file left as Rail wrote it prints `Nothing written, so no event was added.` on stderr and exits 0. `--file` reads the file, or standard input for `-`, and saves it without asking. `--calendar` takes the `#` number `list` prints (`3` or `#3`); without it the one calendar you can write to is used, and with several it exits 1 asking for `--calendar`. A file Rail refuses exits 1 with its line (`line 3: unknown header "Zone"`) or the reason. |
| `rail calendar edit <id> [--series]` | Changes an event you organize (the `#` number `agenda` prints) in your editor, prints each change and asks `Save? [y/N]`; the change is sent at once: `Saved your changes to "<title>" (#812). Queued as r15: …`. Anything but a yes prints `nothing was saved` and exits 1, and an unchanged file prints `No changes, so nothing was saved.` on stderr and exits 0. `--series` changes every occurrence (`… (#812) for the series.`); on an event that does not repeat it exits 1 before any file is written. A read-only calendar, an event you did not organize, or one waiting to be deleted exits 1 with the reason. Needs a terminal; there is no `--file` (see [Calendar](calendar.md#changing-and-deleting-events)). |
| `rail calendar edit --change <row>` | Opens a failed change, or a new event still waiting, again with its saved text (the `r<id>` `queue` prints, `r12` or `12`); saving takes its place: `Saved the new event "<title>" again (replaces r12).` or `Saved your changes to "<title>" again (replaces r12).`, then the queue line. Anything but a yes prints `nothing was saved` and exits 1, and a file left unchanged prints `No changes, so nothing was saved.` on stderr and exits 0. A change that is sent or being sent, or a new event Rail could not confirm, exits 1 with the reason. Needs a terminal. |
| `rail calendar delete <id> [--series]` | Deletes an event you organize: prints its summary, when, calendar and how many guests are told it is cancelled, then asks `Delete? [y/N]` (`Delete this occurrence? [y/N]` for a repeating event, `Delete the whole series? [y/N]` with `--series`). Yes sends it at once: `Deleting "<title>" (#812). Queued as r15: …`; anything else prints `nothing was deleted` and exits 1. It always asks, so it needs a terminal. The same events as `edit` are refused before the question. |
| `rail calendar queue [--account <account>]` | One line per calendar change waiting to be sent, oldest first: `r<id>`, the account, what it is, the summary, the start and the state (`queued, sends 09:41`, `queued, waiting since 09:41`, `sending`, `sent`, `failed: <error>`). A failed new event Rail could not confirm adds `Rail could not tell whether Google Calendar added it.` to its error (`Microsoft 365` on a Microsoft 365 account) when `config.toml` names its account. A listing cut short ends with `More changes are waiting; …`. An unknown account, or one with its calendar off, exits 1. |
| `rail calendar undo <row>...` | Takes back up to 64 changes (`r12` or `12`) not sent yet, one line each: `Took back r12.`, or `Too late to take back r12; …` for one being sent or sent (exit 0). A new event an earlier try may have added is followed by a second line: `An earlier try may have added this event; if it shows after the next sync, delete it there.` A row `queue` without `--account` does not list exits 1 with `no queued change r<id>` before anything is sent, a row past a listing cut short too; so does a row that is not one (`not a queued change: …`). |
| `rail calendar retry <row>` | Sends a failed change again now: `Sending r12 again.`, or `r12 is not waiting for a retry.` (exit 0). A new event Rail could not confirm is looked for first: `Looking for r12 first; Rail sends it again if Google Calendar does not have it.` (`Microsoft 365` on a Microsoft 365 account) when `config.toml` names its account, else `Sending r12 again.`; one an earlier try added that was deleted or moved since says `Checking r12 again.` A row `queue` without `--account` does not list (a row past a listing cut short too), or one that is not a row, exits 1. |
| `rail calendar note <when> [--file <path>\|- \| --remove \| --print]` | Your private note, kept in Rail and never sent, for a day (`2026-12-02`, `today`, `"dec 2"`), an event (the `#` number `agenda` prints) or a kept note (`k5`). Without a flag it opens your editor on the note, so it needs a terminal, and prints `Saved the note for Wed 2026-12-02.` or `Saved your note on "<summary>" (#812).`; a note that changed meanwhile asks `Save yours over it? [y/N]`, and a no keeps your text for the next edit and exits 1. `--file` sets the note from a file, or standard input for `-`, without asking; an empty one exits 1. `--remove` prints the note's first line and asks `Remove the note for Wed 2026-12-02? [y/N]`, so it needs a terminal; anything but a yes prints `nothing was removed` and exits 1. `--print` prints the note, or nothing when there is none (exit 0). An unknown event exits 1 with `no calendar event #<id>`, an unknown note with `no note k<id>`, and anything else with `not a day, an event id or a note id: <when>`. See [Calendar](calendar.md#notes). |
| `rail calendar notes [--from <day>] [--days <1-400>]` | Your notes of `--days` days (default 60) from `--from` (default 30 days before today), kept notes included, under a heading per day that has notes, in the system's time zone. `--from` takes a day as `note` does (`2026-12-02`, `today`, `fri`, `"dec 2"`; a day without a year is the next one); anything else exits 1 with `not a day: <text>`. A day's note reads `note         <first line>`, and an event's `08:30        <summary>  <first line>  #<id>` (`all day` for an all-day event), under the day the event starts, or under `--from` when it started before, with the start's day name (`Sun 23:00`) for a timed one. A kept note ends with `k<id>`, and `(not in Rail now)` follows its summary. A note shows its first line that is not blank, cut to 50 characters with `…`, or, when it is not cut and more lines follow, with ` …` after it; a summary is cut to 40. Too many notes for one answer end with `(more notes than one answer holds; narrow --days)`. See [Calendar](calendar.md#notes). |

`list`, `agenda` and `invitations` with no calendar to read print a note and exit 0
(`invitations` on stderr: `No account has the calendar on; rail calendar enable <account> turns it
on.`), and so do `queue` with nothing waiting (`No calendar changes are waiting.`, on stderr) and
`invitations` with none (`No invitations in the last 31 days.`, on stderr), and `notes` with none
(`No notes from Thu 2026-10-08 to Sun 2026-12-06.`, on stderr). `agenda`, `show`, `queue`, `invitations`,
`rsvp m<id>`, `new` (with or without `--file`), `edit`, `delete`, `note` with a day and `notes`
need the system time zone's IANA name; without one they ask you to set `TZ` and exit 1.

The permissions, what a Microsoft administrator may need to do first, and what a read leaves out:
[Calendar](calendar.md).

## `rail secrets set`

```sh
rail secrets set <keyring|file|1password> [--vault <vault>] [--account <account>] [--no-migrate]
```

Changes where tokens are kept and moves them there.

- `--no-migrate` changes the setting only; each account then needs `rail account login`.
- Asks `Change? [y/N]`; interactive only.

See [Tokens](security.md#tokens) and [Tokens in 1Password](configuration.md#tokens-in-1password).

## `rail sync`

```sh
rail sync [<account>] [--no-wait]
```

Wakes the sync for one account or all and shows progress (counts only, never mail) until caught
up.

- Newest mail arrives first, so recent mail is searchable within seconds. A first sync of a large
  mailbox takes hours (about 250 messages a minute, under Gmail's quota). Set
  [`history_days`](configuration.md#sync-settings) to sync only recent mail.
- It wakes the calendar sync of an account with its calendar on as well, but waits for mail
  alone.
- Ctrl-C stops watching, not the sync.
- If nothing changes for 10 minutes it stops watching (the sync goes on).
- If the daemon restarts, or restarts its sync, during the watch, it says which and waits for the
  new pass.
- `--no-wait` wakes it and exits 0.

| Exit code | Meaning |
|---|---|
| 0 | Caught up (or `--no-wait`). |
| 1 | A sync failed. |
| 2 | An account needs `rail account login`. |
| 130 | Ctrl-C. |

## `rail search`

```sh
rail search <query> [--account <account>] [--limit N]
```

Searches the local store and each account's mailbox on its server (Gmail's search, Microsoft
Graph's `$search`).

- One line per thread, newest first: date (UTC), account, sender, subject. Never a snippet or
  body.
- `--limit` is 1 to 100 (default 20).
- Results go to stdout, notes to stderr.
- Gmail's search syntax works for Gmail accounts. Microsoft 365 takes `from:`, `subject:`, `to:`,
  `body:` and plain words (see [Microsoft 365 mail](accounts.md#microsoft-365-mail)).
- When a server is busy or refuses the connection (`not searched on Gmail` or
  `not searched on Microsoft 365` says which), it is asked once more after a short wait. The local
  results still print.
- Exits 1 for an unknown account, or when nothing was found and a server search failed.

## `rail doctor`

A single health check. It reports on the config, the store, the token backend, each account's
tokens, `ai_send` and sync, the daemon and the login unit.

- It notes a `general.layout` this version treats as `auto`, and prints a `theme` line when
  `general.theme` is set.
- An account with its calendar on gets a `calendar` line under its `sync` line: the calendars
  and events stored, its changes not sent yet (`, 2 queued, 1 failed`, each when not zero) and
  when they last synced, or the last error (see [Calendar](calendar.md#syncing)).
- It exits non-zero for config, store, token-backend and token-read errors, and for an account,
  or an account's calendar, that needs a login or whose sync failed for good.
- Warnings and the login-unit line do not change the status.

## The daemon

| Command | What it does |
|---|---|
| `rail daemon status` | Shows whether the daemon runs, with pid, version and build, load and socket. When hosted sorting is active, it lists the accounts authorized to send mail to TypeSafe. It also shows the last local Teach me training result when available. Checking status leaves the daemon stopped and exits 1 if none is running. |
| `rail daemon stop` | Asks the daemon to exit once any save in flight is written; waits up to 35 seconds. |
| `rail daemon run` | Runs the daemon in the foreground (Ctrl-C or SIGTERM stops it cleanly). Rarely needed. |
| `rail daemon install` | Writes and enables a systemd user unit (Linux) or launchd agent (macOS) for the user running it that starts the daemon at login; stops a daemon already running first. If enabling fails it puts the previous state back and exits 1; if the daemon does not answer within 10 seconds it exits 1 with the unit's state (the unit stays installed). |
| `rail daemon uninstall` | Stops, disables and removes the login unit. |

How the daemon behaves: [The background daemon](configuration.md#the-background-daemon).

## `rail mcp`

Serves Rail's tools to an AI agent over MCP on stdin and stdout. See [MCP](mcp.md).
