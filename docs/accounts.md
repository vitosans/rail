# Account setup

How to register an OAuth app with Google or Microsoft, configure an IMAP/SMTP account,
add the account to Rail, and provider differences.

- [Before you start](#before-you-start)
- [The setup wizard](#the-setup-wizard)
- [Gmail / Google Workspace](#gmail--google-workspace)
- [Microsoft 365 / Outlook](#microsoft-365--outlook)
- [Work or school accounts and admin consent](#work-or-school-accounts-and-admin-consent)
- [Microsoft 365 mail](#microsoft-365-mail)
- [IMAP / SMTP](#imap--smtp)
- [Presets for your organisation](#presets-for-your-organisation)

## Before you start

Rail ships no OAuth client of its own. You register one per provider once (or use a preset from
your organisation), then log in. The wizard walks you through the same steps shown here.

An AI agent connected over MCP can also do this for you; see [MCP](mcp.md).

## The setup wizard

`rail setup` opens the setup wizard. Running `rail` with no config does the same.

1. Choose a preset your organisation gave you, or set up your own app.
2. For your own app, the wizard shows the portal steps from this page and opens the portal
   with `o`.
3. It asks for the values the portal gave you.
4. It logs you in through the browser.
5. On the first run only (no account configured yet), it asks which keys to use: Rail's own,
   or a preset such as `vim` or `gmail` (see [Key presets](keys.md#key-presets)). Choosing
   `rail` writes nothing; any other choice saves `keymap` under `[general]`. `:keymap` changes
   it later.

The wizard needs an interactive terminal. In scripts, use
[`rail account add` with flags](commands.md).

### Wizard keys

| Key | Action |
|---|---|
| `↑` / `↓` | Move within a list. |
| `Tab` / `Shift-Tab` | Change focus between fields. |
| `Enter` | Choose or continue. |
| `Space` | Tick or untick the checkbox. |
| `Esc` | Go back one step. |
| `F1` | Open the provider portal, or the preset's help link. |
| `o` | On the Instructions step, open the provider portal in your browser. |
| `r` | Retry when an error is shown. |
| `c` | Copy the admin-consent URL shown with an error, or the login URL on the Login step (OSC 52; some terminals ignore it, so select the URL on screen if nothing was copied). |
| `q` | Quit, except while typing in a text field. |
| `Ctrl-C` | Quit from anywhere. While an account is being saved, it waits for the save to finish. |

These are the wizard's default keys, the `wizard.*` actions in the
[action table](keys.md#every-action); each can be changed.

### How the wizard exits

| Situation | Result |
|---|---|
| At least one account was saved | Exits 0. |
| No account was saved | Exits 1 with `setup cancelled; nothing was saved`. |
| You quit while the browser login is pending | That login is cancelled. |
| You quit while an account's save had already started | The save is always finished, never left half-written; Rail says so and exits 0. |
| You quit after an admin-consent error | Rail prints the admin-consent URL once the terminal is back, so you can forward it to an administrator. |
| stdout is not a terminal | Every way of opening the wizard prints a hint and exits 2. |

### Checking the signed-in mailbox

After a browser login, Rail verifies that the signed-in mailbox matches the account's address
before saving credentials or adding the account. Selecting a different mailbox fails the login
and preserves existing credentials.

- Address comparisons ignore case.
- **Gmail:** use the primary mailbox address. Consumer Gmail dot, plus-tag and `googlemail.com`
  variants also match. Google Workspace custom aliases require the primary address.
- **Microsoft 365:** also accepts the signed-in user's principal name and SMTP aliases returned
  by Graph.

Verification uses the existing OAuth permissions. If the profile cannot be read, finish the login
again once the error is resolved.

## Gmail / Google Workspace

Do these in the browser as the Google account that will own the client. If the browser is
signed in to several Google accounts, check the account picker on every page (or add
`&authuser=you@example.com` to the URL). A "You need additional access" page for your own
project means the page opened as another account.

1. In Google Cloud Console create a project and enable the **Gmail API**. A Google account that
   has never used Google Cloud must accept the terms of service in the console first; no
   billing account is needed.
2. **Google Auth Platform**: Get started, then your app name and address, audience **External**,
   and your address as contact.
   - **Branding**: Google publishes the app only with a **homepage URL** and a **privacy policy
     URL**, with each URL's domain under **Authorized domains**. Your project's repository or
     personal site will do.
   - **Leave the logo out.** An app with a logo needs Google's verification before it can go to
     production.
   - **Audience**: **Publish app**. The status must be **"In production"**, even unverified. An
     app left in "Testing" has its refresh tokens expire after 7 days, and Rail will keep asking
     you to log in.
3. **Clients**: create an OAuth client of type **Desktop app**, then click **Download JSON** in
   the dialog that follows. Google shows the secret only there and never again. A desktop-app
   secret is not actually secret; keeping it in `config.toml` is fine, or keep it in
   [1Password](configuration.md#tokens-in-1password).
4. Log in with `rail setup`, or:

   ```sh
   rail account add gmail --address you@example.com \
     --client-id XXXX.apps.googleusercontent.com --client-secret GOCSPX-...
   ```

   A browser opens for consent. Google warns that your own app is unverified; continue. Rail
   opens the default browser: if that is signed in to another account or browser profile, open
   the login URL Rail prints where you are signed in as the new address.

Once the account works, the downloaded JSON file is no longer needed. Delete it, or keep it in
your password manager.

<!-- guide:google v2 -->
### The same steps with `gcloud`

`gcloud` can create the project and enable the API, but it cannot set up the consent screen or
create a desktop OAuth client, so steps 2 and 3 stay in the browser.

Check which account `gcloud auth login` leaves active: the project belongs to it. To keep a work
account's `gcloud` setup as it is, use a separate configuration:
`gcloud config configurations create rail --no-activate`, then run each command below with
`CLOUDSDK_ACTIVE_CONFIG_NAME=rail` in front.

Pick a project id: 6 to 30 characters, lowercase letters, digits and hyphens, starting with a
letter and not ending with a hyphen.

```sh
gcloud auth login
gcloud projects create <project-id>
gcloud config set project <project-id>
gcloud services enable gmail.googleapis.com
```

If `gcloud projects create` fails with a `TOS` precondition, the account has not accepted the
Google Cloud terms: open `https://console.cloud.google.com/?authuser=<address>`, accept, and run
it again.

Then, in the browser, as the account that owns the project:

- the Google Auth Platform at `https://console.cloud.google.com/auth/overview?project=<project-id>&authuser=<address>`:
  step 2 above, ending with **Publish app** ("In production");
- a new client at `https://console.cloud.google.com/auth/clients/create?project=<project-id>&authuser=<address>`:
  Desktop app, Create, and **Download JSON** before closing the dialog.

An AI agent connected over MCP can walk you through exactly these steps (see
[Using Rail from an AI agent](mcp.md)).

## Microsoft 365 / Outlook

1. In Azure Portal, **App registrations** > New.
   - Supported account types: pick what matches your mailbox (work/school, personal, or both).
   - Redirect URI: platform **Mobile and desktop applications**, value `http://127.0.0.1`. Rail
     listens on `http://127.0.0.1:<random port>`, and Azure matches any port for a loopback
     redirect.
   - If the portal refuses an `http://127.0.0.1` URI, add it by editing the app's **Manifest**
     (`replyUrlsWithType`) instead.
2. Under **Authentication**, set "Allow public client flows" to **Yes**. Rail is a desktop app and
   holds no client secret; without this Microsoft answers `AADSTS7000218`.
3. **API permissions**: Microsoft Graph delegated `Mail.ReadWrite`, `Mail.Send`, `User.Read`,
   `offline_access`.
4. Log in with `rail setup`, or:

   ```sh
   rail account add m365 --address you@example.com --client-id <application-id>
   ```

   The client ID is the **Application (client) ID** on the registration's **Overview** page, not
   the *Object ID*.

   For a single-tenant app ("Accounts in this organizational directory only") also pass
   `--tenant <tenant-id-or-domain>` (or fill in the wizard's *Tenant* field): Microsoft refuses
   the default `common` endpoint for single-tenant apps. Add `--tenant` too if your organisation
   restricts `common`.

<!-- guide:microsoft v2 -->
### The same steps with `az`

The Azure CLI can do the whole registration of an app for work or school accounts (single or
multiple organisations). Personal Microsoft accounts use the portal steps above.

| Placeholder | Value |
|---|---|
| `<tenant>` | The tenant id or a domain the tenant owns. |
| `<audience>` | `AzureADMyOrg` (one organisation) or `AzureADMultipleOrgs`. |

```sh
az version
az login --tenant <tenant>
az account show --query tenantId --output tsv
az ad app create --display-name Rail --sign-in-audience <audience> --public-client-redirect-uris http://127.0.0.1 --is-fallback-public-client true --query appId --output tsv
az ad sp show --id 00000003-0000-0000-c000-000000000000 --query "oauth2PermissionScopes[?value=='Mail.ReadWrite' || value=='Mail.Send' || value=='User.Read' || value=='offline_access'].{value:value, id:id}" --output table
az ad app permission add --id <app-id> --api 00000003-0000-0000-c000-000000000000 --api-permissions <mail-readwrite-id>=Scope <mail-send-id>=Scope <user-read-id>=Scope <offline-access-id>=Scope
```

- `az ad app create` prints the Application (client) ID; use it as `<app-id>` and as
  `--client-id`.
- `az ad sp show` lists the ids of the four Microsoft Graph permissions for
  `az ad app permission add`.

An administrator can then approve Rail for the whole organisation:

```sh
az ad sp create --id <app-id>
az ad app permission admin-consent --id <app-id>
```

Approval needs the app's identity in the tenant. An "already exists" error from the first command
means it is done. If the second command reports that the permissions or the service principal are
not found, wait a minute and run it again, because directory changes take a moment to propagate.

## Work or school accounts and admin consent

### Single or multi-tenant

- "Accounts in this organizational directory only" (single tenant) is right for one
  organisation; log in through its tenant ID or domain.
- Choose "Accounts in any organizational directory" only when several organisations share one
  registration. Then `common` works, but each organisation still has to consent.

### Finding the tenant ID

In Azure Portal open **Microsoft Entra ID** > **Overview** and copy the *Tenant ID*, or copy the
*Directory (tenant) ID* from your app registration's **Overview**.

A domain the tenant owns (`contoso.onmicrosoft.com`, or a verified domain such as `contoso.com`)
works in the same places.

### Admin consent

Many organisations stop users from approving apps themselves. An administrator approves Rail once
for everyone, in any of three ways:

| Where | How |
|---|---|
| From the wizard | On the Details step tick **I am an administrator of this tenant**. Rail opens Microsoft's admin-consent page for your tenant, waits for the redirect to `http://127.0.0.1`, and confirms, then continues with your own login. The tenant must be a concrete tenant ID or domain, not `common`; the wizard asks for it if needed. |
| From the portal | Open the app's **API permissions** and choose **Grant admin consent for &lt;organisation&gt;**. |
| During a normal login | An administrator who logs in is shown Microsoft's consent page with a **Consent on behalf of your organization** checkbox; ticking it grants consent for everyone. |

If you are not an administrator and your login fails with `AADSTS65001` or `AADSTS90094`, the
wizard shows the exact admin-consent URL:

1. Press `c` to copy it.
2. Send it to an administrator.
3. Press `r` to retry once they have approved.

Tenant policies (Conditional Access, app assignment, MFA) can still intervene after consent; see
[Microsoft sign-in errors](troubleshooting.md#microsoft-sign-in-errors).

## Microsoft 365 mail

What a Microsoft 365 account does today. It syncs, reads, acts on threads and writes mail over
Microsoft Graph.

### At a glance

| | Gmail | Microsoft 365 |
|---|---|---|
| A thread is | a Gmail thread | an Outlook conversation |
| A star is | a Gmail star | Outlook's flag |
| `l` | Labels | Answers `Outlook uses folders, not labels: press m to move.` |
| `m` | Adds a label and archives | Moves to Inbox, Archive, Junk Email or one of your folders |
| `e` | Archives | Moves Inbox messages to Archive |
| `d` | Trash (kept 30 days) | Deleted Items |
| Search | Gmail's search syntax | `from:`, `subject:`, `to:`, `body:` and plain words; at most 1,000 results from the server |
| Drafts | Gmail's Drafts | Outlook's Drafts |
| Message size | 25 MiB, 50 files | The same |

### Folders

- Every mail folder is synced, nested ones as `Parent/Child` (a `/` in a folder's own name shows
  as `∕`).
- Inbox, Sent Items, Drafts, Archive, Deleted Items and Junk Email are the account's system
  folders in the sidebar, under those names, and fill `Sent` and `Trash` under UNIFIED.
- Every other folder is under `More folders`, nested ones as a tree.
- Search folders and Conversation History, RSS Feeds, RSS Subscriptions and Sync Issues are left
  out. Those last four are matched by their English names, so a mailbox in another language may
  show them.

### Sync

- **The first sync** shows `⟳` and a running count with no total, because Microsoft gives no
  cheap one. It reads folder by folder, the inbox first. New mail then arrives within one
  `poll_interval`.
- **History.** With `history_days` set, Microsoft returns at most 5,000 messages per folder; mail
  in a folder beyond that is not synced. Raising `history_days` reads every folder again.
- **Full reads.** When Microsoft forgets a folder's place (after a long time offline), or a folder
  is deleted, the account reads every folder again and removes what is gone. The exception: while
  a folder's subfolders cannot be listed or a folder is given up on, nothing is removed until a
  later full read (see `a folder cannot be synced` in [Troubleshooting](troubleshooting.md)).

### Search

`from:`, `subject:`, `to:`, `body:` and plain words work; Gmail's `label:`, `is:` and `has:` do
not. A search returns at most 1,000 results from the server.

### Reading and attachments

- A OneDrive or SharePoint link attachment is listed. When Rail is asked for its bytes it says
  `This attachment is a link (OneDrive or SharePoint); open the message in Outlook on the web to reach it.`
- A message whose attachments are all inline lists none.
- When Microsoft refuses a message's attachment list, Rail keeps the list it already had rather
  than losing it, and does not ask again.
- For mail stored before 0.4.0 that kept list can be out of date: it may show an inline picture
  or an attached message as an ordinary file. Forwarding that message, or attaching it as the
  original, may then try to send that part as a file.
- Microsoft rarely refuses the same list for good, and opening a picture that is missing fetches
  the message's body again, which corrects the list whenever Microsoft gives it. If a forward of
  such a message goes wrong, forward it from Outlook on the web.
- **Marking read.** Opening an unread thread marks its unread messages read in Outlook; `u` marks
  them read, or the newest message unread.

### Acting on threads

- `e` archives to Outlook's Archive folder. A mailbox with no Archive folder says
  `This mailbox has no Archive folder; press m to move.`
- `d` moves to Deleted Items.
- `m` moves to Inbox, Archive, Junk Email or one of your folders.
- `s` flags the newest message (or clears every flag).
- Each has `z` to undo. Your own messages in Sent Items and Drafts stay where they are.
- **Folders, not labels.** `l` answers `Outlook uses folders, not labels: press m to move.`
  Outlook categories are not used.

See [Doing things to mail](actions.md#microsoft-365) for the details.

### Writing

- `c`, `r`, `R` and `f` write as on Gmail, and `y` sends with the ten second `z` undo.
- Rail writes each message as an Outlook draft. A reply, reply to everyone or forward is made on
  the original message, so it joins the Outlook conversation and others see it threaded. Rail
  then sets its subject, text, recipients and `Message-ID`.
- The text goes as plain text. `y` sends that draft, and the sent copy arrives in Sent Items with
  the next sync.
- An original still in Deleted Items keeps the threading. A reply or forward whose original is
  gone from Outlook for good (Deleted Items emptied) goes out as a new message, outside the
  conversation.

### Drafts

- `s` saves the draft to Outlook's Drafts (`saved to Microsoft 365 · z undoes`). Later saves
  update the same Outlook draft, and one deleted in Outlook is made again in Drafts (the deleted
  copy stays in Deleted Items).
- Sending a saved draft sends that very draft, so none is left in Drafts.
- Opening a draft written in Outlook fetches its current body and attachment listing, even when
  Rail has cached them; a failed fetch stops the import. Once imported, the local draft keeps your
  edits when reopened.
- `d` on it deletes it in Outlook (it goes to Deleted Items).
- **An extra copy can stay in Outlook's Drafts:**
  - when Outlook made a reply, reply to everyone or forward draft but its answer was lost on the
    way back (a timeout, say) or could not be read, Rail makes another on the retry;
  - when a save made the Outlook draft but then failed for good (a permanent attachment error,
    say), discarding the draft in Rail leaves that copy.

  Delete the extra one in Outlook's Drafts.

### Attachments when writing

- At most 50 files and 25 MiB in all, as on Gmail
  (`the message is … MiB, larger than Microsoft 365's 25 MiB limit`).
- A file of 3 MiB or more goes up in 3.75 MiB pieces, and a failed upload is tried again later.
- A forward keeps the original's attachments in Outlook without downloading them; remove one in
  the review and it goes from the draft too.
- Rail matches its attachments to the draft's by name and the size Outlook lists for them, so a
  save or send uploads only a file that is new or has changed since (other bytes, or the same
  length written again).
- Rail writes the message as plain text, so pictures inside the body of a reply, a forward or an
  imported Outlook draft are dropped from it.
- Attached messages and OneDrive or SharePoint links stay as Outlook has them: Rail does not list
  them for removal and never downloads or uploads them.

### Never sent twice

Before any later attempt (a retry, or a start after the daemon stopped mid-send), Rail asks
Outlook for a sent message with the draft's `Message-ID`, and about the draft it saved, and counts
a sent one as sent.

## IMAP / SMTP

Rail supports generic IMAP and SMTP accounts with standard TLS, such as self-hosted mail servers,
Fastmail, or other standard-compliant providers.

### Setting up an IMAP / SMTP account

Run `rail setup` (or `rail` if no accounts are configured) and choose **Generic IMAP / SMTP**.
The wizard guides you through:

1. **Account Name & Email Address**: short identifier for the account and your email address.
2. **IMAP settings**: hostname (required), port (default 993), TLS mode (`required`,
   `implicit`, `starttls`, `opportunistic` or `off`), username (defaults to your email address), and password.
3. **SMTP settings**: hostname (required), port (default 465), TLS mode, username (defaults to
   your email address), and an optional separate password.
4. Rail tests the IMAP and SMTP connections and credentials immediately. If the test passes with
   a warning (TLS is `off` for a server, so the password and mail travel in clear text), the
   last step shows it on a `Warning` line, as `rail account add imapsmtp` prints it.

Alternatively, add the account with flags from your terminal:

```sh
rail account add imapsmtp --address you@example.com \
  --imap-host imap.example.com --smtp-host smtp.example.com
```

The command prompts for your password securely before validating the connection. Additional
flags include `--imap-port`, `--imap-tls`, `--imap-user`, `--smtp-port`, `--smtp-tls`,
`--smtp-user`, `--name`, and `--color`. `--imap-tls` and `--smtp-tls` take the TLS modes below;
with neither, both servers use `required`.

Before a new account is written, any password still stored for its address (from an account
removed earlier) is deleted, so the new account only ever uses what you typed for it. If the
secret store cannot be reached for that, nothing is added.

The wizard and the command both write the account first and store its password second. If the
password cannot be stored (a locked keyring, for example), the account is taken out of
`config.toml` again and nothing is left half-added: fix the problem and add it again. Should
that clean-up fail too, the error names the command to run, `rail account remove <name>`.

### Storing passwords securely

- Passwords are **never stored in `config.toml`**. Plaintext passwords in `config.toml` are
  refused on load with a line-numbered error.
- Passwords are saved in the configured secret store: OS keyring (default), private file, or
  1Password.
- To set or update a password later:

  ```sh
  rail secrets password <account>
  ```

- If your IMAP and SMTP services use different passwords, specify the service:

  ```sh
  rail secrets password <account> --service imap
  rail secrets password <account> --service smtp
  ```

  Each server gets its own password if one is stored, otherwise the one stored without
  `--service`. The password stored with `--service imap` is never sent to the SMTP server, so an
  account with only that one reads mail but refuses to send until an SMTP password is stored.
- When the IMAP server refuses the login, Rail sends the password once and then stops: the
  account shows as needing a login, and sync waits until you store a new password (above) or run
  `rail account login <account>`. It is not sent again on every poll. A server that says the
  trouble is its own (the response codes `UNAVAILABLE`, `INUSE`, `LIMIT` and `SERVERBUG`) is
  tried again on the next poll instead.

### Mailbox discovery and capabilities

- Rail syncs the **INBOX only** in this version. Other folders are discovered and can be
  targeted by moves, but their mail is not synced.
- Mail deleted or moved out of the INBOX in another mail client leaves Rail on the next sync.
  IMAP keeps no record of removals, so Rail asks the server which of the INBOX messages it
  holds are still there (`UID FETCH <range> (UID)`, at most 1,000 UIDs a command). For the
  ones that answer leaves out it asks a second time, another way (`UID SEARCH UID <uids>`, at
  most 200 a command), and removes only those both answers agree are gone. Each search also
  names one message the first answer listed, and counts only when the server returns exactly
  that message; when the first answer listed nothing, the server must return an explicit
  empty `SEARCH` response.
  - It asks only when the INBOX's message count or next UID differs from the last time
    nothing was missing, so a mailbox nobody touched costs nothing extra. After the daemon
    starts it asks once. A server that does not send the next UID (`UIDNEXT`) is asked on
    every sync, because new mail cannot be told from no change there.
  - With `RUST_LOG=rail_core=debug` each sync leaves one line for it in the log:
    `IMAP removal check: listed` with three counts (`held`, `listed`, `gone`), or
    `IMAP removal check: skipped, mailbox unchanged`. The lines carry counts and the kind of
    mailbox (`inbox`), never a subject, an address, a folder name or a UID.
  - Nothing is removed on an answer Rail cannot trust whole: a refused command, a connection
    that ends, a listing that skips a message, a search the server does not answer, or a
    search that returns anything but the one message it should fails the sync with its
    error, and the next sync asks again. A mailbox the server reset (a new `UIDVALIDITY`, also when it
    changes during the check) is read again from the start instead.
  - A message with an action of yours still waiting in Rail (an archive, a move, a flag
    change) is left until that action has gone through.
  - Mail Rail itself moved out of the INBOX (archived, trashed, moved to a folder) is never
    removed by this check, also on a server that does not tell Rail the message's new place.
  - Only the INBOX is checked. Mail Rail moved to another folder stays in Rail even when
    another client deletes it there.
  - `CONDSTORE` and `QRESYNC` are not used.
- Flag updates cover the newest 500 UIDs on each pass.
- New mail is fetched in UID order. If the server does not return a message Rail asked for,
  Rail stops there and asks again on the next pass; it never moves past a message it has not
  received. The first sync holds to the same rule: a page of older mail is stored only when
  every message listed in it arrived or has been deleted on the server since.
- When the server refuses a search, a fetch or the mailbox listing, Rail reports the refusal
  and never reads it as an empty answer. A refusal the server marks as its own trouble
  (`UNAVAILABLE`, `INUSE`, `LIMIT`, `SERVERBUG`) is tried again later; any other is final.
- Each search, fetch or listing has five minutes from the moment Rail sends it, whatever else
  the server reports meanwhile. Reading a whole message or an attachment gets more: the time
  its size takes at 8 KiB a second, on top of the five minutes. After that, or when the server
  says `BYE`, the read fails and is tried again on a new connection. A move, a copy, a flag
  change and a removal have the same five minutes, and so does opening a mailbox (`SELECT`,
  `EXAMINE`).
- Rail discovers server mailboxes and maps standard roles (`\Sent`, `\Drafts`, `\Trash`, `\Archive`)
  automatically using RFC 6154 special-use attributes.
- You can override the Sent mailbox with `sent_folder = "Sent Items"` in `config.toml`. The
  mailbox it names is then the only Sent folder in the sidebar: the one the server itself marks
  as Sent is listed as an ordinary folder.
- Rail detects server capabilities dynamically:
  - If the server has `MOVE`, Rail uses it. Without `MOVE`, Rail copies and deletes with `UID
    EXPUNGE`, which needs `UIDPLUS`; without both it refuses the move rather than remove mail
    unsafely.
  - Copy-then-delete is two steps, not one. If the copy is made and the original cannot be
    removed, the action fails, Rail keeps track of the copy, and a retry does not copy again.
    Rail then follows the copy and no longer sees the original: it stays in its old mailbox
    on the server, where other mail clients still show it, and Rail does not remove it later
    or show it again. Delete it there with another client if you do not want both.
  - If no answer to the copy comes (the five minutes pass, the connection drops, or the server
    says `BYE`), Rail cannot tell whether the copy was made, so it does not copy again: the
    move fails with `the IMAP server did not confirm the copy, so Rail will not repeat it`
    and is not retried. The copy may be in the destination all the same; the next sync shows
    what is there, and Rail does not remove it. With `MOVE` such a move is tried again, since
    a move that was made finds its mail gone.
  - Rail removes only the originals the server's answer to the copy (`COPYUID`) names. Should
    a server copy part of what was asked, the messages it did not name stay where they were,
    and the move fails with the same error and is not retried. A message the answer leaves
    out because it was already deleted elsewhere is not an error: before removing anything
    Rail asks the server which of the messages it still holds, and the move is whole when
    those are exactly the ones named. If that question fails, Rail removes nothing and the
    move fails with the same error. A `COPYUID` Rail cannot read names none. A server that
    sends no `COPYUID` confirms the whole copy with its `OK`.
  - A move or a copy the server refuses as its own trouble (`UNAVAILABLE`, `INUSE`, `LIMIT`,
    `SERVERBUG`) is tried again later; any other refusal is final.
  - Mail that is already in the mailbox it is moved to is left alone.
  - Saving a draft again replaces the copy in Drafts: Rail removes the old one, then adds the new
    one. Removing one message needs `UIDPLUS`; without it, or when the server refuses, the save
    fails and nothing is added, so saves never pile up copies. The first save needs neither.
    When Rail cannot read back where the server put a draft it just saved, it finds the draft by
    its `Message-ID` the next time you save or discard it. If the server refuses that search, the
    save or discard fails and is reported; the draft is never taken for gone. Only the draft
    whose `Message-ID` is exactly that one is removed; when several drafts carry it (another
    mail client copied the draft), Rail removes none, the save or discard fails, and you delete
    the extra copies in that client. If the server does not return the `Message-ID` header of
    every draft that may be the one, Rail changes nothing and tries again later. A draft that
    may be the one but has two `Message-ID` headers, or other text beside the id, is not
    guessed at: the save or discard fails until you remove or fix it in another mail client.
  - Rail checks for new mail every `poll_interval`. It does not use `IDLE` yet, whether or not
    the server has it.

### Outbox delivery: two-phase send

Outgoing mail is delivered in two phases:
1. Rail submits the message to the SMTP relay.
2. Once the SMTP relay accepts the message, Rail appends a copy to your IMAP Sent folder.

Relay acceptance is recorded in the store before the Sent copy is attempted, so a retry or a
daemon restart never submits the message again. An append failure is logged; the recipient
already has the message.

If the connection breaks, or the server stops answering, once the message is on its way, Rail
cannot know whether it was accepted. It then looks in Sent (which settles it on a server that
files its own copy). If the message is not there, or the mail server does not answer that
lookup within 30 seconds, Rail does not send it again by itself: the send fails with
`the SMTP server did not confirm this message…`, the draft comes back, and you decide after a
look at your Sent folder or a word with the recipient.

Rail retries by itself only after a temporary failure where the message was definitely not
submitted: the server could not be reached, or it answered with a temporary refusal (a 4xx
reply). A server that refuses the message for good (a 5xx reply) fails the send at once, and
the draft comes back. So does a server that offers no login on the connection, as most do
before STARTTLS when `smtp_tls = "off"`: the send fails with *the SMTP server offers no login
on this connection…* and the advice to set `smtp_tls = "required"`. No password is sent.

One gap cannot be closed over SMTP. If Rail stops between the server's acceptance and the write
that records it (a crash, or the power going), nothing says the message went out: it is not in
Sent yet, so the next start submits it again and the recipient gets it twice. The gap is a
single write wide.

Some servers, including Gmail and iCloud, file their own copy of mail submitted over SMTP. On
those set:

```toml
append_to_sent = false
```

Rail then submits the message but does not append a second copy.

### TLS modes

`imap_tls` and `smtp_tls` each take one of five modes:

| Mode | What Rail does |
|---|---|
| `required` (default) | TLS is required and the port says how: TLS from the first byte on IMAP port 993 and SMTP port 465, STARTTLS on any other port. |
| `implicit` | TLS from the first byte, on whatever port is configured. For a server with implicit TLS on a port other than 993 or 465. |
| `starttls` | Connects in clear and upgrades with STARTTLS, on whatever port is configured (993 and 465 too). If the upgrade fails, Rail stops; it never goes on without TLS. |
| `opportunistic` | Behaves like `required`; it only defaults to the STARTTLS ports (143, 587). |
| `off` | No TLS: the password and mail travel in clear text. Meant only for a local test server. |

No password is sent before TLS is up in any mode but `off`. With `off` the password and the
mail travel unencrypted; only the other modes protect them.

When the mode and the port disagree, some errors carry a hint. Rail gives one only when it
has seen what went wrong:

- **IMAP, connection made in clear** (`starttls`, `off`, or `required` on a port other than
  993): if the greeting never comes, or what comes is not an IMAP greeting, the error says
  *the server may use implicit TLS on this port; if it does, set imap_tls = "implicit" for this
  account*. Rail has sent nothing on that connection by then.
- **SMTP, connection made in clear**: no hint. Rail cannot tell whether such a connection
  failed before the greeting or after it, and after it an `off` account may have sent its
  password already. A connection test that times out on a port other than 465 may still be a
  server with implicit TLS; see [Troubleshooting](troubleshooting.md#imap-and-smtp-connections).
- **TLS from the first byte** (`implicit`, or `required` on 993 or 465): if the server answers
  with bytes that are not TLS, such as a clear-text greeting, the error says *the server may
  speak clear text first on this port; if it does, set imap_tls = "starttls" for this account*
  (`smtp_tls` for the SMTP server). A certificate that is expired or not trusted, a refused
  connection and a name that does not resolve get no hint: another TLS mode does not fix them.

A server that says it takes no password without TLS
(`LOGINDISABLED`) is not sent one: the sync, or adding the account, fails with *the IMAP server
refuses passwords on an unencrypted connection; set imap_tls = "required" for this account*.
The account's sync then pauses: Rail does not connect again on later polls or for `rail sync`,
and `rail sync`, `rail doctor` and the status line keep showing the failure. Sync starts again
when the account's entry in `config.toml` changes.
When it is the server that changes (its administrator allows password logins again) and your
configuration was right, Rail does not notice: the pause lasts until you make it try again. Run
`rail secrets password <account>` and give the password again, or change a value in the
account's entry in `config.toml`, or restart the daemon with `rail daemon stop`. See
[Troubleshooting](troubleshooting.md#imap-and-smtp-connections).
A server that does not list its capabilities at all is not sent one either. After STARTTLS Rail
reads the server's capabilities again, as what it listed before TLS no longer counts; a server
that still says `LOGINDISABLED` is not sent the password, and the error says *the IMAP server
takes no password login, even over TLS (LOGINDISABLED)*. A connection with TLS from the first
byte follows the same rule: Rail reads the greeting, asks for the capabilities if the greeting
lists none, and sends no password to a server that says `LOGINDISABLED`.

A server that greets with `PREAUTH` has logged the connection in already, as a user it chose.
Rail does not use such a connection and sends nothing on it: the sync, or adding the account,
fails with *the IMAP server opened the connection already logged in (PREAUTH); Rail does not use
it*.

## Presets for your organisation

An administrator can save every colleague the portal work:

1. Register the app once (as above, with public client flows enabled and admin consent granted).
2. Hand out a preset file that fills in the wizard.

A preset never contains tokens, and Rail never writes preset files.

```toml
name = "Contoso Microsoft 365"       # shown in the wizard's preset list
kind = "m365"                        # or "gmail"
client_id = "00000000-0000-0000-0000-000000000000"
tenant = "contoso.onmicrosoft.com"   # Microsoft only
# client_secret = "GOCSPX-..."       # optional; Gmail desktop clients need it
# help_url = "https://intranet.example.com/rail"   # optional "Need help?" link (F1 in the wizard)
```

`kind` and `client_id` are required; the rest is optional. Unknown keys and wrong types are
rejected with the file's path and line number. Users still enter their own address.

### Publishing a preset

| Where | Notes |
|---|---|
| A file on each machine | `/etc/rail/presets/*.toml`, or a user's `~/.config/rail/presets/*.toml` (`$RAIL_CONFIG_DIR/presets` when that is set). The wizard lists these. |
| The intranet, over `https` | People type the URL on the preset step. Rail refuses plain `http://`, redirects (an intranet URL behind single sign-on fails with "HTTP 302"; use the file instead) and bodies over 64 KiB, and never saves the fetched file. |

A colleague then runs `rail setup`, chooses **Use a preset from my organisation**, picks the preset
(or types its path or URL), enters their address and logs in.
