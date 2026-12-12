# Keys

Every key Rail reads, how to change one, the key presets, and the full list of actions.

- [Actions and `[keys]`](#actions-and-keys)
- [Key names](#key-names)
- [Editing keys in text fields](#editing-keys-in-text-fields)
- [When Rail refuses a `[keys]` entry](#when-rail-refuses-a-keys-entry)
- [Key presets](#key-presets)
- [Where actions work](#where-actions-work)
- [Every action](#every-action)

The setup wizard's keys are described with the wizard in
[Account setup](accounts.md#the-setup-wizard); they are the `wizard.*` actions below.

## Actions and `[keys]`

Every key Rail reads is an *action* with an id and a default key. Change one in `config.toml`:

```toml
[keys]
"list.filter" = "/"
"reader.open_browser" = "O"
"global.palette" = ":"
```

A key you set replaces that action's default keys.

## Key names

A key name is one of:

| Form | Examples |
|---|---|
| A character | `a`, `O`, `/` |
| A named key | `enter`, `esc`, `tab`, `backtab`, `space`, `up`, `down`, `left`, `right`, `pageup`, `pagedown`, `home`, `end`, `delete`, `backspace`, `insert`, `f1` to `f12` |
| Either of those with `ctrl-`, `alt-` or `shift-` in front | `ctrl-r`, `shift-tab`, `shift-down` |
| Two keys with a space between them, for a sequence | `g x` |

`shift-` goes on a letter, `tab`, `up` or `down`.

On a Mac keyboard the key labelled delete, above Return, is `backspace`; `delete` is
`fn`-delete. Text fields and dialogs keep both keys for editing, whatever `[keys]` says.

## Editing keys in text fields

Every field you type in (the `/` filter, the palette, the pickers, the name prompts, compose's
header and attachment prompts and the setup wizard's fields) edits the same way. `field_keys`
under `[general]` chooses how:

| `field_keys` | Keys |
|---|---|
| `"readline"` (the default) | Bash's keys, below. |
| `"vi"` | A shell's `set -o vi`: insert and normal mode. See [vi keys](#vi-keys). |
| `"basic"` | `←`/`→`, `Home`/`End`, `Backspace` and `Delete` only. Keys with `Ctrl` or `Alt` do nothing. |

`:field-keys` in the palette cycles `readline`, `vi` and `basic`, and saves the choice. It is the
same in every keymap: the key presets never change how fields edit, so `vim` users choose `vi`
here if they want it. `←`/`→`, `Home`/`End`, `Backspace` and `Delete` work a character at a time
in every mode.

### Readline keys

| Key | Action |
|---|---|
| `Ctrl-a` / `Ctrl-e` | Go to the start or the end of the line. |
| `Ctrl-b` / `Ctrl-f` | Move one character back or forward. |
| `Ctrl-d` | Remove the character under the cursor. |
| `Ctrl-u` / `Ctrl-k` | Remove everything before or after the cursor. |
| `Ctrl-w` | Remove back to the previous space: all of `me@example.com`. |
| `Alt-Backspace` | Remove the word before the cursor: `com`, then `example`, then `me`. |
| `Ctrl-Delete` | Remove the word after the cursor. |
| `Ctrl-←` / `Ctrl-→` | Move a word back or forward. |

Notes on the word keys:

| Topic | Behaviour |
|---|---|
| What a word is | Letters and digits, as in bash, so `Alt-Backspace`, `Ctrl-Delete` and `Ctrl-←`/`Ctrl-→` stop at `@`, `.` and `_`. |
| `Ctrl` or `Alt` | Interchangeable for those keys. |
| macOS | `Alt-b`, `Alt-f` and `Alt-d` also work. Terminals send them for Option with an arrow or `Delete`. |
| Masked fields | The whole value is one word, so the cursor never shows where a secret's symbols are. |
| `Ctrl-h` | Removes one character, as `Backspace` does. Some terminals send it for `Backspace`. |

`Ctrl-Backspace` removes a word only where the terminal sends it as its own key. Most terminals
send `Ctrl-h` for it instead, which removes one character. To make it remove a word, bind it in
your terminal to send `Esc` then `DEL`, as `Alt-Backspace` does. In Ghostty, also under tmux:

```
keybind = ctrl+backspace=text:\x1b\x7f
```

### vi keys

A field opens in insert mode, so typing works at once. `Esc` goes to normal mode, where keys move
and edit. In normal mode `Esc` belongs to the screen again, so a second `Esc` closes the prompt,
clears the filter or goes back a step in the wizard. `Enter` submits in either mode.

| Mode | Keys |
|---|---|
| Insert | Typing, the arrows, `Home`/`End`, `Backspace`, `Delete`. `Ctrl-w`, `Ctrl-u` and `Ctrl-h` as in readline. |
| Normal: move | `h`/`l` (or `←`/`→`), `w`/`b`/`e` by word, `W`/`B`/`E` by space-separated word, `0`/`^`/`$` (or `Home`/`End`). |
| Normal: edit | `x`/`X` a character, `D` to the end, `r` replaces one character, `~` flips its case. |
| Normal: operators | `d` or `c` with a motion (`dw`, `cb`, `d$`), `dd`/`cc` for the whole line, `C` changes to the end. |
| Normal: back to insert | `i`/`a` before or after the cursor, `I`/`A` at the start or end, `s`/`S` change a character or the line. |

A word for `w`, `b` and `e` is letters, digits and `_`, or a run of other symbols, as in vi. There
is no undo, no counts (`3w`) and no registers. In a masked field the whole value is one word.

These keys are not actions: `[keys]` and the key presets never change them, and `Ctrl-C` still
quits in every mode.

## When Rail refuses a `[keys]` entry

Both `rail` and `rail setup` refuse to start, naming the file and line and exiting 1, when
`[keys]` names:

- an action it does not know;
- a key it cannot read;
- `Ctrl-C`, which always quits;
- a key another action of the same view already uses. A key that starts another action's
  sequence counts.

They check before the terminal changes.

A view's own key wins over a global one: `q` closes the reader but quits from the list.

The defaults count too:

- `J`, `K`, `shift-down` and `shift-up` extend the selection in the list. A `[keys]` entry that
  binds one of them to another list action (`"list.down" = "J"`, say) stops Rail from starting
  with that error until you change the entry or move `list.extend_down` / `list.extend_up` to
  other keys.
- `h` snoozes in the list and the reader, so the reader's headers moved to `H`. An older
  `"reader.headers" = "h"` entry stops Rail from starting with
  `[keys] "list.snooze" (h) and "reader.headers" (h) cannot share a key in the reader view` until
  you remove it or bind `list.snooze` to another key.
- The calendar takes keys that mail left free. `C` switches to the calendar from the list, the
  sidebar and the reader, and `y` answers an invitation in the reader. `list.refresh` also works
  on the calendar screen, so its keys meet the calendar's own there: a `"list.refresh" = "x"`
  entry stops Rail from starting with
  `[keys] "list.refresh" (x) and "calendar.delete" (x) cannot share a key in the calendar view`
  until you change it or move the calendar action to another key.
- `a` writes a note in the calendar's grid and inspector. An older entry that binds `a` to
  another action there, such as `"calendar.new" = "a"`, stops Rail from starting with
  `[keys] "calendar.new" (a) and "calendar.note" (a) cannot share a key in the calendar view`
  until you change it or move `calendar.note` to another key. Under the `mutt` preset, which
  leaves `a` free in the list, the sidebar and the reader, `"list.refresh" = "a"` does the same.

## Key presets

`keymap` under `[general]` chooses the keys every action starts from. Your `[keys]` entries go
over the preset you choose. The setup wizard offers the presets on the first run, once your first
account is saved, and `:keymap` switches at any time.

A preset changes keys only while you use it. Rail's own keys, the `rail` preset, stay as they
are: choosing or adding a preset never moves them.

| Preset | Keys |
|---|---|
| `rail` (the default) | The keys in [the action table](#every-action). |
| `vim` | The table's keys, except those listed [below](#the-vim-preset). |
| `mutt` | The table's keys, except those listed [below](#the-mutt-preset). |
| `emacs` | The table's keys, plus those listed [below](#the-emacs-preset). |
| `gmail` | The table's keys, except those listed [below](#the-gmail-preset). |
| `outlook` | The table's keys, except those listed [below](#the-outlook-preset). |

### Switching presets

`:keymap` in the palette lists the presets with what sets each apart. `Enter` switches at once,
so you can try the new keys, and asks **Keep these keys?** with a countdown:

| Answer | What happens |
|---|---|
| `y` or `Enter` | The new keys stay, and `keymap` is saved (`keys: vim · F2 opens the palette`). |
| `n`, `Esc` or `q` | Back to the keys you had (`keys: rail kept`). Nothing is saved. |
| No answer in 15 s | The same as `n`: keys that leave you stuck undo themselves. |

The question's own keys are the same in every preset. Choosing the preset already in force reads
`[keys]` again and asks nothing.

A switch your own `[keys]` entries clash with is refused, with the message Rail would give at
start-up, and the keys you had stay.

`F2` opens the palette in every preset, whatever `[keys]` says, so a switch never hides the way
back (`keys: vim · F2 opens the palette`). `[keys]` cannot bind `F2` to another action.

### The vim preset

| Keys | vim preset |
|---|---|
| `h` / `l` | Go out / in: `l` opens a thread (list) or a mailbox (sidebar) and unfolds quoted text (reader); `h` goes to the sidebar (list), back to the list (sidebar), closes the thread (reader) or goes back to the grid (the calendar's inspector). `Tab`, `Enter`, `q` and `Esc` work as before. |
| `u` | Undo (`z` is unbound). |
| `U` | Mark read or unread (`u` in `rail`). |
| `Z` | Snooze (`h` in `rail`). |
| `L` | Labels (`l` in `rail`). |
| `D` | Move to the trash without asking (`list.trash_now`); `d` still asks, and undo still works. In Drafts it asks too, since a discarded draft cannot be undone. |
| `Ctrl-f` / `Ctrl-b` | One page down / up, beside `PageDown`/`PageUp` and `Ctrl-d`/`Ctrl-u` (also in the reader, the composer and the calendar's inspector). In the calendar grid, the next / previous month or week. |
| `N` | Previous message in the reader, beside `p`. |

### The mutt preset

Keys follow mutt's index and pager. `d` still asks before trashing, as in `rail`.

| Keys | mutt preset |
|---|---|
| `s` | Move to a label or folder (mutt's save; `m` in `rail`). |
| `F` | Star or unstar (mutt's flag; `s` in `rail`). |
| `N` | Mark read or unread (mutt's toggle-new; `u` in `rail`). |
| `u` | Undo (`z` is unbound). |
| `D` | Move to the trash without asking (`list.trash_now`); `d` still asks, and undo still works. In Drafts it asks too. |
| `t` | Select or unselect the thread (mutt's tag), beside `Space`. |
| `T a` / `T f` | Select every matching thread / every thread from this sender (`* a` / `* f` in `rail`). |
| `l` | Filter the list (mutt's limit), beside `/`. |
| `g` | Reply to everyone (mutt's group reply), beside `R`. |
| `m` | Write a new message (mutt's mail), beside `c`. |
| `$` | Sync now, beside `Ctrl-r`. |
| `=` / `*` | Newest / oldest thread, beside `Home` / `End` (`g g` / `G` in `rail`). In the reader and the calendar's inspector `=` goes to the first line. |
| `Ctrl-o` | Open the link the subject names (`g t` in `rail`). |
| `Z` | Snooze (`h` in `rail`). |
| `Y` | Labels (neomutt's edit-label; `l` in `rail`). |
| `h` | Show or hide the headers in the reader (mutt's toggle-weed; `H` in `rail`). |
| `i` | Close the thread in the reader (mutt's exit from the pager), beside `q` and `Esc`. In the calendar's inspector, back to the grid. |
| `v` | List the attachments in the reader (mutt's view-attachments; `a` in `rail`). |
| `P` | Load the thread's remote pictures in the reader (`i` in `rail`). |
| `Ctrl-b` | Open a link in the reader (`g x` in `rail`). |
| `-` | One page up in the reader and the calendar's inspector, beside `PageUp` and `Ctrl-u`. |
| `D` (composer) | Remove the highlighted attachment (mutt's detach), beside `x`. |

`g` and `*` are single keys here, so no other key starts with them: that is why the top, bottom,
link and select-all keys move. The calendar's inspector has no single `g`, so `g g` still goes to
its first line.

### The emacs preset

Keys follow emacs's movement keys and its `Ctrl-x` prefix. The preset only adds keys: every key
in the `rail` preset still works.

| Keys | emacs preset |
|---|---|
| `Ctrl-n` / `Ctrl-p` | Next / previous line or item (list, sidebar, reader, composer, the calendar's inspector). In the calendar grid, the same day next / last week. |
| `Ctrl-f` / `Ctrl-b` | Next / previous day in the calendar, beside `l` / `h`. |
| `n` / `p` | Next / previous thread in the list, as in mu4e and Gnus. In the reader they still go to the next and previous message. |
| `Ctrl-v` / `Alt-v` | One page down / up (list, sidebar, reader, composer, the calendar's inspector). In the calendar grid, the next / previous month or week. |
| `Alt-<` / `Alt->` | Newest / oldest thread in the list; first / last line in the reader and the calendar's inspector; first / last day of the month or week in the calendar grid. |
| `Ctrl-s` | Filter the list, beside `/`. |
| `Ctrl-g` | Back out: clear the selection (list), close the thread (reader), close the composer and keep the draft, clear the chosen event (calendar grid), go back to the grid (the calendar's inspector). |
| `Alt-x` | Open the command palette, beside `:` and `F2`. |
| `Ctrl-x u` | Undo, beside `z`. |
| `Ctrl-x o` | Move between the sidebar and the list, or the calendar grid and its inspector, beside `Tab`. |
| `Ctrl-x Ctrl-s` | Save to Drafts in the composer, beside `s`. |
| `Ctrl-x i` | Attach a file in the composer, beside `a`. |
| `Ctrl-x k` | Discard the draft in the composer (asks first), beside `d`. |

`Ctrl-c` quits Rail in every preset, so emacs's `Ctrl-c` chords (`Ctrl-c Ctrl-c` to send) are not
bound: send with `y`. `Alt-` keys reach Rail as `Esc` followed by the key in most terminals; on
macOS, set the terminal's Option key to send Esc+ (iTerm2: Profiles → Keys; Terminal: "Use Option
as Meta key").

### The gmail preset

Keys follow Gmail's keyboard shortcuts on the web. Many of Rail's keys are Gmail's already
(`j`/`k`, `n`/`p`, `e`, `s`, `r`, `f`, `c`, `l`, `/`, `z`, `* a`), so they stay. `d` still asks
before trashing.

| Keys | gmail preset |
|---|---|
| `o` | Open the thread, beside `Enter`. |
| `u` | Close the thread in the reader (Gmail's back to the list), beside `q` and `Esc`. In the calendar's inspector, back to the grid. In the list `u` does nothing: Gmail has no read toggle. |
| `I` / `U` | Mark read / mark unread (`list.mark_read`, `list.mark_unread`). |
| `#` | Move to the trash without asking (`list.trash_now`); undo still works. In Drafts it asks too. |
| `v` | Move to a label or folder, beside `m`. |
| `b` | Snooze (`h` in `rail`). |
| `x` | Select or unselect the thread, beside `Space`. |
| `* n` | Clear the selection, beside `Esc`. |
| `a` | Reply to everyone, beside `R`. |
| `N` | Sync now, beside `Ctrl-r`. |
| `g i` | Go to the unified inbox, beside `0`. |
| `Ctrl-s` | Save to Drafts in the composer, beside `s`. |
| `B` | Show or hide the sidebar (`b` in `rail`). |
| `V` | Select a range of threads (`v` in `rail`). |
| `A` | List the attachments in the reader (`a` in `rail`). |
| `T` | Always load this sender's remote pictures, or stop (`I` in `rail`). |

### The outlook preset

Keys follow Outlook's shortcuts, from Outlook for Windows and Outlook on the web. `d` still asks
before trashing.

| Keys | outlook preset |
|---|---|
| `Delete` | Move to the trash without asking (`list.trash_now`); undo still works. In Drafts it asks too. |
| `Backspace` | Archive, beside `e`. |
| `Insert` | Star or unstar (Outlook's flag), beside `s`. |
| `Ctrl-q` / `Ctrl-u` | Mark read / mark unread (`list.mark_read`, `list.mark_unread`). `u` still toggles. |
| `Ctrl-z` | Undo, beside `z`. |
| `Ctrl-n` | Write a new message, beside `c`. |
| `Ctrl-r` | Reply, beside `r`. |
| `Ctrl-f` / `F` | Forward, beside `f`. |
| `v` | Move to a label or folder, beside `m`. |
| `Ctrl-e` | Filter the list, beside `/`. |
| `Ctrl-a` | Select every matching thread, beside `* a`. |
| `Ctrl-o` | Open the thread, beside `Enter`. |
| `F9` | Sync now (`Ctrl-r` in `rail`). |
| `V` | Select a range of threads (`v` in `rail`). |
| `PageUp` | One page up in the list and the reader; `Ctrl-u` marks unread instead. |
| `Alt-s` | Send in the composer, beside `y`. |
| `Ctrl-s` | Save to Drafts in the composer, beside `s`. |

Most terminals send `Ctrl-Shift-r` as `Ctrl-r` and `Ctrl-Enter` as `Enter`, so reply to everyone
stays `R` and sending stays `y` or `Alt-s`. On a Mac keyboard the delete key is `Backspace`, so
it archives; `fn`-delete trashes.

## Where actions work

| Actions | Take effect in |
|---|---|
| `global.*`, `list.*`, `sidebar.*`, `reader.*`, `compose.*`, and `calendar.answer` in the reader | The mail screen |
| `global.*`, `list.refresh`, `calendar.*`, `event.*` | The calendar screen |
| `wizard.*` | The setup wizard |

`calendar.switch` (`C`) moves between the mail screen and the calendar screen, from the thread
list, the sidebar, the reader, the calendar's grid, its Day or Agenda list, or its inspector. In
the mail and calendar screens `?` lists the keys of the view you are in, with `*` after the ones
set in `config.toml`.

## Every action

The *Default keys* are those of the `rail` preset. *Notes* adds context that is not part of the
action's own description.

<!-- actions:begin -->
| Action | Works in | Default keys | What it does | Notes |
|---|---|---|---|---|
| `global.quit` | global | `q` | Quit Rail. |  |
| `global.palette` | global | `:` `f2` | Open the command palette. | `F2` stays whatever `[keys]` says. |
| `global.help` | global | `?` | Show the keys for this view. |  |
| `global.undo` | global | `z` | Undo the last action. |  |
| `split_toggle` | global | (none) | Enable split inboxes (off by default, email content to TypeSafe). | The palette offers Disable while enabled. |
| `split_setup` | global | (none) | Jev setup settings. | Available after setup; repair when paused. |
| `split_manage` | global | (none) | Manage split inboxes. | Available after setup. |
| `split_cleanup` | global | (none) | Delete saved split data or Jev key. | With hosted sorting off, press `k` to select the key or `d` to select all accounts’ split data. Press `y` to delete the selected items or `Esc` to keep everything. |
| `split_create` | global | (none) | New split inbox. | With split inboxes enabled, use details from one selected message or start from scratch. |
| `split_edit` | global | (none) | Edit this split inbox. | Available in an enabled custom split. |
| `split_next` | global | (none) | Next split inbox. | Cycles through visible split rows. |
| `split_previous` | global | (none) | Previous split inbox. | Cycles through visible split rows. |
| `split_move` | global | (none) | Move to split. | List or reader; at most 100 eligible conversations. |
| `split_remove` | global | (none) | Remove from this split. | List or reader in a custom split. |
| `split_explain` | global | (none) | Teach me. | Also searchable as **Why is this here?**. Select a split with Up/Down. Press `i` or `e` to file this conversation. Press `t` then `i` or `e` to teach an example for similar mail, or `t` then `f` to forget a saved example. Press `u` for Undo, `r` for routing rules or Esc to return. |
| `split_reset` | global | (none) | Reset conversation split choices. | Review one conversation's rules before resetting. |
| `split_retry` | global | (none) | Retry split evaluation. | Queues one conversation when the service permits it. |
| `list.open` | list | `enter` | Open the thread. |  |
| `list.filter` | list | `/` | Filter the list as you type. |  |
| `list.save_search` | list | `S` | Save the filter as a search. |  |
| `list.sidebar` | list, sidebar | `b` | Show or hide the sidebar. |  |
| `list.account_1` | list, sidebar | `1` | Go to account 1's inbox. |  |
| `list.account_2` | list, sidebar | `2` | Go to account 2's inbox. |  |
| `list.account_3` | list, sidebar | `3` | Go to account 3's inbox. |  |
| `list.account_4` | list, sidebar | `4` | Go to account 4's inbox. |  |
| `list.account_5` | list, sidebar | `5` | Go to account 5's inbox. |  |
| `list.account_6` | list, sidebar | `6` | Go to account 6's inbox. |  |
| `list.account_7` | list, sidebar | `7` | Go to account 7's inbox. |  |
| `list.account_8` | list, sidebar | `8` | Go to account 8's inbox. |  |
| `list.account_9` | list, sidebar | `9` | Go to account 9's inbox. |  |
| `list.unified` | list, sidebar | `0` | Go to the unified inbox. |  |
| `list.refresh` | list, sidebar, reader, calendar, event | `ctrl-r` | Sync now; reconnect to the daemon. |  |
| `list.down` | list | `j` `down` | Next thread. |  |
| `list.up` | list | `k` `up` | Previous thread. |  |
| `list.page_down` | list | `pagedown` `ctrl-d` | One page down. |  |
| `list.page_up` | list | `pageup` `ctrl-u` | One page up. |  |
| `list.top` | list | `home` `g g` | Newest thread. |  |
| `list.bottom` | list | `end` `G` | Oldest thread. |  |
| `list.archive` | list, reader | `e` | Archive the thread or the selection. |  |
| `list.trash` | list, reader | `d` | Move to the trash (asks first). |  |
| `list.trash_now` | list, reader | (none) | Move to the trash without asking (undo still works). | `D` in the `vim` and `mutt` presets, `#` in `gmail`, `Delete` in `outlook`. |
| `list.star` | list, reader | `s` | Star or unstar. |  |
| `list.read` | list, reader | `u` | Mark read or unread. |  |
| `list.mark_read` | list, reader | (none) | Mark read. | Marks read even when nothing is unread, where `u` toggles. `I` in the `gmail` preset, `Ctrl-q` in `outlook`. |
| `list.mark_unread` | list, reader | (none) | Mark unread. | Marks unread even when something is unread already. `U` in the `gmail` preset, `Ctrl-u` in `outlook`. |
| `list.labels` | list, reader | `l` | Add or remove labels (Gmail). |  |
| `list.move` | list, reader | `m` | Move to a label (Gmail) or a folder (Microsoft 365). |  |
| `list.snooze` | list, reader | `h` | Snooze until later, or return a snoozed thread. | See [Snooze](actions.md#snooze). |
| `list.compose` | list, reader | `c` | Write a new message. |  |
| `list.open_link` | list, reader | `g t` | Open the link the subject names. | The thread's subject, through [`[[link_actions]]`](configuration.md#link_actions). |
| `list.reply` | list, reader | `r` | Reply to the latest message. |  |
| `list.reply_all` | list, reader | `R` | Reply to everyone. |  |
| `list.forward` | list, reader | `f` | Forward the latest message. |  |
| `list.select` | list | `space` | Select or unselect the thread. |  |
| `list.clear_selection` | list | `esc` | Clear the selection. |  |
| `list.select_all` | list | `* a` | Select every thread this mailbox and filter match. |  |
| `list.select_sender` | list | `* f` | Select every thread from this sender. |  |
| `list.select_range` | list | `v` | Select a range of threads. |  |
| `list.extend_down` | list | `J` `shift-down` | Extend the selection down. |  |
| `list.extend_up` | list | `K` `shift-up` | Extend the selection up. |  |
| `sidebar.focus` | list, sidebar | `tab` | Move between the sidebar and the list. |  |
| `sidebar.down` | sidebar | `j` `down` | Next mailbox. |  |
| `sidebar.up` | sidebar | `k` `up` | Previous mailbox. |  |
| `sidebar.page_down` | sidebar | `pagedown` `ctrl-d` | One page down. |  |
| `sidebar.page_up` | sidebar | `pageup` `ctrl-u` | One page up. |  |
| `sidebar.open` | sidebar | `enter` | Show this mailbox. |  |
| `sidebar.fold` | sidebar | `space` `left` `right` | Fold or unfold this account or folder. |  |
| `sidebar.rename_search` | sidebar | `r` | Rename this saved search. |  |
| `sidebar.remove_search` | sidebar | `d` | Remove this saved search (asks first). |  |
| `reader.next` | reader | `n` | Next message. |  |
| `reader.prev` | reader | `p` | Previous message. |  |
| `reader.expand` | reader | `tab` | Expand or collapse the message. |  |
| `reader.unfold` | reader | `enter` | Show the quoted lines, or open the message. |  |
| `reader.headers` | reader | `H` | Show or hide the headers. |  |
| `reader.open_browser` | reader | `o` | Open the message in the browser. |  |
| `reader.attachments` | reader | `a` | List the attachments. |  |
| `reader.save_attachments` | reader | `w` | Save this message's attachments. |  |
| `reader.load_images` | reader | `i` | Load this thread's remote pictures. |  |
| `reader.trust_images` | reader | `I` | Always load this sender's or their domain's remote pictures, or stop. |  |
| `reader.follow_link` | reader | `g x` | Open a link. |  |
| `reader.back` | reader | `q` `esc` | Close the thread. |  |
| `reader.down` | reader | `j` `down` | Next line. |  |
| `reader.up` | reader | `k` `up` | Previous line. |  |
| `reader.page_down` | reader | `pagedown` `space` `ctrl-d` | One page down. |  |
| `reader.page_up` | reader | `pageup` `ctrl-u` | One page up. |  |
| `reader.top` | reader | `home` `g g` | First line. |  |
| `reader.bottom` | reader | `end` `G` | Last line. |  |
| `compose.send` | compose | `y` | Send. |  |
| `compose.push` | compose | `s` | Save to Drafts (Gmail or Microsoft 365). |  |
| `compose.edit` | compose | `e` | Edit in your editor. |  |
| `compose.headers` | compose | `t` | Change To, Cc, Bcc or Subject. |  |
| `compose.attach` | compose | `a` | Attach a file. |  |
| `compose.remove` | compose | `x` | Remove the highlighted attachment. |  |
| `compose.close` | compose | `q` `esc` | Close and keep the draft. |  |
| `compose.discard` | compose | `d` | Discard the draft (asks first). |  |
| `compose.down` | compose | `j` `down` | Next line. |  |
| `compose.up` | compose | `k` `up` | Previous line. |  |
| `compose.page_down` | compose | `pagedown` `space` `ctrl-d` | One page down. |  |
| `compose.page_up` | compose | `pageup` `ctrl-u` | One page up. |  |
| `wizard.back` | wizard | `esc` | Go back one step. |  |
| `wizard.portal` | wizard | `f1` | Open the provider portal or the preset's help. |  |
| `wizard.next_field` | wizard | `tab` | Next field. |  |
| `wizard.prev_field` | wizard | `backtab` | Previous field. |  |
| `wizard.next` | wizard | `enter` | Choose or continue. |  |
| `wizard.up` | wizard | `up` `k` | Move up. |  |
| `wizard.down` | wizard | `down` `j` | Move down. |  |
| `wizard.page_up` | wizard | `pageup` | Scroll one page up. |  |
| `wizard.page_down` | wizard | `pagedown` | Scroll one page down. |  |
| `wizard.top` | wizard | `home` | Scroll to the top. |  |
| `wizard.bottom` | wizard | `end` | Scroll to the end. |  |
| `wizard.open_portal` | wizard | `o` | Open the portal from the instructions. |  |
| `wizard.toggle` | wizard | `space` | Tick or untick the checkbox. |  |
| `wizard.retry` | wizard | `r` | Retry after an error. |  |
| `wizard.copy_url` | wizard | `c` | Copy the URL shown. |  |
| `calendar.switch` | list, sidebar, reader, calendar, event | `C` | Switch between mail and calendar. |  |
| `calendar.left` | calendar | `h` `left` | Previous day; in Agenda, the previous day listed. | In Agenda it chooses that day's first event, or nothing on a day with only notes, and stops at the first day of the 30. `Ctrl-b` too in the `emacs` preset. |
| `calendar.right` | calendar | `l` `right` | Next day; in Agenda, the next day listed. | In Agenda it chooses that day's first event, or nothing on a day with only notes, and stops at the last day of the 30. `Ctrl-f` too in the `emacs` preset. |
| `calendar.up` | calendar | `k` `up` | Same day last week; previous event in Day and Agenda. | In Agenda it goes on to the day before. `Ctrl-p` too in the `emacs` preset. |
| `calendar.down` | calendar | `j` `down` | Same day next week; next event in Day and Agenda. | In Agenda it goes on to the next day, and the cursor's day follows the chosen event. `Ctrl-n` too in the `emacs` preset. |
| `calendar.prev_period` | calendar | `pageup` `ctrl-u` | Previous month, week or day; 30 days back in Agenda. | A month back keeps the day inside the month: 31 March goes to 28 February. `Ctrl-b` too in `vim`, `Alt-v` in `emacs`. |
| `calendar.next_period` | calendar | `pagedown` `ctrl-d` | Next month, week or day; 30 days on in Agenda. | `Ctrl-f` too in `vim`, `Ctrl-v` in `emacs`. |
| `calendar.first` | calendar | `home` `g g` | First day of month or week; first event in Day, Agenda. | `Alt-<` too in the `emacs` preset. |
| `calendar.last` | calendar | `end` `G` | Last day of month or week; last event in Day, Agenda. | `Alt->` too in the `emacs` preset. |
| `calendar.today` | calendar | `t` | Go to today. | In Agenda the 30 days start today. |
| `calendar.go_to` | calendar | `g d` | Go to a date. | Takes `2026-03-08`, `mar 8`, `8 march 2027`, `fri`, `next fri`, `tomorrow` or `next week`. In Agenda the 30 days start on that date. See [Moving around](calendar.md#moving-around). |
| `calendar.month` | calendar | `m` | Show the month. |  |
| `calendar.week` | calendar | `w` | Show the week. | Weeks start on Monday. |
| `calendar.day` | calendar | `d` | Show the day. | Your note for the day first, then the all-day events, then the timed ones, with `free` rows between them; a note whose event is not in Rail now sits among them by its start. |
| `calendar.agenda` | calendar | `A` | Show the agenda: 30 days from the cursor's day. | Days with no events are left out unless they have a note; with nothing chosen the cursor's day always has a heading. |
| `calendar.next_event` | calendar, event | `J` | Choose the next event of the day. | With nothing chosen, `J` takes the day's first event. It stops at the last. In Agenda it does what `j` does. |
| `calendar.prev_event` | calendar, event | `K` | Choose the previous event of the day. | With nothing chosen, `K` takes the day's last event. It stops at the first. In Agenda it does what `k` does. |
| `calendar.open` | calendar | `enter` | Choose an event if none is chosen; focus the inspector. | It chooses the day's first event, and in Agenda the event `j` would. On a day with no events it opens the inspector, which says why. Below the split width the inspector opens over the whole calendar. |
| `calendar.focus` | calendar, event | `tab` | Move between the grid and the inspector. | In Day and Agenda, between the list and the inspector. `Ctrl-x o` too in the `emacs` preset. |
| `calendar.unchoose` | calendar | `esc` | Clear the chosen event. | Moving to another day clears it too, unless the key chooses an event there, as Agenda's keys do; `m`, `w`, `d` and `A` keep it. `Ctrl-g` too in the `emacs` preset. |
| `calendar.join` | calendar, event | `g j` | Open the chosen event's join link. | Asks first, as mail's links do. Rail opens only `https` join links. |
| `calendar.new` | calendar, event | `n` | Add an event on the cursor's date. | Asks which calendar first when several take new events, then opens the editor on a new event's file. After the editor, a box shows what saving does and whom it emails: `y` saves, `e` edits the text again, `Esc` asks before discarding. For 10 seconds after the event is queued, `z` takes it back. See [Adding events](calendar.md#adding-events). |
| `calendar.edit` | calendar, event | `e` | Edit the chosen event. | Reads the event afresh, asks first whether to change one occurrence or the whole series of a repeating event, then opens the editor on its file. After the editor, a box shows what changes and whom it tells: `y` saves, `e` edits the text again, `Esc` asks before discarding. Only a failed change, or a new event still waiting, opens again with its saved text, and saving takes its place; on a change still waiting, saving queues a further one. For 10 seconds after the change is queued, `z` takes it back. See [Writing an event](calendar.md#writing-an-event). |
| `calendar.delete` | calendar, event | `x` | Delete the chosen event (asks first). | Reads the event afresh, then a box says who is told it is cancelled: `y` deletes, `s` switches a repeating event between this occurrence and the whole series, `n` or `Esc` keeps it. On a new event Rail is still adding, it takes that event back instead. For 10 seconds after the deletion is queued, `z` takes it back. `delete` is free; `"calendar.delete" = "delete"` under `[keys]` moves it there. See [Writing an event](calendar.md#writing-an-event). |
| `calendar.answer` | calendar, event, reader | `y` | Answer the invitation. | Opens a box: `a` accept, `t` tentative, `d` decline; `A`, `T` or `D` add a note to the organizer; `s` switches a repeating event between this occurrence and the whole series. For 10 seconds after the answer is queued, `z` takes it back; after that `z` says `Too late to undo.` (`Nothing to undo.` once a `z` has been used), and `rail calendar undo` still takes it back until it is sent. In mail's reader, it answers the invitation of the message at the cursor, or of the thread's newest message that has one, and `s` does nothing. See [Answering invitations](calendar.md#answering-invitations) and [Answering from the reader](calendar.md#answering-from-the-reader). |
| `calendar.note` | calendar, event | `a` | Write a note for the chosen event, or for the day. | With nothing chosen it edits the cursor day's note; on a day with kept notes it asks first which note; over the grid `Esc` first clears a choice. Saved when the editor closes; `z` undoes. |
| `event.back` | event | `q` `esc` | Back to the grid. | `q` goes back here instead of quitting. `h` too in `vim`, `Ctrl-g` in `emacs`, `i` in `mutt`, `u` in `gmail`. |
| `event.down` | event | `j` `down` | Next line. | `Ctrl-n` too in the `emacs` preset. |
| `event.up` | event | `k` `up` | Previous line. | `Ctrl-p` too in the `emacs` preset. |
| `event.page_down` | event | `pagedown` `space` `ctrl-d` | One page down. | `Ctrl-f` too in `vim`, `Ctrl-v` in `emacs`. |
| `event.page_up` | event | `pageup` `ctrl-u` | One page up. | `Ctrl-b` too in `vim`, `Alt-v` in `emacs`, `-` in `mutt`. |
| `event.top` | event | `home` `g g` | First line. | `Alt-<` too in `emacs`, `=` in `mutt`. |
| `event.bottom` | event | `end` `G` | Last line. | `Alt->` too in the `emacs` preset. |
<!-- actions:end -->

