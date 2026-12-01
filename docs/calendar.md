# Calendar

Turning an account's calendar on and off, and how it syncs. Every account starts with it off, and
an account with the calendar off never asks Google or Microsoft for calendar permissions.

- [Turning it on](#turning-it-on)
  - [Google](#google)
  - [Microsoft](#microsoft)
- [Syncing](#syncing)
- [Reading your calendar](#reading-your-calendar)
  - [What Rail cuts](#what-rail-cuts)
- [The Calendar screen](#the-calendar-screen)
- [Turning it off](#turning-it-off)

## Turning it on

```sh
rail calendar enable <account>
```

`<account>` is the account's name or address. Rail signs in to the account again, asking for the
calendar permissions as well as mail's, then turns its calendar on: `calendar = true` in the
account's `[[accounts]]` table (see [Configuration](configuration.md#accounts)).

- Like `rail account login`, it opens the browser and prints the sign-in URL; Ctrl-C cancels.
  Sign in as the same mailbox.
- Before saving anything, Rail checks that the sign-in granted the calendar permissions and reads
  the account's calendar list once. If either fails, nothing changes: the old tokens stay and the
  calendar stays off.
- From then on every `rail account login` for the account asks for the calendar permissions too.
  If a later login comes back without them, mail still logs in.

| Provider | Permissions added to mail's |
|---|---|
| Google | `https://www.googleapis.com/auth/calendar.events` and `https://www.googleapis.com/auth/calendar.calendarlist.readonly` (the first cannot list calendars) |
| Microsoft | `Calendars.ReadWrite` |

### Google

The Google Cloud project behind the account's OAuth client needs the Google Calendar API turned
on, as it needed the Gmail API. With `gcloud` (see
[The same steps with `gcloud`](accounts.md#the-same-steps-with-gcloud)):

```sh
gcloud services enable calendar-json.googleapis.com --project <project-id>
rail calendar enable <account>
```

In Google Cloud Console, enable the **Google Calendar API** in the same project instead. If the API
is still off, `rail calendar enable` stops after the sign-in and its message names this command.

Google asks for mail and calendar together, on one consent page. Tick every box: with a calendar
box left unticked, `rail calendar enable` names the missing permission, and you run it again.

Rail's setup adds no scopes on the Google Auth Platform's **Data Access** page, for mail or for the
calendar; the sign-in asks for them.

### Microsoft

Personal Microsoft accounts, and organisations that let users approve apps themselves, need nothing
more: Microsoft's consent page shows the calendar permission, and you accept it.

Where an administrator approves apps for everyone ([Admin consent](accounts.md#admin-consent)), the
app registration must list `Calendars.ReadWrite` first, and the administrator then approves again.
With `az`:

```sh
az ad sp show --id 00000003-0000-0000-c000-000000000000 --query "oauth2PermissionScopes[?value=='Calendars.ReadWrite'].{value:value, id:id}" --output table
az ad app permission add --id <app-id> --api 00000003-0000-0000-c000-000000000000 --api-permissions <calendars-readwrite-id>=Scope
az ad app permission admin-consent --id <app-id>
```

- `az ad sp show` prints the id of Microsoft Graph's `Calendars.ReadWrite` permission; use it as
  `<calendars-readwrite-id>`.
- `<app-id>` is the Application (client) ID, the account's `client_id`.

In the portal: the app's **API permissions**, **Add a permission**, **Microsoft Graph**,
**Delegated permissions**, `Calendars.ReadWrite`; then **Grant admin consent for
&lt;organisation&gt;**.

The setup wizard's **I am an administrator of this tenant**, the admin-consent URL Rail shows with
a consent error, the portal's **Grant admin consent** and `az ad app permission admin-consent` all
approve the permissions the registration lists (Rail's admin-consent URL asks for `.default`, which
means that list). An approval given while the registration listed mail alone does not cover the
calendar: add `Calendars.ReadWrite`, then approve again. Until then `rail calendar enable` fails
and says that an administrator must add the permission and consent again.

## Syncing

While the daemon runs, each account with its calendar on syncs it beside its mail.

- **What a pass reads:** the account's calendar list, then the events of every calendar on it,
  one request at a time. Events are read from 31 days back to 183 days ahead, in whole UTC days:
  from midnight UTC at the start of the day 31 days before today to midnight UTC at the end of
  the day 183 days after it.
- **What it keeps:** what the last good read of each calendar returned. A calendar that is no
  longer listed goes with its events, and so does an event no longer returned.
- **How often:** every [`poll_interval`](configuration.md#sync-settings), but never more often
  than every 5 minutes. `rail sync` wakes it too, though it waits for mail alone.
- **When a read fails:** a calendar whose events cannot be read keeps what was stored for it,
  while the others are still updated. The next pass tries again. An empty calendar list counts
  as a failure and changes nothing, since every account has a calendar of its own.
- **When the account needs a new login:** the calendar sync waits until the account signs in
  again. Use `rail calendar enable <account>`: unlike `rail account login`, it checks that the
  calendar permissions were granted.
- **Its status:** `rail doctor` shows a `calendar` line under the account's `sync` line, with the
  number of calendars and events stored and when they last synced. A login it needs, or an error
  that will not mend by itself, fails the check; any other error is a warning.

## Reading your calendar

```sh
rail calendar list [--account <account>]
rail calendar agenda [--from <YYYY-MM-DD>] [--days <1-60>] [--account <account>]
rail calendar show <id>
```

They print what the last pass stored, for the accounts with their calendar on (or the one
`--account` names), and never ask Google or Microsoft. Every calendar of the account is read,
including one hidden in the provider's own calendar list. With no calendar to read yet, `list` and
`agenda` say how to turn one on and exit 0; a calendar just turned on shows after its first pass.

- **`list`:** one line per calendar: the account, the calendar's name, `primary` and `read-only`
  when they apply, then `synced 3 min ago` (or `just now`, `2 h ago`, `4 days ago`) or
  `not synced yet`.
- **`agenda`:** `--days` days (7 unless given, at most 60) from `--from` (today unless given).
  Each day has a heading, `Mon 2026-11-30`, then its events:

  ```text
  Mon 2026-11-30
    all day      Offsite  #812
    09:00-09:30  Standup  accepted  #813
    23:00-Tue 01:00  Late call  organizer  #814
  ```

  - The answer is yours: `organizer`, `accepted`, `tentative`, `declined` or `needs reply`, or
    `cancelled` for a cancelled event. An event with nothing to answer shows none.
  - An event that runs past midnight is listed under each day it touches; a time on another day
    carries that day's name.
  - `(not synced)` under a day means no calendar's last pass covered it: the day is outside the
    window Rail syncs (see [Syncing](#syncing)), or no pass has finished yet. Its events may be
    missing.
- **`show <id>`:** the event whose number `agenda` printed after `#`: its summary, then `When:`,
  `Where:`, `Organizer:`, `Your response:` and `Join:` (each only when the event has it), the
  attendees with their answers, and the description. It ends with the `#` number. `Join:` is
  the meeting's `https://` link; a link of another kind, or one with a user name or password
  before the host (`https://meet.google.com@example.com/` opens `example.com`), is left out.

Times are in the system's time zone: `TZ`, or the system setting. `agenda` and `show` need the
zone's IANA name, such as `America/Los_Angeles`. A zone given as a POSIX rule
(`TZ=PST8PDT,M3.2.0,M11.1.0`) has none, and they ask you to set `TZ` to a name.

Text from the provider is printed escaped: a control or invisible formatting character shows as
its code (`\u{1b}`), so an event cannot move the cursor, colour the terminal or hide text. On an
agenda line a summary is cut to 120 characters with `…`.

### What Rail cuts

One answer from the daemon carries at most 1 MiB, so a calendar read keeps within it:

- **An agenda with too many events** shows the earliest ones, at most 10,000, stops after the day
  of the last one shown, and ends with `Showing the first N events; use --days or --account to
  see the rest.` Fewer days, or one account, shows the rest.
- **A long field** (a summary, a location, a name or an address) is cut to 1,024 characters
  ending in `…`. A join link longer than that is left out instead, since a cut link opens the
  wrong page.
- **A long description** is cut to fit 256 KiB; `show` ends it with
  `(the description goes on; Rail shows the first 256 KiB)`.
- **The attendees** are shown in the provider's order until they fill 256 KiB; `show` ends the list
  with `and N more attendees Rail does not show`.

## The Calendar screen

In the mail screen, `C` shows the calendar screen, and `C` there goes back to mail. It works from
the thread list, the sidebar and the reader; a text field takes `C` as text, and an open box keeps
it. The key is the `calendar.switch` action, so `[keys]` can move it (see
[Keys](keys.md#where-actions-work)).

The screen does not list events yet; `rail calendar agenda` does. What it shows:

- **The body:** `Loading…` until the daemon answers, then how to turn a calendar on while no
  account has it on, or `Waiting for the first calendar sync…` until a calendar that is on has
  synced once.
- **The header:** the daemon's state when it is not connected, else the account whose calendar is
  worst off (`work ! needs login`, `work ! sync failed`, `⟳ Syncing work`), else
  `● Synced 12:39`, the time of the oldest last sync.
- **The key bar:** `C mail` and `? help`, then each account with its calendar on and its state:
  `work ✓`, `work ⟳`, `work ! needs login`, `work ! sync failed` or `work - no sync yet`.
- **Its keys:** `?` lists them, `:` opens the palette, `Ctrl-r` syncs now (or reconnects to the
  daemon) and `q` quits Rail. The hints, the clock and the time format follow the mail screen's.

The palette turns an account's calendar on or off:

- **Turn the calendar on for `<account>`** does what `rail calendar enable` does. A box says
  which account to sign in as and gives the sign-in address in case no browser opened; `c` copies
  the address and `Esc` cancels the sign-in. The box takes every other key. When the sign-in
  ends, the box closes and the key bar says how it went; the account's calendars appear after
  the next sync. Quitting Rail leaves the sign-in to finish or time out.
- **Turn the calendar off for `<account>`** asks first, then does what `rail calendar disable`
  does.

## Turning it off

```sh
rail calendar disable <account>
```

Turns the account's calendar off (removes `calendar` from its `[[accounts]]` table) and deletes
the calendars and events Rail stored for it. Running it again is harmless: a second run finishes
what an interrupted one left.

It keeps:

- the account's tokens and mail;
- the permission you granted. It lasts until you remove Rail in your Google or Microsoft account
  settings; the next `rail account login` asks for mail only.
