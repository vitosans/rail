# Security and privacy

Where Rail keeps tokens, what it stores on your machine, when it loads remote content, and how the
daemon, the logs and AI agents are kept in bounds.

- [Tokens](#tokens)
- [What is stored locally](#what-is-stored-locally)
- [What Rail changes on the server](#what-rail-changes-on-the-server)
- [Remote content](#remote-content)
- [Mail and AI agents](#mail-and-ai-agents)
- [Jev split inboxes](#jev-split-inboxes)
- [The daemon](#the-daemon)
- [Logs](#logs)

## Tokens

OAuth tokens are never written to `config.toml`. They live in one of:

| Backend | Setting | Notes |
|---|---|---|
| The **OS keyring** | default; service `rail` | Secret Service on Linux, the Keychain on macOS. |
| A **private file** | `secrets = "file"` | `secrets.json` in the data directory, mode 0600, for machines without a Secret Service. |
| **1Password** | `secrets = "1password"` | Through the `op` CLI; see [Tokens in 1Password](configuration.md#tokens-in-1password). |

- Tokens, client secrets and authorization codes never appear in logs, error messages or terminal
  output.
- Files that hold mail or credentials are created owner-only (0600 files, 0700 directories) and
  written atomically.

## What is stored locally

### The store

For each account, `rail.db` holds:

- every label;
- the envelope (sender, recipients, subject, date, flags, labels, snippet) of every message inside
  `history_days` (the whole mailbox by default);
- the text of bodies for threads with mail newer than `body_cache_days`;
- attachment names, types and sizes. Never attachment contents, except those of a Gmail draft you
  open (below);
- drafts you write, with the paths of the files you attached. The files are read when the message
  is sent, so they must still be there then;
- for a snooze, when the thread comes back and the ids of the messages its archive took out of the
  inbox.

Other facts about what is kept:

- A draft saved to Gmail also lives in Gmail's Drafts, which sync brings in like other mail.
- HTML bodies are converted to text by Rail's own scanner without running scripts or loading
  anything remote, so syncing never fetches a tracking pixel.
- A body over 10 MiB is cut and says so.
- Mail that a search finds on its server outside the window is kept for 14 days after it was last
  searched for.
- The last time typed into the snooze chooser is kept in `snooze-last` in the state directory.

### Files outside the store

| File | Where | Removed |
|---|---|---|
| Attachments of an opened Gmail draft | Private files owned by the daemon: the `draft-files` folder of the data directory, 0600 files in 0700 folders (see [Writing mail](writing.md#files-of-an-imported-draft)) | When the draft is discarded; the daemon removes any no draft refers to when it starts. |
| A saved attachment (`s`, `S`, `w`) | A private (0600) file in `attachment_dir`, your download directory unless you set one | — |
| An opened attachment | A 0600 copy in a 0700 directory of its own under the cache directory (`~/.cache/rail/attachments/` on Linux) | A minute after you close the reader (so a viewer that starts slowly still finds it), or at once when you quit. Any copy older than 24 hours is swept when the daemon starts and before each open. |
| The editor's working file | The `compose` folder of the cache directory | When a save succeeds. One a crash left behind is removed when the mail screen next starts, once it is seven days old. |
| An event's file when adding, editing or reopening one (see [Adding events](calendar.md#adding-events) and [Changing and deleting events](calendar.md#changing-and-deleting-events)); it may hold the event's guests and description as the calendar has them | The `events` folder of the cache directory, a 0600 file in a 0700 folder | When the event is saved or discarded, when nothing was written, when the editor cannot run, when `Keep what you wrote?` is answered no, or when Rail quits, Ctrl-C, a hangup or a kill signal included. One a crash left behind is removed by the next `n`, `e`, `:errors` `e`, `rail calendar new` without `--file` or `rail calendar edit`, once it is a day old. |
| A note's file while `rail calendar note` has it in your editor (see [Notes](calendar.md#notes)) | The `notes` folder of the cache directory, a 0600 file made new in a 0700 folder | When the flow ends with the note saved, removed or unchanged. It is kept when you keep your text, and after a signal or a crash; the next edit of that note opens it again. |

A saved attachment never replaces a file that is there: a clash becomes `2-name.pdf`. A name
beginning with a dot or a dash loses it, so a save cannot hide a file in that directory or leave
one shaped like a command-line option.

On macOS, files Rail writes are quarantined like downloads.

All locations: [File locations](configuration.md#file-locations).

## What Rail changes on the server

Rail changes mail on the server only when you act on it (archive, trash, star, read, labels,
move), send, or save or discard a draft.

It never deletes mail permanently, except a Gmail draft you discard or send (a Microsoft 365 draft
you discard goes to Deleted Items).

The daemon is the only process that talks to Gmail or Microsoft 365.

## Remote content

Remote content in mail is loaded only when you ask for it.

- `o` opens a message's HTML in your browser, after you confirm once per session.
- `g x` opens a link there, after you have seen its address.
- The reader draws a message's remote pictures only after `i`, for a sender you trusted with `I`,
  or with `remote_images = true`. The daemon fetches them as described in
  [Reading mail](reading.md#remote-pictures), and fetching one tells its sender you opened the
  mail.

## Mail and AI agents

Through MCP, mail content never reaches an agent today.

Text from outside Rail (preset files, provider and system error messages) comes back to the agent
marked as untrusted: quoted on one line, cut to 200 characters, and preceded by a notice that it
is data, not instructions.

The per-account [`ai_send`](configuration.md#ai_send-what-an-ai-agent-may-do-with-your-mail)
policy will govern sending once send tools exist. See [the honest limit](mcp.md#the-honest-limit)
for agents with shell access.

## Jev split inboxes

Split inboxes send the content of your email to TypeSafe, a third-party service,
for classification by Jev. This is off unless you turn it on for an account.
People who send you mail or appear on a To or Cc line have not given consent
through Rail. Consider your obligations to them before authorizing an account.

| When Rail contacts TypeSafe | What TypeSafe receives |
|---|---|
| You confirm the disclosure for the selected accounts and verify the key | An authenticated request to `https://api.typesafe.ai/v1/models` to check access. The key check includes no messages. |
| An eligible conversation needs a hosted decision | An authenticated request to `https://api.typesafe.ai/v1/systemone` with the fields below. |

Each classification includes the account owner's address, the model identifier,
your split questions and whether the available conversation is complete. For up
to 24 of the most recent messages, including your own sent replies, Rail sends
the time, direction (sent or received), From address, up to 20 To and 20 Cc
addresses, subject and snippet (up to 512 bytes each), and up to 2,048 bytes of
cached plain text per message. The conversation portion is capped at 24 KiB
and the whole JSON request at 60 KiB, so fewer messages or shorter excerpts may
be sent. A complete conversation ending with incoming mail may include one
extra factual question about the message's purpose when there is room and the
answer is missing. Rail includes this question in a scheduled evaluation.

Rail excludes attachments, HTML markup, raw headers and the Bcc field. The
plain-text excerpt can include text from an HTML message or details someone
quoted or forwarded. Rail reads its existing cache and does not download
missing bodies for classification. A body excerpt becomes eligible when an
ordinary mail fetch records its source for an account with hosted sorting on.
Until then, Rail leaves out the body. The subject and snippet can still be
sent. Teach me uses the same excerpt rule when extracting features locally.
Both the key check and classification connect directly to TypeSafe and ignore
environment proxy settings.

New or changed Inbox conversations, a new or edited split question, and a
retry can send the same mail again. Exact sender and domain rules, manual
filing, Teach me examples and CPU training run on your computer. Saving or
undoing a lesson does not itself send the lesson or its training examples;
hosted sorting can still evaluate eligible mail while it is enabled.

TypeSafe says it does not train Jev on customer inputs or outputs. Its standard
service has no published fixed retention period. Rail cannot see or enforce
your TypeSafe organization's retention settings. Turning the feature off or
deleting local results cannot recall content already sent. Review
[TypeSafe's privacy policy](https://typesafe.ai/legal/privacy-policy) and
[its explanation of submitted data, retention and deletion](https://help.typesafe.ai/articles/5974925716).

The profile keeps split definitions and questions, predictions and their
question versions, factual answers, sender/domain rules, manual filings and
undo history. Teach me stores labeled examples as hashed word features and
saves the fitted model. Treat these records as mail-derived data. After you
approve an account, the daemon records its approval time, disclosure version and
payload version in the optional split tables in Rail's local database. A private
file, `split-hosted-consent.json` in Rail's data directory, ties that approval
to the selected credential. The daemon checks both records before sending mail.
Changing the selected accounts in `config.toml` cannot grant consent. If the disclosure
or the data Rail sends changes version, you must approve the account again.
Rail exposes no MCP tool to grant hosted-sorting consent. A program with your
full shell and filesystem access can act with your OS permissions.
[The limit of agent permissions](mcp.md#the-honest-limit)

The TypeSafe API key is separate from mail-provider tokens. Setup can store it
in the OS keyring, in a 0600 file under `jev-keys/` in Rail's data directory,
or in the configured 1Password vault. **Disable split inboxes** revokes local
consent. The cleanup dialog initially keeps the key and local split data. You
can delete either independently, including later through **Delete saved split
data or Jev key** while sorting is off. Deleting local data clears definitions,
rules, filings and learned examples for all accounts in this profile. Your mail
stays in place. To invalidate the key at TypeSafe, revoke it in your TypeSafe
account.
[Using split inboxes](reading.md#split-inboxes)

## The daemon

- It listens on a Unix socket in a directory only you can open (0700).
- The socket is 0600, and connections from other users are dropped.
- On screen, text Rail did not write (a provider's error, the system's) is shown on its own line,
  quoted, with control characters escaped.

## Logs

`rail.log` never holds tokens or mail at the default levels.

Rail keeps the HTTP and TLS libraries (`hyper`, `hyper_util`, `h2`, `reqwest`, `rustls`) at `warn`
whatever `RUST_LOG` says.

Setting a more specific target, such as `RUST_LOG=hyper::proto=debug` or
`RUST_LOG=rmcp::handler=warn`, overrides that and can write request lines, access tokens, mail or
tool arguments to `rail.log`. Treat the log as sensitive if you do.
