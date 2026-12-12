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
  - [Moving around](#moving-around)
  - [Day and Agenda](#day-and-agenda)
  - [The inspector](#the-inspector)
  - [Answering invitations](#answering-invitations)
- [Writing an event](#writing-an-event)
  - [Adding events](#adding-events)
  - [Changing and deleting events](#changing-and-deleting-events)
  - [What a change can do](#what-a-change-can-do)
  - [Meetings, time zones and notifications](#meetings-time-zones-and-notifications)
  - [Editing a failed change again](#editing-a-failed-change-again)
- [Changes waiting to be sent](#changes-waiting-to-be-sent)
- [Invitations in mail](#invitations-in-mail)
  - [Answering from the reader](#answering-from-the-reader)
  - [From the command line](#from-the-command-line)
- [Notes](#notes)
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
  number of calendars and events stored, the changes not sent yet (`2 queued`, `1 failed`; see
  [Changes waiting to be sent](#changes-waiting-to-be-sent)) and when they last synced. A login
  it needs, or an error that will not mend by itself, fails the check; any other error is a
  warning.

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
  `not synced yet`, and last its `#` number, which `rail calendar new --calendar` takes.
- **`agenda`:** `--days` days (7 unless given, at most 60) from `--from` (today unless given).
  Each day has a heading, `Mon 2026-11-30`, then its events:

  ```text
  Mon 2026-11-30
    note: Pack for the offsite. …
    all day      Offsite  note  #812
    09:00-09:30  Standup  accepted  note  #813
    23:00-Tue 01:00  Late call  organizer  #814
  ```

  - The answer is yours: `organizer`, `accepted`, `tentative`, `declined` or `needs reply`, or
    `cancelled` for a cancelled event. An event with nothing to answer shows none.
  - A change of yours not sent yet follows the answer: `accepted (queued)` for an answer, and on
    an event you organize `organizer (changes queued)` (`sending`, `not sent`) for a change and
    `organizer (deletion not sent)` for a deletion that failed. `show` also says
    `(deletion queued)` or `(deletion sending)` while a deletion waits. A new event has no number
    until a sync reads it back, so its line ends with `queued` instead.
  - An event that runs past midnight is listed under each day it touches; a time on another day
    carries that day's name.
  - Your note for the day (see [Notes](#notes)) follows the heading as `note:` and its first
    line, cut as `rail calendar notes` cuts it, and an event you have a note on says `note`
    before its number. Too many notes for one answer end the agenda with
    `(more notes than one answer holds; narrow --days)`.
  - `(not synced)` under a day means no calendar's last pass covered it: the day is outside the
    window Rail syncs (see [Syncing](#syncing)), or no pass has finished yet. Its events may be
    missing.
- **`show <id>`:** the event whose number `agenda` printed after `#`: its summary, then `When:`,
  `Where:`, `Organizer:`, `Your response:` and `Join:` (each only when the event has it), the
  attendees with their answers, and the description. When you have a note on the event,
  `Your note:` and the whole note follow. It ends with the `#` number. `Join:` is
  the meeting's `https://` link; a link of another kind, or one with a user name or password
  before the host (`https://meet.google.com@example.com/` opens `example.com`), is left out.

Times are in the system's time zone: `TZ`, or the system setting. `agenda` and `show` (and
`queue`, see [Changes waiting to be sent](#changes-waiting-to-be-sent), `rail calendar new` with
or without `--file`, `rail calendar edit`, `rail calendar delete` and `rail calendar notes`, see
[Notes](#notes)) need the zone's IANA name,
such as `America/Los_Angeles`. A zone given as a POSIX rule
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

What it shows:

- **The body:** `Loading…` until the daemon answers, then how to turn a calendar on while no
  account has it on, or `Waiting for the first calendar sync…` until a calendar that is on has
  synced once. From then on, a month, a week, a day or 30 days of the events Rail stored: see
  [Moving around](#moving-around) and [Day and Agenda](#day-and-agenda). On a wide terminal
  [the inspector](#the-inspector) sits beside it.
- **The header:** the daemon's state when it is not connected, else the account whose calendar is
  worst off (`work ! needs login`, `work ! sync failed`, `⟳ Syncing work`), else
  `● Synced 12:39`, the time of the oldest last sync.
- **The key bar:** `C mail`, the grid's keys once a calendar has synced (`Enter open`, `n new`,
  `a note`, `w week` or `m month`, `t today`, `g d go to`) and `? help`, then each account with its
  calendar on and its state: `work ✓`, `work ⟳`, `work ! needs login`, `work ! sync failed` or
  `work - no sync yet`, then, while its changes wait, ` sending…`, ` 2 queued` and ` 1 failed`
  (see [Changes waiting to be sent](#changes-waiting-to-be-sent)). While the inspector has focus
  its keys replace the grid's and `C mail`: `J/K event  a note  g j join  q back  ? help`.
- **Its keys:** `?` lists them, `:` opens the palette, `Ctrl-r` syncs now (or reconnects to the
  daemon) and `q` quits Rail; in the inspector `q` goes back to the grid or list instead. The
  hints, the clock and the time format follow the mail screen's.

The palette offers **Show recent errors** (`:errors`, see
[Changes waiting to be sent](#changes-waiting-to-be-sent)) and turns an account's calendar on or
off:

- **Turn the calendar on for `<account>`** does what `rail calendar enable` does. A box says
  which account to sign in as and gives the sign-in address in case no browser opened; `c` copies
  the address and `Esc` cancels the sign-in. The box takes every other key. When the sign-in
  ends, the box closes and the key bar says how it went; the account's calendars appear after
  the next sync. Quitting Rail leaves the sign-in to finish or time out.
- **Turn the calendar off for `<account>`** asks first, counting the account's changes not sent
  yet (`1 change not sent yet is dropped.`), then does what `rail calendar disable` does
  (`Calendar off for work; 1 change not sent yet was dropped.`).

### Moving around

The screen shows a month, or with `w` a week; weeks run Monday to Sunday, and `m` goes back to
the month. `d` and `A` show the cursor's day and the agenda as lists instead (see
[Day and Agenda](#day-and-agenda)). A cursor (`▸`) sits on one day, today at first, and the grid
always shows the month or week that holds it: step past the last day and the next month or week
appears. `m`, `w`, `d` and `A` keep the cursor's day, and so does going to mail and back.

In the month and the week:

| Keys | The cursor goes to |
|---|---|
| `h` / `l`, `←` / `→` | The previous / next day. |
| `k` / `j`, `↑` / `↓` | The same day last / next week. |
| `PageUp` / `PageDown`, `Ctrl-u` / `Ctrl-d` | The same day in the previous / next month or week. A month keeps the day inside it: back from 31 March is 28 February. |
| `Home` / `End`, `g g` / `G` | The first / last day of the month or week. |
| `t` | Today. |
| `g d` | The day you type. |

The `vim` and `emacs` presets add keys (see [Keys](keys.md#the-vim-preset)), and `[keys]` can move
any of them: they are the `calendar.*` actions.

`g d` asks for a day in snooze's words: `2026-03-08`, `mar 8`, `8 march 2027`, `fri`, `next fri`,
`tomorrow` or `next week` (its Monday). A day given without its year is the next one from today,
so `mar 8` in December is next March's; a weekday is today on that weekday. A day given with its
year is that day, even a past one. `Enter` goes there in the view shown. Text Rail cannot read
stays in the box with examples, and `Esc` closes it. While the box is open every key is text, so
`q` does not quit and `C` does not switch.

What a day shows:

- **Its number**, with the month's name on the 1st and on the grid's first day. Today's is bold,
  with `today` after it where that fits beside the mark.
- **`✎`** at the end of the line (`=` with `icons = "ascii"`) when the day has a note, a note kept
  from one of its events, or an event shown with a note (see [Notes](#notes)); an event over
  several days marks each of them. A day without a note may use the mark's two columns, so a
  note never moves text that fits beside the mark, as all of it does in a 90×24 or 150×40
  terminal; in a narrower cell a note cuts a longer line, such as a week's title or `1 Oct`, to
  make room. A cell narrower than 5 columns shows no mark.
- **Its events**, all-day ones first, then by start, each after a mark that gives your answer:
  `●` accepted, yours, or nothing to answer; `?` not answered; `◐` tentative; `✗` declined or
  cancelled. With `icons = "ascii"` they are `*`, `?`, `/` and `x`, and the cursor is `>`. The
  mark takes the calendar's colour in a terminal with 24-bit colour, and the account's otherwise.
  A timed event shows its start time on its first day only: in the week always, with the
  summary on the next line when the column is narrow, and in the month where the cell is wide
  enough. When the events do not fit, the last line says `+N more`.
- **`not synced`** under the number, when no calendar's last pass covered the day: its events may
  be missing (see [Syncing](#syncing)).

The header names the month (`Calendar · October 2025`) or the week
(`Calendar · 6 Oct to 12 Oct 2025`), and adds ` · reading…` while Rail reads the days shown,
` · no events` when they hold none, and ` · not read` when the read failed; the key bar then says
why. With more events than one answer carries (see [What Rail cuts](#what-rail-cuts)), the key
bar says `Showing the first N events`.

Rail reads your notes for the days shown each time it reads their events. When that read fails,
the key bar says `Could not read your notes: …`, the header adds ` · notes not read` unless it
says ` · not read` already, and the lists say `Notes not read.` over their rows. A failed read of
the days already shown keeps the notes Rail last read for them. Showing other days drops those
notes, the header's words and `Notes not read.`: another month or week, another view over other
days (the week after the month), another 30 days in Agenda, or in Day a day of another week (Day
reads its whole Monday-to-Sunday week). A failed read of the new days brings the two back, with
no notes. A read that works takes away all three. With more notes than one answer carries, the
key bar says `Showing some of your notes: more than one answer holds.`

Days are in the system's time zone, and like `agenda` the grid needs its IANA name: without one,
the screen says to start Rail with `TZ` set.

### Day and Agenda

`d` lists the cursor's day in the grid's place, and `A` the agenda: the events of 30 days,
starting on the cursor's day. `m` and `w` go back to the grid on the cursor's day. The list
scrolls to keep the chosen event in view. The inspector, beside the list or opened over it, shows
only the details: the chosen event's, or with nothing chosen the cursor's day's notes and, when
there is an event to choose, how to choose. It works as [the inspector](#the-inspector) says,
with the list in the grid's place.

The header names the day (`Calendar · Friday 10 October 2025`, or
`Calendar · Today, Friday 10 October 2025` on today) or the agenda's first and last days
(`Calendar · 8 Oct to 6 Nov 2025`, or `20 Dec 2025 to 18 Jan 2026` across a year), then the
notes the grid's header adds.

| Keys | In Day | In Agenda |
|---|---|---|
| `j` / `k`, `↓` / `↑` | Choose the next / previous event, as `J` / `K` do. | Choose the next / previous event, on into the next or previous day; `J` / `K` do the same. |
| `h` / `l`, `←` / `→` | The previous / next day. | The previous / next day listed: choose its first event, or nothing on a day with only notes. |
| `PageUp` / `PageDown`, `Ctrl-u` / `Ctrl-d` | The previous / next day. | The 30 days before / after. |
| `Home` / `End`, `g g` / `G` | Choose the day's first / last event. | Choose the first / last event of the 30 days. |
| `t` | Today. | The 30 days from today. |
| `g d` | The day you type. | The 30 days from the day you type. |
| `Enter` | As over the grid. | With nothing chosen, choose the event `j` would, then focus the inspector. |

In Agenda the cursor's day follows the chosen event, so `m`, `w` or `d` then shows that event's
day. `h` and `l` go from the cursor's day to the day listed before or after it and take the
cursor there, even when they choose nothing, so `h` on the first of the 30 days does nothing.
With nothing chosen, `j` and `J` take the first event on or after the cursor's day, and `k` and
`K` the last one before it, or the nearest the other way when there is none. The choice stops at
the first and last events of the 30 days, and `h` and `l` at the first and last days listed: only
the page keys, `t` and `g d` change the days shown, and they clear the choice as moving to
another day does.

What Day lists:

- **Your note for the day** first, when it has one: `✎`, `note` where a row's time goes, then
  the note's first line that is not blank, with ` …` after it when Rail cut that line short or
  more lines follow it. The row cuts it again to fit.
- **The all-day events,** then the timed ones by start, in rows like the inspector's: `✎` after
  the mark says the event has a note. A note kept from an event Rail no longer has sits among
  them, muted, with `✎` and its time: `11:00 Vendor sync (not in Rail now)`. An all-day one
  comes after the all-day events, and a timed one by its start, after an event that starts with
  it.
- **`free` rows** in the gaps between the times you are busy: `07:00-09:30 free`, muted. They run
  from 07:00, or the first busy time if it is earlier, to 18:00, or the last busy time if it is
  later. Busy means a timed event that is neither declined nor cancelled; one that began
  yesterday is busy until it ends, and all-day events are not busy. Rail does not keep whether
  the provider shows an event as busy or free, so a `free` row says only that no such event is
  there. A declined event in free time comes after the `free` row that holds it, its `✗` saying
  why the time is free, and so does a kept note.
- **No `free` rows** on a day with no busy time, nor when Rail cannot know the time is free: on a
  day no calendar's last pass covered, while the day is read, when the read failed and the list
  shows the events Rail read before, or when the events were cut (`Showing the first N events`).
- **`Notes not read.`** first, when the read of your notes failed, then
  `Rail has not synced this day.` when no calendar's last pass covered the day.
- **`No events. n adds one.`**, `Reading…` or `Not read.` when the day has no events, under its
  note rows if it has any. The key named is the first one `calendar.new` has, so it follows
  `[keys]`, and with `calendar.new` unbound the line reads `No events.`

What Agenda lists:

- **`Notes not read.`** first, when the read of your notes failed.
- **A heading per day that has events or notes,** `WED 8 OCT`, with `, TODAY` on today, after a
  column for the cursor, then its note row, events and kept notes as Day lists them, with no
  `free` rows and no line for a day without events. An event over several days shows under each
  of them. Days with no events and no notes are left out, except
  the cursor's day while nothing is chosen: its heading holds `▸` (`>` with `icons = "ascii"`)
  and has the selection colour, and the list scrolls to keep it in view.
- **One line for a run of days** that no calendar's last pass covered and that are not listed:
  `Rail has not synced 20 Oct to 24 Oct 2025.`, or one date. Such a day that is listed keeps its
  heading, then `Rail has not synced this day.` and its rows.
- **`No events in these 30 days.`**, `Reading…` or `Not read.` last, when the 30 days have no
  events and no notes.

### The inspector

The inspector lists the cursor's day and, under a rule, shows the details of one event you
choose. When the terminal is at least [`split_threshold`](configuration.md#general) columns wide
(140 unless set) and the grid keeps 64 columns beside it, the inspector sits on the right, 44
columns wide. On a narrower terminal it stays hidden until `Enter` or `Tab` opens it over the
whole calendar, and `Tab`, `q` or `Esc` closes it. The list takes about two fifths of the
inspector's rows and the details the rest; with fewer than six rows inside the inspector, and in
[Day and Agenda](#day-and-agenda), only the details show.

| Keys | What they do |
|---|---|
| `J` / `K` | Choose the day's next / previous event. With nothing chosen, `J` takes the first and `K` the last. |
| `Enter` | Choose the day's first event if none is chosen, and put the focus in the inspector. |
| `Tab` | Move the focus between the grid and the inspector. |
| `Esc` | Over the grid: clear the choice. In the inspector: back to the grid. |
| `q` | In the inspector: back to the grid. Over the grid it still quits Rail. |
| `j` / `k`, `PageDown` / `PageUp`, `Home` / `End` | In the inspector: scroll the details by a line, a page or to either end. |
| `g j` | Join the chosen event's meeting. |
| `y` | Answer the chosen event (see [Answering invitations](#answering-invitations)). |
| `e` / `x` | Edit / delete the chosen event (see [Changing and deleting events](#changing-and-deleting-events)). |
| `a` | Write the note of what the details show: the chosen event's, or with nothing chosen the cursor's day's (see [Notes](#notes)). |

The focused pane has the focus colour on its border, and the grid's cursor stays drawn while the
inspector has focus. Moving to another day clears the choice, unless the key chooses an event
there, as Agenda's keys do; `m`, `w`, `d` and `A` keep it. The chosen
event's summary is bold in the accent colour in the cursor's day. The keys are the
`calendar.*` and `event.*` actions, and the presets add their own (see
[Keys](keys.md#every-action)).

What the list shows:

- **The heading:** the day, `WED 8 OCT`, with `, TODAY` on today, then `Notes not read.` when
  the read of your notes failed and `Rail has not synced this day.` when no calendar's last pass
  covered it.
- **Your note for the day** first, as Day shows it.
- **A row per event**, all-day ones first: the mark that gives your answer, `✎` when the event
  has a note, the time (`09:00-09:30`; `all day`; `from 22:00` on the first day of an event that
  runs past midnight and `to 01:00` on its last) and the summary with the location in
  parentheses. `▸` marks the chosen row. When a row is too narrow, the location is cut first,
  then the time is left out. The notes kept from events Rail no longer has sit among the rows as
  in Day.
- **No events:** `No events. n adds one.`, `Reading…` while Rail reads the days shown, or
  `Not read.` when the read failed, under the note rows if there are any. As in Day, the key
  follows `[keys]`, and the line reads `No events.` while `calendar.new` is unbound.

What the details show, each line only when the event has it:

- the summary, and `Cancelled.` for a cancelled event;
- when: `Wed 8 Oct 2025, 08:30 to 09:00`, or `Wed 8 Oct 2025, all day`, with `, repeats` for a
  repeating event;
- `Calendar:` with the account, `Where:`, `Organizer:` (`you` for your own event, followed by
  `(e edits, x deletes)` when Rail can change it, naming the keys in force) and
  `Your answer:`, with the state of an answer waiting to be sent (see
  [Answering invitations](#answering-invitations));
- the state of your own change waiting to be sent (see
  [Changing and deleting events](#changing-and-deleting-events)): `New event: queued`, then
  `New event: sending`, for an event you added; `Your changes: queued`, `sending` or
  `not sent, see :errors`; and `Deletion: not sent, see :errors`;
- `Join:` and the link, cut to one line;
- `Your note (a edits):` when the event has a note (see [Notes](#notes)), naming the first key
  `calendar.note` has (`Your note:` when it has none), then the note line by line and a blank
  line; `Reading your note…` stands for it while Rail reads it, and a note already shown stays
  while Rail reads it again; `Could not read your note.` shows when that read fails and none was
  read before. A failed read puts `Could not read your note: …` in the key bar. When Rail no
  longer has the event, or the note is gone, by the time Rail reads it, the details show no note.
  While the days shown change, the note waits for the new days' notes, as the marks and rows do;
- `Attendees: 3 (1 accepted, 1 declined, 1 needs reply)`, then each attendee with their answer,
  and `(optional)` or `(resource)` where it applies;
- a blank line, then the description.

The lines down to `Join:` come from what the grid already holds; the attendees and the
description follow once Rail has read the event, with `Reading the attendees and description…`
until then. When that read fails the details say
`Could not read the attendees and description.` and the key bar says why. Rail cuts the
attendees and the description as `show` does (see [What Rail cuts](#what-rail-cuts)). Text from
the provider is shown escaped, as `show` prints it, and so are your notes, each line of a note
on a line of its own.

With nothing chosen the details show the cursor's day's note under
`Your note for Wed 8 Oct (a edits):`, read as an event's is. A day with no note of its own says
`a writes a note for this day.` instead, once Rail holds the days' notes and their read did not
fail: on a day with no events, on a day with only kept notes, and when the events could not be
read (`Not read.`) too. With no key for `calendar.note`, neither the key nor that line shows.
Each note kept from that day's events Rail no longer has follows as
`Vendor sync, 11:00 (not in Rail now):` and its first line, with ` …` as in Day. Last,
when there is an event to choose (in Agenda, in any of its 30 days), the details say how to
choose.

`g j` asks `Open this link?` with the whole link, as a link in mail does, and `y` opens it in
the browser. Rail opens only `https://` join links: any other is refused with
`Rail does not open this link: …`. With nothing chosen the key bar says
`Choose an event first: J or K`, and for an event without a link `This event has no join link.`

### Answering invitations

`y` answers the chosen event, over the grid or in the inspector. It opens a box with the event's
summary, when it is, its calendar and your answer now, then the keys:

| Keys | What they do |
|---|---|
| `a` / `t` / `d` | Accept, answer tentative or decline. |
| `A` / `T` / `D` | The same, with a note to the organizer: a prompt asks for it, `Enter` sends and `Esc` cancels. |
| `s` | For a repeating event: switch between this occurrence and the whole series. |
| `Esc` / `q` | Close the box without answering. |

- **Notes:** one line of at most 500 characters. A blank note sends the answer without one; a
  longer one stays in the prompt with `A note is one line of at most 500 characters.` Pasted
  lines are joined with spaces.
- **The series:** the box starts at `this occurrence`, the event you chose, and `s` switches to
  `the whole series` and back. An answer for one occurrence that should have been for all is put
  right with one more `y`, while a series answer changes every occurrence. A series answer also
  changes the occurrence you answered from, but occurrences that were answered on their own before
  keep their answers: answer those one by one.
- **What it shows:** the key bar says `declined · z undoes` (with `for the series` and
  `with a note` when they apply), the key bar's account part counts the answer waiting
  (`work ✓ 1 queued`), and the inspector's line reads `Your answer: declined (queued)`, then
  `(sending)`, and nothing more once it is sent; when it failed, the answer the event had before
  is followed by `(not sent, see :errors)`, so an invitation not answered before reads
  `needs reply (not sent, see :errors)`. An event that needs a reply, with no answer waiting,
  reads `Your answer: needs reply (y answers)`, with the key you have bound; a cancelled one names
  no key.
- **Taking it back:** the answer waits 10 seconds before it is sent (see
  [Changes waiting to be sent](#changes-waiting-to-be-sent)). For 10 seconds after the answer is
  queued, `z` takes it back: `undoing…`, then `undone`, `too late to undo` when it was already on
  its way, or `undone in part: some were already sent` for a series answer one of whose changes
  had gone. After that `z` says `Too late to undo.` (`Nothing to undo.` once a `z` has been used),
  and `rail calendar undo` still takes it back until it is sent. `z` takes back only the newest
  of the calendar's writes named below, so a later change or note save takes the answer's place:
  pressed before the daemon has queued the answer, `z` waits for it, and takes nothing back when
  it was not queued or another answer followed. Mail's `z` takes back only mail's actions (an
  answer given from mail's reader is one, see
  [Answering from the reader](#answering-from-the-reader)), and the calendar's `z` only its
  answers, [new events](#adding-events),
  [changes and deletions](#changing-and-deleting-events) and [note saves](#notes).
- **Already given:** an answer the occurrence already has, without a note, sends nothing:
  `You already accepted.` (`answered tentative`, `declined`). A series answer is always queued.
- **Refused:** an event you organize says
  `You organize this event, so there is nothing to answer.`, one you are not a guest of
  `You are not a guest of this event, so there is nothing to answer.`, and a cancelled one
  `This event was cancelled.` An answer the daemon cannot take says `Could not answer: …` with the
  reason, and `:errors` lists it. With nothing chosen `y` says `Choose an event first: J or K`.
- **Shared calendars:** an event on a Google calendar someone else shared with you is refused with
  `Could not answer: This event is on a calendar shared with you, so Rail does not answer it for its owner.`
  Answering there would answer for the calendar's owner, not for you.

Who sees the answer depends on the provider:

- **Microsoft 365:** Rail asks Microsoft 365 to send your answer, and the note, to the organizer.
  When the organizer turned off "Request responses" for the event, the answer changes only your
  own copy of it and nothing is sent.
- **Google:** the answer changes your copy of the event, the note becoming your comment on it, and
  Google carries an attendee's answer over to the organizer's copy. Whether Google also emails an
  organizer whose calendar is not on Google is not confirmed.

`rail calendar rsvp` answers from the command line, by the `#` number `agenda` prints, or an
invitation in mail by its `m` id (see [From the command line](#from-the-command-line)). Its answer
has no grace: it is sent at once, and `rail calendar undo` takes it back only while it still waits.
`--series` answers the whole series, as `s` does.

```sh
rail calendar rsvp 812 decline --note "Running late, start without me"
```

```text
Declined "Budget sync" (#812). Queued as r14: rail calendar queue shows it, rail calendar undo r14 takes it back while it waits.
```

See [Commands](commands.md#calendar) for its other answers.

## Writing an event

Rail writes an event as a short file under mail's rules (see [The file](writing.md#the-file)):
one header per line, a blank line, then the description. A line that starts with a space
continues the one before, CRLF line ends are read too, and a header Rail does not know, or a line
that is not `Name: value`, is refused with its line number. A new event's file:

```text
Title: Budget sync
Start: 2025-10-08 08:30
End: 2025-10-08 09:00
Where: Room 4
Guests: sam@example.com, Dana Reyes <dana@example.com>
Optional:
Meeting: no
Repeat: no

Agenda in the doc.
```

Which headers a file has depends on what it is for:

| Header | A new event | One event | Every occurrence of a series |
|---|---|---|---|
| `Title`, `Where`, `Guests`, `Optional` | yes | yes | yes |
| `Start`, `End` | yes | yes | no |
| `Meeting` | yes | only while the event has no meeting link | the same |
| `Repeat` | yes | no | no |

A header outside its column is refused with its line number and the reason, and so is a header
given twice, on its second line.

- **Left out or empty:** a header left out of a change keeps the event's value, and an empty one
  clears it, except `Start` and `End`, which cannot be empty. A new event needs `Title`, `Start`
  and `End`; without the others it has no place, no guests, no meeting and no repeat.
- **Times:** `YYYY-MM-DD HH:MM`, or `YYYY-MM-DD` for a whole day, in the system's time zone, as
  the grid shows them (see [Reading your calendar](#reading-your-calendar)). A whole day's `End`
  is its last day. `Start` and `End` both have a time, or are both dates. A time the clocks skip
  is refused; one that happens twice, when the clocks go back, is the earlier, though a new
  repeating Microsoft 365 event refuses it (see
  [Meetings, time zones and notifications](#meetings-time-zones-and-notifications)). A time left
  as Rail wrote it keeps its seconds. One event may switch between a time and whole days; one occurrence
  of a series may not.
- **Guests and Optional:** addresses separated by commas, each `address` or `Name <address>`, a
  name in double quotes when it holds a comma. Rail leaves out rooms and your own address, and a
  room on the event stays on it. A guest whose address cannot be written as one entry of the
  file, or reads the same as another guest's, stays on the event and is left out of the file, as
  rooms are. A guest is matched by address, so a new name changes nothing;
  moving an address to the other list changes only its role, and an address in both is refused.
  Adding guests is refused when the two lists together would pass 200.
- **Meeting:** `meet` or `teams` asks for a meeting link, and `no` for none. An event that has a
  link keeps it. [Meetings, time zones and notifications](#meetings-time-zones-and-notifications)
  says which calendars make which.
- **Repeat**, for a new event: `no`, `daily`, `weekdays`, `weekly`, `every 2 weeks`, `monthly`
  or `yearly`, then optionally `until YYYY-MM-DD` (its last day) or `N times` (1 to 999). Weekly
  repeats fall on the start's weekday and monthly ones on its day of the month. A weekdays repeat
  starts on a weekday; a monthly one starts on the 28th or earlier, and a yearly one not on 29
  February, because Google and Microsoft 365 handle the missing days differently.
- **The description** is everything after the blank line, without the blank lines and spaces
  that end it. A changed description is saved as plain text, so links and formatting made
  elsewhere are lost. One you did not change is never sent.
- **Limits:** a title, which cannot be empty, and a place hold at most 1,024 characters each, and a
  description 64 KiB.

### Adding events

`n` (`calendar.new`) on the Calendar screen adds an event on the cursor's day. It offers the
calendars you can write to, in the order `rail calendar list` prints them:

- **One:** Rail uses it.
- **Several:** a box titled `Add to` lists them as `<calendar> · <account>`. `Enter` adds to the
  highlighted one, typing narrows the list, and `Esc` cancels.
- **None:** the key bar says
  `No calendar here takes new events: turn the calendar on for an account with a calendar you can write to.`
- **Not read yet:** until Rail has read your calendars the key bar says
  `Rail is still reading your calendars; try again in a moment.`, and `n` reads them again if the
  last read failed.

Rail then opens mail's editor (see [The editor](writing.md#the-editor)) on a new event's file in
its cache folder (`events/<name>.txt`, mode 0600):

```text
Title:
Start: 2025-10-10 15:00
End: 2025-10-10 15:30
Where:
Guests:
Optional:
Meeting: no
Repeat: no
```

- **The times:** on today, `Start` is the next whole hour, until 23:00; from then on, and on any
  other day, it is 09:00. `End` is 30 minutes later.
- **`Meeting: no`** is there only when the calendar can make a meeting (see
  [Meetings, time zones and notifications](#meetings-time-zones-and-notifications)). A `Meeting:`
  typed for a calendar that cannot make one is refused in the review box.
- **When the editor exits:** with status 0, the review box opens, unless the file is as Rail wrote
  it: then the key bar says `Nothing written, so no event was added.` With any other status, Rail
  asks `Keep what you wrote?`: yes reviews the text, no discards it. An editor that cannot start
  (`cannot run …`) adds nothing, and the key bar and `:errors` say why.

The review box, `New event`, shows the calendar and each header you filled in, with the
description as a count of its lines, then `Saving emails an invitation to 2 guests.` when the
event has guests (your own address is not counted).

| Keys | What they do |
|---|---|
| `y` | Save the event. |
| `e` | Open the editor again on the same text. |
| `Esc` / `q` | Ask `Discard this new event? y discards, n keeps`. |
| `j` / `k` | Scroll the box. |

- **A mistake:** the box shows only the first. A mistake in the file's form shows its line
  (`Line 3: unknown header "Zone"`); a value Rail refuses shows the reason alone
  (`An event needs a Start and an End.`). `y` does nothing until `e` fixes it. A save the daemon
  refuses stays in the box as `Could not save: …`, so `e` still has your text.
- **Saved:** while the daemon queues the event the box says `Saving…` and keys wait. Then the box
  closes, the key bar says `added "Lunch" · z undoes`, and the event shows on the grid, in the lists
  and in the inspector, whose details read `New event: queued`, then `New event: sending`, and
  nothing more once it is sent.
- **Taking it back:** the event waits 10 seconds before it is sent (see
  [Changes waiting to be sent](#changes-waiting-to-be-sent)). For those 10 seconds `z` takes it
  back, with the words an answer gets (see [Answering invitations](#answering-invitations)), and
  `rail calendar undo` still takes it back until it is sent.
- **The file** is deleted when the event is saved or discarded, when nothing was written, when the
  editor cannot run, or when Rail quits. A file left behind, by a crash say, is deleted by the next
  `n`, `e`, `:errors` `e`, `rail calendar new` without `--file` or `rail calendar edit` once it is
  a day old; Rail does not recover it.

`rail calendar new` adds an event from the command line. It has no grace: the event is sent at
once, and `rail calendar undo` takes it back only while it still waits.

```sh
rail calendar new [--calendar <id>] [--file <path>|-]
```

- **The calendar:** `--calendar` takes the `#` number `rail calendar list` prints (`3` or `#3`).
  Without it Rail uses the one calendar you can write to; with several it asks for `--calendar`.
- **In the editor:** without `--file`, Rail opens your editor on the file above, so it needs a
  terminal. When the editor exits, Rail prints the review's rows and asks `Save? [y/N]`. A
  mistake, or a save the daemon refuses, is printed and the question becomes `Edit again? [y/N]`,
  where yes opens the same file again. A file saved longer than 1024 KiB is such a mistake
  (`the event file is longer than 1024 KiB`). An editor that exits with an error first asks
  `Keep what you wrote? [y/N]`. A file left as Rail wrote it says
  `Nothing written, so no event was added.` on stderr and exits 0, and a no to any of the
  questions says `nothing was saved` and exits 1. The file is deleted at every end, Ctrl-C, a
  hangup or a kill signal included: Rail then says `nothing was saved` and exits 130, or, once a
  yes to `Save? [y/N]` has sent the save, says
  ``the change may already be queued; `rail calendar queue` shows it``, since the daemon may have
  queued it. While the editor runs, Ctrl-C and Ctrl-\ are the editor's. A crash or `kill -9`
  leaves the file, which the next sweep deletes once it is a day old.
- **From a file:** `--file <path>` reads the event's file, and `--file -` reads it from standard
  input, so a script can add events. Nothing is asked: a file Rail refuses exits 1 with its line
  (`line 3: unknown header "Zone"`) or the reason, and one it takes is saved. Rail reads no more
  than 1024 KiB, as no request could carry more, and refuses a longer file
  (`the event file is longer than 1024 KiB; nothing was saved`).

```sh
printf 'Title: Lunch\nStart: 2025-10-10 12:00\nEnd: 2025-10-10 12:30\n' | rail calendar new --file -
```

```text
Added "Lunch" to Team (work). Queued as r15: rail calendar queue shows it, rail calendar undo r15 takes it back while it waits.
```

### Changing and deleting events

`e` (`calendar.edit`) edits the chosen event and `x` (`calendar.delete`) deletes it. Both work
only on events you organize, on calendars you can write to (see
[What a change can do](#what-a-change-can-do)); otherwise the key bar says why, as in
`You did not organize this event, so Rail cannot change or delete it; answer it instead.` With
nothing chosen it says `Choose an event first: J or K`. Each reads the event again first, with
`Reading the event…` in the key bar, and checks again on what it reads. A new event not sent yet
is not in the calendar to read: `x` asks at once, and `e` reads the file you saved. An event whose
calendar or account Rail does not have says
`Rail does not have this event's calendar or account, so it cannot change it.` A read, an opening
of a change, a deletion or a removal of a new event that fails says why in the key bar:
`Could not read the event: <reason>` (`Could not open the change`, `Could not delete the event`,
`Could not remove the new event`).

- **The scope box:** `e` on a repeating event first asks `Edit a repeating event`, with the
  event's summary and when. `s` switches between `this occurrence` and `the whole series`,
  `Enter` or `e` edits, and `Esc` or `q` cancels.
- **The editor** opens on the event's file, with the headers its column of the table above gives,
  under the rules for a new event: an unchanged file says `No changes, so nothing was saved.`,
  and any other exit status asks `Keep what you wrote?`.
- **The review box,** `Save changes`, shows the event's summary and when, then
  `For: the whole series` for a whole series, then one row per change
  (`Where: Room 5 (was Room 4)`, `Adds: kim@example.com`, `Description: changed, 4 lines`), then
  what saving does: `Saving sends the change to 4 guests.`, and, for a changed description, that
  it is saved as plain text. `y` saves, `e` edits the text again, and `Esc` asks
  `Discard these changes? y discards, n keeps`. Saved, the key bar says
  `saved your changes to "Budget sync" · z undoes` (`for the series` for a whole series). A failed
  change saved again says `saved your changes to "Budget sync" again · z drops them`: the failed
  change went when you saved, so `z` leaves the event as the calendar has it.
- **The delete box,** `Delete event`, shows the event's summary, when and calendar, and how many
  guests are told it is cancelled. On a repeating event `s` switches between deleting
  `this occurrence` and `the whole series`. `y`, `Y` or `Enter` deletes it, and `n`, `N`, `q` or
  `Esc` keeps it. Deleted, the key bar says `deleted "Budget sync" · z undoes`.
- **A deletion on its way:** while a deletion waits to be sent, the event can be neither edited
  nor deleted again (`This event is waiting to be deleted; undo the delete first.`); `z`, or
  `rail calendar undo`, takes the deletion back.
- **A new event not sent yet:** `e` opens its file again as you saved it, and saving it takes the
  queued one's place (`saved the new event "Lunch" again · z removes it`). `x` asks
  `Remove the new event`, saying Rail has not confirmed it with the calendar yet, and `y` takes it
  back: `removed the new event "Lunch"`. Once it is being sent it is too late: `e` says
  `Rail has sent that change, or is sending it now; edit the event again once the next sync shows it.`
  and `x` says `Too late: Rail is adding this event now. Delete it once the next sync shows it.`
- **The file** of an edit is deleted as a new event's is.

`Delete` is free on the Calendar screen; `"calendar.delete" = "delete"` under `[keys]` puts
`calendar.delete` there (see [Keys](keys.md#every-action)).

From the command line, `rail calendar edit` and `rail calendar delete` take the `#` number
`agenda` prints. They refuse the events `e` and `x` refuse, in the same words, before any file or
question, and send at once, with no grace.

```sh
rail calendar edit <id> [--series]
rail calendar delete <id> [--series]
```

- **`edit`** opens your editor on the event's file, for every occurrence with `--series`, which
  an event that does not repeat refuses (`This event does not repeat, so it has no series.`). It
  then prints the review's rows and asks `Save? [y/N]`, as `rail calendar new` does (see
  [Adding events](#adding-events)); an unchanged file says `No changes, so nothing was saved.` on
  stderr and exits 0. Saved, it prints `Saved your changes to "Budget sync" (#812).`
  (`(#812) for the series.`) and the queue line. On an event with a change of yours still
  waiting, it queues a further change.
- **No `--file` for edits:** Rail compares the saved file with the event as it wrote it, so only
  the fields you changed are sent. A file written from an earlier copy of the event would
  quietly put back the old values of fields someone else changed since.
- **`delete`** prints the delete box's rows (the summary, when, the calendar, and how many guests
  are told it is cancelled), then asks `Delete? [y/N]`, `Delete this occurrence? [y/N]` for a
  repeating event, or `Delete the whole series? [y/N]` with `--series`. Yes prints
  `Deleting "Budget sync" (#812).` and the queue line; anything else says `nothing was deleted`
  and exits 1.
- **Why `delete` always asks:** a deletion is the one change no other command puts right. Making
  the event again loses the guests' answers and its meeting link, and the command line sends at
  once. So `delete` has no form that skips the question, and it needs a terminal.

What the inspector's marks mean (see [The inspector](#the-inspector)):

- `New event: queued`: waiting to be sent, `z` and `rail calendar undo` still take it back. `e`
  opens its file again, and saving takes its place.
- `Your changes: queued` / `sending`: while it is queued, `rail calendar undo` takes it back, and
  `z` takes back the newest write for 10 seconds. `e` edits the event as it now shows, your waiting
  change included. Saving queues a further change after it, and guests are told of each.
- `New event: sending`: the daemon is sending it now; it can no longer be taken back or opened
  again.
- `Your changes: not sent, see :errors` and `Deletion: not sent, see :errors`: it failed; `:errors`
  lists it with its reason.

Only a failed change, or a new event still waiting, opens again with its saved text, with `e` on
its event or on its entry in `:errors`, and only those saves take the old one's place. `:errors`
offers `e` only for a change the daemon can open again. Before the calendars are read, that `e`
says `Rail is still reading your calendars; try again in a moment.` as `e` does, and without the
time zone's name it says `Rail can't tell your time zone's name.` A new event Rail could not confirm (a try ended without an
answer; see [Editing a failed change again](#editing-a-failed-change-again)) reads
`Rail could not tell whether Google Calendar added it.` and offers only `Enter`, which looks for
the event first and sends it again only if the calendar does not have it. One an earlier try
added, deleted or moved in the calendar since, offers `Enter` to check again. Such an event is
taken back with `x` while it waits to be sent again, and `:errors` then lists the warning
`An earlier try may have added this event; if it shows after the next sync, delete it there.`
Once it has failed, `rail calendar undo r<id>` takes it back (the `r<id>` that
`rail calendar queue` lists).

### What a change can do

- **Only your events:** Rail changes only events you organize, on calendars you can write to. An
  invitation you received is answered instead (see [Answering invitations](#answering-invitations)).
- **Every occurrence:** a change to every occurrence of a series can change its title, place,
  guests, meeting and description, but not its times or how it repeats.
- **Changes made elsewhere:** before it sends a change to one event, Rail reads the event again.
  When a field you changed was also changed in the calendar after you opened the file, the change
  fails and names the fields, so you can edit it again. A change to every occurrence is not
  checked: a change made elsewhere between opening its file and sending it is not detected. A
  change the calendar already shows in full, as when it is sent again after an update that
  landed, is not sent a second time, so guests are not told twice; for every occurrence, a
  meeting asked for counts as shown when the event has one.
- **What Rail does not show:** a description longer than Rail shows (see
  [What Rail cuts](#what-rail-cuts)) cannot be changed in Rail; change it in Google Calendar or
  Outlook. Guests Rail does not show stay on the event, because a change adds, removes and moves
  only the guests you edit.

### Meetings, time zones and notifications

- **Meetings:** `meet` is for Google calendars and `teams` for Microsoft 365; asking for the other
  is refused, naming the calendar. Some calendars cannot make a meeting, and Rail refuses one
  there. Until the first sync after an upgrade, Rail has not read which calendars can, and says
  so; try again after that sync. A Meet link asked for arrives with a later sync, and until then
  the inspector shows none.
- **Teams descriptions:** Microsoft 365 keeps a Teams meeting's join details in the event's
  description, so Rail refuses to change the description of a Microsoft 365 event that has a
  meeting link. Its other fields can still be changed.
- **Links in descriptions:** a Google Calendar description written elsewhere with links shows
  `[n]` markers in Rail's file. Saving a changed description writes those markers back as text,
  and the links' addresses are lost.
- **Microsoft 365 time zones:** a timed event that does not repeat is sent in UTC: Outlook may
  show UTC as its zone, and its times are right everywhere. A timed change to an event, or to one
  occurrence of a series, is sent in UTC the same way. All-day and repeating events need the
  time zone's Microsoft 365 name, which Rail takes from a table made from Unicode CLDR (Unicode
  License V3) and the tz database. A zone missing from that table is refused for new all-day and
  repeating events, and for a change that gives an event whole-day dates, a switch to whole days
  included. A new repeating event that starts or ends at a time that happens twice, when the
  clocks go back, is refused too, because Microsoft 365 does not say which of the two it would
  use.
- **Notifications:** guests hear about every change. Rail asks Google Calendar to notify them,
  and Microsoft 365 always does. A change that adds a Teams meeting and edits the description may
  send two update mails.

### Editing a failed change again

A failed change to an event can always be edited again. Its file shows the event as Rail last
read it, with your changes written over it, so a field someone changed since keeps their value
unless you changed it too. A sync reads the event again: after a conflict, the field changed
elsewhere shows once the next sync has read it.

A failed new event can be edited again when the calendar answered its every try, for instance by
refusing it. When a try ended without an answer (a timeout, a dropped connection, a busy server, a
restart while it was sending, or no connection at all, such as a save made offline), the event may
already exist. Rail says it could not tell whether the calendar added it, and the change can only
be retried or taken back. A retry first looks for the event, and sends it again only when it is
not found. Taking back such a change cannot remove an event an earlier try added; delete it in
the calendar if it shows after the next sync.

A Microsoft 365 new event in that state is never sent again on its own: Rail looks for it after a
pause, and when it does not find it the change fails and waits for a retry. Two Microsoft 365
limits remain:

- On Microsoft 365, if Rail's search misses the earlier event and the resend arrives after
  Microsoft has stopped recognising the earlier try, a second event can be made.
- Deleting the event in Outlook while Rail still lists the change as not sent, then retrying it,
  can make it again.

`rail calendar edit --change <row>` opens a failed change, or a new event still waiting, again
from the command line, by the `r<id>` `rail calendar queue` prints, and saving takes its place:
`Saved the new event "Lunch" again (replaces r12).` or
`Saved your changes to "Budget sync" again (replaces r12).` A new event Rail could not confirm is
refused with the reason; `rail calendar retry` looks for it before sending it again, and
`rail calendar undo` takes it back with a warning (see
[Changes waiting to be sent](#changes-waiting-to-be-sent)).

## Changes waiting to be sent

A change to your calendar is not sent the moment you make it. It waits in a queue in Rail's store,
and the daemon sends each account's changes one at a time, oldest first. From the moment you make
a change until a sync reads it back, the grid, the lists and the inspector show it as made; for one
that failed they show the event as Google or Microsoft has it.

- **The grace:** a change made on the Calendar screen waits 10 seconds before it is sent. Until it
  is sent, `rail calendar undo` takes it back, and so does `z` for the first 10 seconds.
- **Offline:** a change Google or Microsoft cannot take right away is tried again after 1, then 5,
  then 15 minutes, then every 15 minutes, and fails after 20 attempts. While the account needs a
  login its changes wait, and they are sent after `rail calendar enable`. While the daemon is
  stopped they wait too, and are sent once it runs again. A Microsoft 365 new event after a try
  without an answer, or one being sent when the daemon stopped, is not sent again on its own: once
  Rail can look and does not find it, it fails and waits for a retry.
- **The 7 days:** a change still not sent 7 days after you made it fails. An answer, a change to
  an event or a deletion that Rail never tried fails with `Not sent within 7 days, so Rail did not
  send it late. Retry to send it now.` One it had already tried (set aside while the account
  needed a login, or being sent when the daemon stopped) fails with `Tried but not confirmed
  within 7 days, so Rail did not try again. The earlier try may have reached the calendar. Retry
  to check and send it.` A new event gets the second words only when a try went unanswered or it
  was being sent when the daemon stopped; one whose every try was answered (set aside for a
  login, say) gets the first. A retry gives either one 7 more days.

When a change fails, the Calendar screen's key bar says so
(`Not sent: your answer to "Budget sync". Google Calendar refused the request (HTTP 403)`), the
account's part of the key bar counts it (`work ✓ 1 failed`), and `:errors` (the palette's
**Show recent errors**) lists it, where `Enter` sends it again. The header does not change. A
change that failed while the screen was closed, or while Rail was not running, is listed when the
screen reaches the daemon.

- **The words:** `Not sent:`, then `your answer to`, `the new event`, `your changes to` or
  `the deletion of`, the event's summary in quotes (`(no title)` for none), and the error. In
  `:errors` the entry starts with its time and ends with `(Enter retries)`:
  `09:41  Not sent: your answer to "Budget sync". Google Calendar refused the request (HTTP 403) (Enter retries)`.
  It ends with `(Enter retries, e edits)` for a change Rail can open again, and
  `(Enter checks and sends again)` for a new event Rail could not confirm, whose line adds
  `Rail could not tell whether Google Calendar added it.` (`Microsoft 365` on a Microsoft 365
  account). One an earlier try added that was deleted or moved since keeps its own line and ends
  with `(Enter checks again)`.
- **`Enter`** on it says `sending again`, `That change is no longer waiting for a retry.` when it
  no longer is, or `Could not retry: …` with the reason. For a new event Rail could not confirm it
  says `looking for it, then sending again`, and `checking again` for one deleted or moved since.
  A change sent again and failing again is listed again.
- **`e`** on an entry that offers it opens the change again (see
  [Changing and deleting events](#changing-and-deleting-events)).
- **A queue it cannot read** says `Could not read the calendar's waiting changes: …`, and the
  screen asks again on the next sync status.
- **Its own list:** the Calendar screen's `:errors` is not mail's. It also holds the screen's other
  errors (a read, a sign-in, an answer or a join that failed, a lost daemon), and mail's `:errors`
  lists no calendar change.

A failed change stays in the queue through later syncs until:

- a retry sends it: `Enter` in `:errors`, or `rail calendar retry r<id>`;
- a save from `e`, on its event or in `:errors`, or from `rail calendar edit --change r<id>`,
  takes its place;
- or `rail calendar undo r<id>` takes it back.

Rail keeps up to 200 failed changes per account, and drops the oldest past that.

```sh
rail calendar queue [--account <account>]
rail calendar undo <row>...
rail calendar retry <row>
```

- **`queue`:** one line per change, oldest first: its row, the account, what it is, the event's
  summary and start, and its state.

  ```text
  r12  work  answer: accepted  Budget sync  Wed 2025-10-08 08:30  queued, sends 09:41
  r13  home  changes (series)  Retro  Thu 2025-10-09 10:00  failed: Microsoft 365 no longer has this event
  ```

  - What it is: `answer: accepted` (`tentative`, `declined`), `new event`, `changes` or
    `deletion`, with `(series)` for a change to every occurrence.
  - The state: `queued, sends 09:41` before its time, `queued, waiting since 09:41` once it is due
    but not yet sent (while offline, for example), `sending`, `sent` until the next sync or two
    read the event back, or `failed:` and the error. A time on another day carries the day.
  - A failed new event Rail could not confirm adds
    `Rail could not tell whether Google Calendar added it.` to its error (`Microsoft 365` on a
    Microsoft 365 account), when `config.toml` names its account; one an earlier try added that
    was deleted or moved since keeps its own words.
  - Times are in the system's time zone, and like `agenda`, `queue` needs its IANA name (see
    [Reading your calendar](#reading-your-calendar)).
  - With nothing waiting it says `No calendar changes are waiting.` on stderr.
- **`undo`:** takes back each change given, up to 64, that is waiting or failed: `Took back r12.`
  One being sent, or already sent, is too late:
  `Too late to take back r12; it is being sent or was sent.` A new event an earlier try may have
  added is followed by
  `An earlier try may have added this event; if it shows after the next sync, delete it there.`:
  taking back the change cannot remove the event that try made.
- **`retry`:** sends a failed change again, now: `Sending r12 again.`, or
  `r12 is not waiting for a retry.` when it is not failed. A new event Rail could not confirm
  says `Looking for r12 first; Rail sends it again if Google Calendar does not have it.`
  (`Microsoft 365` on a Microsoft 365 account) when `config.toml` names its account, and
  `Sending r12 again.` when it does not; one an earlier try added that was deleted or moved since
  says `Checking r12 again.` either way.

A row is written `r12`, as `queue` prints it, or `12`. `undo` and `retry` read the queue first,
so a row it does not hold (`no queued change r99`) stops them before anything is sent.

One answer from the daemon carries at most 1 MiB, as for reads (see
[What Rail cuts](#what-rail-cuts)). When very many changes wait, the Calendar screen lists only
the failures among the oldest, and `queue` ends with
`More changes are waiting; use --account to see one account's.`: `--account` shows one account's.
`undo` and `retry` read the queue without `--account`, so they reach only the rows that listing
holds: while it is cut short, a newer row answers `no queued change r<id>` until older changes
are sent or taken back.
Summaries and errors are printed escaped; a summary is cut to 120 characters and an error to 200,
each ending in `…`.

## Invitations in mail

When Rail fetches a message's body, it recognises a meeting invitation or cancellation in it: in
Gmail by the calendar part the message carries, in Microsoft 365 by how Microsoft 365 marks the
message. It keeps what the invitation says: the meeting, when it is, who organizes it, and whether
it was sent to the account's own address. Rail answers invitations only in accounts whose calendar
is on (see [Turning it on](#turning-it-on)).

An answer to an invitation in mail waits in the queue like any other change (see
[Changes waiting to be sent](#changes-waiting-to-be-sent)). Rail chooses how to send it only when
it sends it, because the meeting may have reached the calendar in the meantime.

- **Google:** Rail looks for the meeting in the account's primary Google calendar.
  - When the meeting is there, Rail answers it there, as `y` does on the Calendar screen (see
    [Answering invitations](#answering-invitations)). Rail answers the meeting there only when
    its organizer is the one the invitation names; otherwise it emails the answer to that
    organizer. An invitation to a repeating meeting
    answers the whole series, and an invitation to one occurrence answers that occurrence. When
    Rail cannot find that occurrence, the answer fails with
    `Rail could not find this occurrence in Google Calendar; answer it from the calendar.`
  - When the meeting is not there, Rail emails your answer, with your note, to the organizer from
    the account, in the invitation's thread. Gmail keeps the email in Sent, like any mail you send.
    The meeting is not put on your calendar, in Rail or in Google Calendar: the email only tells
    the organizer your answer.
  - Rail emails only an answer to an invitation sent to the account's own address. One sent to a
    group or to another address fails with
    `This invitation was sent to a group or another address, so Rail cannot answer it by email; answer it in Gmail.`,
    and one that names no organizer with
    `This invitation names no organizer, so Rail cannot answer it by email; answer it in Gmail.`
- **Microsoft 365:** Microsoft 365 puts an invitation on your calendar when it arrives, and Rail
  answers it there, as `y` does (see [Answering invitations](#answering-invitations) for who sees
  the answer). Rail never emails the answer itself. An administrator can stop Microsoft 365 from
  putting invitations on calendars; an answer to one it did not put there fails with
  `Microsoft 365 did not put this invitation on your calendar, so Rail cannot answer it. An administrator may have turned that off; answer it in Outlook.`
- **Unsigned:** Rail does not sign the email. The standard for answering invitations by email lets
  an organizer's calendar ignore an unsigned answer, and whether Google Calendar and Microsoft 365
  organizers accept Rail's is not confirmed. When the organizer does not see your answer, answer
  in Gmail.
- **Once sent:** Rail keeps the answer with the message. An answer sent through the calendar stays
  in the queue until a sync reads it back, as any change does; an emailed one leaves the queue at
  once, because no calendar will show it. Either way it can be taken back only while it waits.
- **Mail fetched before:** Rail reads invitations only in the bodies it fetches, and it does not
  fetch again a body it fetched before it could read invitations. Answer those invitations on the
  Calendar screen, where Google and Microsoft 365 put most invitations when they arrive.

An email can name any meeting's UID and organizer. Before answering, check the meeting Rail shows.
Rail marks an invitation whose organizer's address the receiving server did not verify. In Gmail,
an organizer counts as verified when its address is at a domain Gmail's receiving server vouched
for in the message's authentication results (a DMARC or DKIM pass for the sender), or at a domain
below one. Microsoft 365 links the message to its meeting itself, so Rail marks none there.

### Answering from the reader

A message with an invitation opens in the reader with its lines above the body:

```text
Invitation: Budget sync
When: Wed 8 Oct 2025, 08:30 to 09:00
Organizer: sam@example.com
Your answer: none in Rail yet (y answers)
```

- **The lines:** `Invitation:` or `Cancelled:` and the meeting; when it is, with `, repeats` for a
  repeating meeting, and for a time in a zone Rail cannot place, the invitation's own words
  (`Wed 8 Oct 2025, 08:30 (Pacific Standard Time)`); the meeting on your calendar when its summary
  or start there is not the email's
  (`On your calendar: Wed 8 Oct 2025, 09:00 to 09:30  Q3 budget review`), always for a time Rail
  cannot place, and for a repeating meeting only when its summary differs
  (`On your calendar: Q3 budget review (repeats)`); the organizer, with the unverified warning
  under it; your answer; and the warnings below, when Rail already knows it may not be able to
  answer. A cancelled invitation has no answer line.
- **Your answer:** `none in Rail yet` when Rail holds none (you may have answered elsewhere) and
  `needs reply` when the meeting on your calendar waits for one, each followed by the key that
  answers, `(y answers)`; or `accepted`, `answered tentative` or `declined`, with `(queued)`,
  `(sending)` or `(not sent, see :errors in the calendar)` while it is in the queue, and
  `(emailed)` for one Rail emailed. An invitation a newer one replaced says
  `replaced by a newer invitation`. With the account's calendar off, or before Rail has heard
  from it, an answer not yet sent and `needs reply` read `none in Rail yet (calendar off for work)`,
  and the meeting on your calendar and the warnings are not shown; an answer already sent or
  emailed keeps its words.
- **Which message `y` answers:** the invitation of the message at the cursor or, when that message
  has none, of the thread's newest message that has one, by when it arrived. A thread with
  invitations to two meetings answers the one you are on.
- **When `y` cannot answer,** it says why and sends nothing:
  `This conversation has no invitation to answer.`, `This event was cancelled.`,
  `A newer invitation for this event has arrived; answer that one.`, or with the account's
  calendar off,
  `Calendar off for work: C, then : and choose "Turn the calendar on for work".`
- **The box:** `y` opens the answer box with the meeting, when it is, the organizer and your
  answer, and the keys of [Answering invitations](#answering-invitations): `a`, `t` or `d`, and
  `A`, `T` or `D` with a note. `s` does nothing here: the invitation sets what is answered, the
  whole series for an invitation to a repeating meeting and one occurrence for an invitation to
  one. Under the keys the box says where the answer may go:
  - in Google, when the meeting is not on your calendar,
    `If Google Calendar does not have this event, Rail emails your answer to:` and the organizer's
    address, shown whole whenever the box has room for it;
  - or `You were invited through a group or another address. Rail can answer only if Google Calendar has this event.`,
    or `Microsoft 365 has not put this invitation on your calendar. Rail may not be able to answer it.`;
  - and the meeting on your calendar and the unverified warning, when the lines show them.

  On a short terminal the box leaves out its other rows before the address and `Esc cancel`.
- **Taking it back:** the answer waits 10 seconds before it is sent (see
  [Changes waiting to be sent](#changes-waiting-to-be-sent)). The status bar says
  `accepted · z undoes` (`with a note` when there is one), and for those 10 seconds `z` takes it
  back: `undone`, or `too late to undo` when it was already on its way. After that `z` says
  `Too late to undo.`, and `rail calendar undo` still takes it back until it is sent. `z` pressed
  before the daemon has queued the answer says `undoing…` and takes it back as soon as it is
  queued. `z` takes back the newest of mail's actions only, so after an answer it takes back the
  answer, not a message sent before it, and that message's review does not open again.
- **Already given or refused:** an answer the invitation already has, without a note, sends
  nothing: `You already accepted.` (`answered tentative`, `declined`); one with a note is always
  queued. One the daemon cannot take says `Could not answer: …` with the reason.
- **Failures:** an answer Google or Microsoft refuses reads `(not sent, see :errors in the calendar)`
  in the lines, and while the Calendar screen is not in front the status bar says
  `Not sent: a calendar change for work. C, then :errors, says why.` The Calendar screen's
  `:errors` says why.

### From the command line

```sh
rail calendar invitations [--account <account>]
rail calendar rsvp m<id> <accept|tentative|decline> [--note <text>]
```

- **`invitations`:** one line per invitation received in the last 31 days, or whose start is still
  to come, newest first: when it is, the meeting, its organizer, your answer and its id. A
  repeating meeting is listed by its first occurrence, and an invitation whose time Rail cannot
  place is listed for 31 days after it arrived; a named `m<id>` is answered whatever its age.

  ```text
  Wed 2025-10-08 08:30  Budget sync  from sam@example.com  no answer in Rail  m4812
  Thu 2025-10-09 all day  Offsite  from lee@example.org  accepted (queued)  m4790
  ```

  - When it is: the start in the system's time zone (like `agenda`, `invitations` needs its IANA
    name), `all day`, or for a time in a zone Rail cannot place, the invitation's own words
    (`2025-10-08 08:30 Pacific Standard Time`).
  - Your answer: `no answer in Rail` when Rail holds none (you may have answered elsewhere),
    `needs reply` when the meeting on your calendar waits for one, or `accepted`,
    `answered tentative` or `declined`, with `(queued)`, `(sending)` or `(not sent)` while it is in
    the queue (`rail calendar queue` says why one was not sent) and `(emailed)` for one Rail
    emailed. An invitation a newer one for the same meeting replaced says `replaced`.
  - **What an answer goes to:** when the meeting is on your calendar and its summary or start
    there is not the email's, the line says what your calendar holds, before your answer:
    `on your calendar: Wed 2025-10-08 09:00  Q3 budget review`. For a repeating meeting only the
    summary is compared: `on your calendar: Q3 budget review (repeats)`. Two summaries that differ
    only past the 40 characters shown say so after the one on your calendar:
    `(the title differs after 40 characters)`.
  - **An unverified organizer:** the line says
    `the organizer's address was not verified by the receiving server; check the meeting before answering`
    after the organizer.
  - The meeting and the organizer are cut to 40 characters, ending in `…`, and every text is
    printed escaped.
  - With none it says `No invitations in the last 31 days.`, and when no account has the calendar
    on, `No account has the calendar on; rail calendar enable <account> turns it on.`, both on
    stderr. A list cut short ends with
    `More invitations exist; use --account to see one account's.`
- **`rsvp m<id>`:** answers the invitation `invitations` lists as `m<id>`, as `rsvp` answers an
  event (see [Answering invitations](#answering-invitations)): it is sent at once, and
  `rail calendar undo` takes it back while it still waits.

  ```text
  Accepted "Budget sync" (m4812). Queued as r14: rail calendar queue shows it, rail calendar undo r14 takes it back while it waits.
  If Google Calendar does not have the event, Rail emails your answer to sam@example.com.
  ```

  - Before the answer: when the meeting on your calendar is not what the email says,
    `On your calendar it is "Q3 budget review", Wed 2025-10-08 09:00 (#812).`, for a repeating
    meeting without its start, `On your calendar it is "Q3 budget review" (#812).`, and for an
    unverified organizer
    `The organizer's address was not verified by the receiving server; check the meeting.` Two
    summaries that differ only past the 120 characters shown say so after the quoted one:
    `(the title differs after 120 characters)`.
  - After a queued answer, where it may go: the address it is emailed to when Google Calendar does
    not have the meeting, or
    `You were invited through a group or another address. Rail can answer only if Google Calendar has this event.`,
    or
    `Microsoft 365 has not put this invitation on your calendar. Rail may not be able to answer it.`
  - An answer the invitation already has prints `You already accepted "Budget sync" (m4812).`
  - An invitation sets what it answers, so `--series` is refused:
    `--series does not apply to an invitation: Rail answers what the invitation covers.` A
    cancelled or replaced invitation, or a message without one, exits 1 with the reason
    (`This event was cancelled.`, `no invitation in message 4812`).

## Notes

A note is private text you write for a day or for an event. Notes stay in Rail's database and
are never sent to Google or Microsoft, so no other copy of a note exists.

```sh
rail calendar note <when> [--file <path>|- | --remove | --print]
```

- **What can have one:** each day has one note, which belongs to no account. Each event has one:
  every occurrence of a repeating event has its own, and the same meeting on two accounts is two
  events, so it can have two. Any event Rail shows can have a note, whoever organized it and
  whatever your answer; a new event not sent yet cannot, until a sync reads it back.
- **`<when>`:** a day, as `g d` takes it (`2026-12-02`, `today`, `fri`, `"dec 2"`; a day without
  a year is the next one, so a past day needs its year); an event, by the `#` number `agenda`
  prints (`812` or `#812`); or a kept note, `k` and its number (`k5`). Anything else exits 1 with
  `not a day, an event id or a note id: <when>`. A day needs the system zone's IANA name, as
  `agenda` does.
- **Kept notes:** an event's note is kept while Rail does not have its event: about a month after
  the meeting, once the event leaves the window Rail syncs, or when its organizer deletes it, its
  calendar is turned off or its account is removed. Rail keeps the event's title and start with
  the note, and a kept note is read and written by its own number, as `rail calendar note k5`.
  When the event is back (the window covers it again, or its calendar is turned on again), the
  note is on it again.

Without a flag, Rail opens your editor (see [The editor](writing.md#the-editor)) on the note,
so it needs a terminal; without one it says
`rail calendar note opens your editor, so it needs a terminal; pass --file PATH or --file - to set the note, or --print to read it`.
The file holds the note and nothing else, with no headers, so a note can be Markdown. A note is
at most 64 KiB; Rail drops the spaces and blank lines at its end and turns Windows line ends into
plain ones.

- **Saved:** `Saved the note for Wed 2026-12-02.`, `Saved your note on "Budget sync" (#812).` or
  `Saved your note on "Weekly sync" (k5).` A file left as it was says
  `no changes, so nothing was saved`, and an empty file for a new note
  `nothing written, so no note was added`, on stderr, and exit 0.
- **Emptied:** emptying a note is removing it, so Rail prints the note's first line and asks
  `Remove the note for Wed 2026-12-02? [y/N]`; any other answer says `nothing was removed`.
- **Changed meanwhile:** when the note changed after Rail read it (by a `--file` in another
  terminal, say), Rail says `the note changed while you were writing` and asks
  `Save yours over it? [y/N]`; yes saves yours over the note as it is now. A note removed
  meanwhile asks `Save yours as a new note? [y/N]`. A no says
  `nothing was saved; what you wrote opens the next time you edit this note`. Before it asks,
  Rail moves the file to the name the next edit of the note opens, when that name changed
  meanwhile; a move that fails says `could not move …: …` on stderr, and the file stays where it
  was.
- **A failed editor:** an editor that exits with an error asks `Save the note anyway? [y/N]`, and
  a file Rail cannot read back (`The note is not UTF-8 text.`, `A note is at most 64 KiB.`) asks
  `Edit again? [y/N]`.
- **Ctrl-C:** while the editor runs, Ctrl-C and Ctrl-\ are the editor's. At a question, or on a
  hangup or a kill signal, Rail says
  `nothing was saved; what you wrote opens the next time you edit this note` and exits 130.
  While a save is being sent it says
  ``the note may already be saved; `rail calendar note 2026-12-02 --print` shows it``, and while
  a removal is being sent
  ``the note may already be removed; `rail calendar note 2026-12-02 --print` shows it``.

The file is in Rail's cache folder, `notes/day-2026-12-02.txt`, `notes/note-5.txt` or
`notes/event-812.txt` (mode 0600, the folder 0700). It is deleted when the note is saved or
removed, when nothing changed or nothing was written, when you answer no to
`Save the note anyway?`, and when you keep the note after emptying it (or its removal finds it
changed meanwhile). It stays when you keep your text after a change, when you answer no to
`Edit again?`, when the editor cannot start, when the daemon refuses the save, when a question
gets no answer because the terminal closed (Rail then exits 1), after a signal and after a crash.
The next edit of the same note opens it in place of the stored note. When Rail can read it, it
says `opened the text from your last editor session`; a file it cannot read back (too large, not
UTF-8) opens as it is, with no notice. A kept note removed while you wrote, or a first note on an
event Rail no longer has, cannot take the text, and Rail says which file holds it
(`what you wrote is in …`); an existing note on an event that leaves Rail meanwhile is saved to
that note, which is now kept.

- **`--file <path>`** sets the note from a file, and `--file -` from standard input, without
  asking, over whatever note is there, so a script can set notes. It needs no terminal. An empty
  text is refused before anything is sent:
  ``the file is empty; to remove a note, run `rail calendar note 2026-12-02 --remove` in a terminal``.
- **`--remove`** prints the note's first line and asks
  `Remove the note for Wed 2026-12-02? [y/N]`. With no other copy of a note anywhere, a removal
  always asks, so it needs a terminal; without one it is refused and the note stays. A day with
  no note says `there is no note for Wed 2026-12-02`, and a note that changed while you answered
  is not removed.
- **`--print`** prints the note and needs no terminal; with no note it prints nothing and exits 0.
  Newlines and tabs print as they are and other control characters print as their code
  (`\u{1b}`), so `--print` and `--file -` round-trip a note that holds no other control
  characters.

```sh
rail calendar note today --print > today.md
rail calendar note today --file - < today.md
```

**Listing your notes.**

```sh
rail calendar notes [--from <day>] [--days <1-400>]
```

`notes` lists your notes of `--days` days (60 unless given, at most 400) from `--from` (30 days
before today unless given), kept notes included, in the system's time zone. `--from` takes a day
as `<when>` does; anything else exits 1 with `not a day: <text>`. Each day with notes has a
heading, then the day's note and the notes on its events:

```text
Mon 2026-11-30
  note         Pack for the offsite. …
  all day      Offsite  Bring the banner.  #812
  09:00        Standup  Ask about the release date.  #813
  10:30        Weekly sync (not in Rail now)  Moved to Thursday.  k5
```

- **An event's note** is under the day its event starts, with the start (`all day` for an
  all-day event) and the event's `#` number. A note on an event that started before `--from`
  and runs into it is under `--from`; an all-day one still says `all day`, and a timed one
  shows its start with its day name (`Sun 23:00`).
- **A kept note** ends with `k` and its number, and `(not in Rail now)` follows the title Rail
  kept. It is listed when its event starts in the span.
- **A line:** a note shows its first line that is not blank, cut to 50 characters with `…`, or,
  when it is not cut and more lines follow, with ` …` after it. A title is cut to 40 characters.
  Both are escaped as event text is.
- **Too many notes** for one answer end the list with
  `(more notes than one answer holds; narrow --days)`.
- **No notes:** `notes` prints `No notes from Thu 2026-10-08 to Sun 2026-12-06.`, naming the
  span's first and last days, on stderr and exits 0.

`notes` needs the system zone's IANA name, as `agenda` does. `agenda` shows a day's note under
its heading as `note:` and its first line, and `note` before the number of an event that has
one; of the commands, only `notes` lists kept notes (the calendar screen lists them too, see
below). `rail calendar show` prints an event's whole note after its description, under
`Your note:`; newlines and tabs print as they are, and any other control or invisible formatting
character prints as its code (`\u{1b}`).

**In the calendar screen.** The month and the week put `✎` on the line of a day that has a note,
a kept note or an event with a note (see [Moving around](#moving-around)). Day, Agenda and the
inspector's list show the day's note first, `✎` after the mark of an event that has a note, and
the kept notes among the events, marked `(not in Rail now)`; Agenda lists a day that has only
notes (see [Day and Agenda](#day-and-agenda)). The details show the chosen event's note under
`Your note (a edits):`, or with nothing chosen the cursor's day's notes (see
[The inspector](#the-inspector)).

**Writing a note in the calendar screen.** `a` writes the note of what the details show: the
chosen event's, or with nothing chosen the cursor's day's, so over the grid `Esc` then `a` writes
the day's note of a chosen event's day; from the inspector, `Esc` first goes back to the grid, and
a second `Esc` clears the choice. Rail reads the note afresh (`Reading the note…`), then opens
your editor on the file `rail calendar note` uses; a text left there from an earlier session opens
in place of the note, and the key bar says `opened the text from your last editor session` when
the editor closes, unless another notice takes its place; a file Rail cannot read back (too large,
not UTF-8) opens as it is, with no notice. A new event Rail has not sent yet
says `This event is not sent yet, so it cannot have a note.` Choosing another event, moving to
another day, hiding the screen, or a box open when the note arrives drops the read, and the editor
does not open. An editor that cannot start says why, and the file stays.

**Kept notes in the calendar screen.** With nothing chosen, `a` on a day that has kept notes
first asks which note to write, in a box titled `Notes on Wed 8 Oct`. Its first row is the day's
own note: `The note for this day:` and its first line, with ` …` when more follows, or
`The note for this day (none yet)` when it has none. When the last read of the notes failed and
the earlier one had no note for the day, the row says only `The note for this day`, since Rail
cannot tell whether one was added. One row follows for each kept note, in the order the day lists
them, with its time or `all day`, its title and `(not in Rail now)`:
`11:00 Vendor sync (not in Rail now)`; a long title is cut, and `(not in Rail now)` stays unless
the window is too narrow to show any of the title.
`j` or `Down` and `k` or `Up` move, `Enter` edits the chosen row's note, and `Esc` or `q` closes
the box and reads nothing. Rail reads a kept note and saves it by its own number, as
`rail calendar note k5` does, so the editor, the notices and the boxes below work for it:
`saved your note on "Vendor sync"`. A kept note emptied in the editor opens the `Remove note` box
with `Rail keeps no other copy, and a kept note cannot be brought back.`, and `z` cannot undo its
removal. On a day with only kept notes the details still say `a writes a note for this day.`, and
the box's first row writes that note. Right after a move to other dates, before Rail has read
their notes, `a` writes the day's own note without asking. When the read of the newly shown dates
fails, Rail holds no notes for them (`Notes not read.`), so `a` writes the day's own note without
asking until a read works.

When the editor closes, Rail saves the note with no review (`Saving the note…`), and the key bar
says what it did: `added a note for Wed 8 Oct`, `saved the note for Wed 8 Oct` or
`removed the note for Wed 8 Oct` for a day, and `added a note to "Budget sync"`,
`saved your note on "Budget sync"` or `removed your note on "Budget sync"` for an event, each
followed by ` · z undoes`. A day in another year carries its year in notices and boxes:
`added a note for Fri 2 Jan 2026`. As `rail calendar note` does, Rail first drops the spaces and
blank lines at the end and turns Windows line ends into plain ones; then a new note left empty says
`Nothing written, so no note was added.`, and a note left as it was
`No changes, so nothing was saved.`

- **Emptied:** a `Remove note` box shows the note's first line and
  `Rail keeps no other copy; z undoes the removal right after.`; `y` or `Enter` removes the note,
  and `n`, `q` or `Esc` says `Nothing was removed.`
- **A failed editor:** an editor that exits with an error opens `Keep what you wrote?`, where yes
  saves the text; a file Rail cannot read back opens `Edit again?` with the reason, where yes opens
  the same text again. A no to either says `Nothing was saved.`, and the text is gone.
- **Changed meanwhile:** a note that changed after Rail read it opens `The note changed`, where yes
  saves yours over the note as it is now; a note removed meanwhile opens `The note was removed`,
  where yes saves yours as a new note. A no says `Nothing was saved.` and keeps your text in its
  file, which the next `a` opens: before it asks, Rail moves the file to the name the next edit of
  the note opens, when that name changed meanwhile, and a move that fails logs
  `could not move a note file` in `rail.log` and leaves the file where it was. These boxes take
  the place of a box open when the save answers, such as the palette; a sign-in box stays on top,
  and the note's box shows when the sign-in ends. An emptied note that changed meanwhile is not
  removed: `The note changed while you were writing, so nothing was removed.`
- **A failed save** keeps your text:
  `Could not save the note: …. What you wrote opens the next time you edit this note.` When the
  event left Rail while you wrote, a text goes to the event's note, which is now kept; an emptied
  note asks again, in a `Remove note` box that says `The event is not in Rail now.` and
  `Rail keeps no other copy, and a kept note cannot be brought back.` With another box open at that
  moment, nothing asks:
  `The event is not in Rail now, so nothing was removed. Edit its note again to remove it.` A first
  note on an event Rail no longer has, or a kept note removed while you wrote, cannot take the
  text, and the key bar names the file that holds it:
  `The event is not in Rail now, so the note cannot be added. What you wrote is in …` or
  `The note was removed while you were writing, so it cannot be saved. What you wrote is in …`.

While a save is out, the keys of `calendar.note`, `calendar.new`, `calendar.edit`,
`calendar.delete` and `calendar.answer` (`a`, `n`, `e`, `x`, `y`) say
`Finish the note being saved first.` and do nothing else; `e` in `:errors` closes the list and
says the same. Moving and `z` do not wait, and `q`
quits: the daemon finishes the save, and the next `a` deletes the file Rail left when it holds the
note as stored, else opens it.

For 10 seconds after a save, `z` takes it back, as it takes back a calendar change: `undoing…`,
then `undone`, and the note is as it was before the save, so an added note is removed and a
removed one comes back. `too late to undo` says the note changed or went since, and
`Could not undo: …` says why `z` failed. After the 10 seconds `z` says `Too late to undo.`
(`Nothing to undo.` once a `z` has been used). A kept note's removal says
`removed your note on "Weekly sync"` with no `z`, and `z` then says `Nothing to undo.` A later
calendar change or note save takes `z` from an earlier one.

## Turning it off

```sh
rail calendar disable <account>
```

Turns the account's calendar off (removes `calendar` from its `[[accounts]]` table) and deletes
the calendars and events Rail stored for it. Running it again is harmless: a second run finishes
what an interrupted one left.

Its [changes not sent yet](#changes-waiting-to-be-sent) are dropped, and, when any were dropped,
it says how many (`1 change not sent yet was dropped.`). One being sent at that moment may still reach Google or
Microsoft.

It keeps:

- the account's tokens and mail;
- your notes; a note on one of its events becomes a kept note (see [Notes](#notes));
- the permission you granted. It lasts until you remove Rail in your Google or Microsoft account
  settings; the next `rail account login` asks for mail only.
