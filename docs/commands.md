# Commands

Every `rail` command, its flags and its exit codes.

- [Overview](#overview)
- [`rail`](#rail)
- [Accounts](#accounts)
- [`rail secrets set`](#rail-secrets-set)
- [`rail secrets password`](#rail-secrets-password)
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
| `rail account list` | Lists accounts and whether their tokens, or mailbox password, are stored. |
| `rail account remove <account>` | Removes an account's config entry and tokens. |
| `rail secrets set` | Changes where tokens and passwords are kept. |
| `rail secrets password <account>` | Sets or updates an account's password in the secret store. |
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
| `rail account add [gmail\|m365\|imapsmtp]` | With no flags, opens the wizard (with that provider chosen, if given). |
| `rail account add <gmail\|m365> --address <addr> --client-id <id> [--client-secret <secret>] [--tenant <tenant>] [--name <name>] [--color <colour>] [--store-secret-in-1password]` | Adds an account without the wizard, then opens the browser login. A partial set of flags exits 1 and names the missing one. |
| `rail account add imapsmtp --address <addr> --imap-host <host> --smtp-host <host> [--imap-port <port>] [--imap-tls <mode>] [--imap-user <user>] [--smtp-port <port>] [--smtp-tls <mode>] [--smtp-user <user>] [--name <name>] [--color <colour>]` | Adds an IMAP/SMTP account without the wizard, securely prompting for password and validating connections. `<mode>` is `required` (the default), `implicit`, `starttls`, `opportunistic` or `off` ([TLS modes](accounts.md#tls-modes)); an unknown mode is refused with the list. Without a port flag the account gets the port its mode defaults to: 993 and 465 for `required` and `implicit`, 143 and 587 for the others. |
| `rail account login <account>` | Logs in again to an existing account (name or address) and replaces its tokens; `config.toml` is untouched. For an IMAP/SMTP account it asks for the password, tests both servers and stores it as the account's shared password; a password stored for SMTP alone is kept and still used for sending. It refuses when the mailbox has a password of its own (`--service imap`), which `rail secrets password <account> --service imap` changes. |
| `rail account list` | Lists accounts and whether their tokens are stored, without reading secrets. For an IMAP/SMTP account it says whether a password for the mailbox is stored: the shared one or the `--service imap` one. A password for SMTP alone is not looked at. |
| `rail account remove <account>` | Removes the account's config entry, tokens, and passwords; its mail stays in the store. Asks `Remove? [y/N]`; refuses (exit 1) when stdin or stdout is not a terminal. |

Where the `--client-id` and the rest come from: [Account setup](accounts.md).

## `rail secrets set`

```sh
rail secrets set <keyring|file|1password> [--vault <vault>] [--account <account>] [--no-migrate | --replace-destination]
```

Changes where tokens and passwords are kept and moves them there.

- `--no-migrate` changes the setting only; each account then needs `rail account login` or `rail secrets password`.
- A move is refused, before anything is copied, when the new store already holds tokens or a
  password for one of your accounts that the current store does not: left there, it would win
  over, or add to, what is moved. The refusal lists them by account and kind.
- `--replace-destination` deletes those entries from the new store as part of the move. The
  question lists each one before you answer. Entries of accounts that are not in `config.toml`
  are never touched.
- Asks `Change? [y/N]`; interactive only.

See [Tokens and passwords](security.md#tokens-and-passwords) and [Tokens in 1Password](configuration.md#tokens-in-1password).

## `rail secrets password`

```sh
rail secrets password <account> [--service <imap|smtp>]
```

Prompts for and saves the password for an IMAP/SMTP account in the configured secret store.

- Password entry is non-echoing and secure. `Enter` or `Ctrl-J` ends the line, `Ctrl-U` clears
  it, and `Esc`, `Ctrl-C` and `Ctrl-D` cancel. Other control keys are ignored. The same prompt
  serves `rail account add imapsmtp` and `rail account login`.
- A password piped in is read as one line of at most 4,096 bytes; a longer line, or input that
  ends before any line, is refused.
- Without `--service`, sets the password used for both IMAP and SMTP.
- With `--service imap` or `--service smtp`, sets a service-specific password override.
- The SMTP server is given the `smtp` password, else the one set without `--service`; never the
  `imap` one. With only an `imap` password stored, sending is refused.
- A new password takes effect at once: the daemon restarts the account's sync with it.

## `rail sync`

```sh
rail sync [<account>] [--no-wait]
```

Wakes the sync for one account or all and shows progress (counts only, never mail) until caught
up.

- Newest mail arrives first, so recent mail is searchable within seconds. A first sync of a large
  mailbox takes hours (about 250 messages a minute, under Gmail's quota). Set
  [`history_days`](configuration.md#sync-settings) to sync only recent mail.
- Ctrl-C stops watching, not the sync.
- If nothing changes for 10 minutes it stops watching (the sync goes on).
- If the daemon restarts, or restarts its sync, during the watch, it says which and waits for the
  new pass.
- `--no-wait` wakes it and exits 0.
- An account that needs a login is not tried again with the password or token Rail already
  has: `rail sync` reports `needs a login` at once. A new login, or a changed password, starts
  its sync again, and a `rail sync` right after it (`rail secrets password <name> && rail sync
  <name>`) waits for that one new login. An account paused for its configuration is reported the same way, with its
  error, until `config.toml` changes for it. `rail sync` reads `config.toml` first, so a run
  right after the change waits for the sync that the change started.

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
Graph's `$search`, IMAP's `SEARCH` in the Inbox).

- Only `--account <account>`, `--limit N` (also as `--account=<account>`, `--limit=N`) and
  `-h`/`--help` are flags, wherever they stand: `rail search invoice --account work` and
  `rail search --account work invoice` are the same search.
- Every other argument is part of the query, also one that starts with a hyphen, so Gmail's
  negations work as they are: `rail search invoice -has:attachment -from:alice`.
- `--` ends the flags, and everything after it is the query: `rail search -- --account alice`
  searches for those words.
- A flag without a value, with a bad one (`--limit x`) or given twice is a usage error (exit 2),
  and so is a search without a query.

- One line per thread, newest first: date (UTC), account, sender, subject. Never a snippet or
  body.
- `--limit` is 1 to 100 (default 20).
- Results go to stdout, notes to stderr.
- Gmail's search syntax works for Gmail accounts. Microsoft 365 takes `from:`, `subject:`, `to:`,
  `body:` and plain words (see [Microsoft 365 mail](accounts.md#microsoft-365-mail)).
  An IMAP/SMTP account is asked for the words as one phrase.
- When a server is busy or refuses the connection (`not searched on Gmail` or
  `not searched on Microsoft 365` says which), it is asked once more after a short wait. The local
  results still print.
- Exits 1 for an unknown account, or when nothing was found and a server search failed.

When a command such as `rail search` or `rail doctor` meets a closed pipe while printing, as in
`rail search invoice | head -3` or `rail doctor | head`, it exits quietly by `SIGPIPE` (a shell
reports 141).

## `rail doctor`

A single health check. It reports on the config, the store, the token backend, each account's
tokens, `ai_send` and sync, the daemon and the login unit.

- It notes a `general.layout` this version treats as `auto`, and prints a `theme` line when
  `general.theme` is set.
- It exits non-zero for config, store, token-backend and token-read errors, and for an account
  that needs a login or whose sync failed for good.
- Warnings and the login-unit lines (a second one warns when the daemon started at login will not
  find the 1Password CLI) do not change the status. When the installed unit pins another
  `RAIL_CONFIG_DIR` than the one `rail doctor` runs with, its daemon reads another config, so
  a refused `op_path` is reported for "a daemon started with this configuration".

## The daemon

| Command | What it does |
|---|---|
| `rail daemon status` | Shows whether the daemon runs, with pid, version and build, load and socket. Exits 1 when none runs; never starts one. When none runs here because a daemon in another runtime directory holds this mail store, it says so instead (and exits 1). |
| `rail daemon stop` | Asks the daemon to exit once any save in flight is written; waits up to 35 seconds. |
| `rail daemon run` | Runs the daemon in the foreground (Ctrl-C or SIGTERM stops it cleanly). Rarely needed. |
| `rail daemon install` | Writes and enables a systemd user unit (Linux) or launchd agent (macOS) for the user running it that starts the daemon at login; stops a daemon already running first. The unit runs the first `rail` on `PATH` when that is the binary you ran (so a package manager's symlink keeps working after an upgrade), and the binary's resolved path otherwise. When 1Password is in use and the unit's daemon would not find `op` or would refuse `op_path`, it installs all the same and prints a warning with the fix; `rail doctor` shows the same warning on a `login` row. If enabling fails it puts the previous state back and exits 1; if the daemon does not answer within 10 seconds it exits 1 with the unit's state (the unit stays installed). |
| `rail daemon uninstall` | Stops, disables and removes the login unit. |

How the daemon behaves: [The background daemon](configuration.md#the-background-daemon).

## `rail mcp`

Serves Rail's tools to an AI agent over MCP on stdin and stdout. See [MCP](mcp.md).
