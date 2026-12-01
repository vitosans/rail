# Calendar

Turning an account's calendar on and off. Every account starts with it off, and an account with
the calendar off never asks Google or Microsoft for calendar permissions.

- [Turning it on](#turning-it-on)
  - [Google](#google)
  - [Microsoft](#microsoft)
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
