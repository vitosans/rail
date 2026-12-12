use std::path::PathBuf;

use clap::{ArgGroup, Parser, Subcommand, ValueEnum};
use rail_core::ops::{MAX_EVENT_DAYS, MAX_UNDO_ROWS, OutboxId};

use crate::cmd::calendar::rsvp::RsvpId;

/// Modern email. Native to your terminal.
#[derive(Debug, Parser)]
#[command(name = "rail", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
    /// Test only: panic inside the alternate screen to check the terminal is restored.
    #[arg(long, hide = true)]
    pub panic_test: bool,
}

/// `rail search`'s default `--limit`: the daemon's.
const DEFAULT_LIMIT: u8 = 20;
/// `rail search`'s largest `--limit`: the daemon's.
const MAX_LIMIT: i64 = 100;

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Add an account with the interactive setup wizard.
    Setup,
    /// Manage accounts.
    Account {
        #[command(subcommand)]
        command: AccountCommand,
    },
    /// Turn an account's calendar on or off.
    Calendar {
        #[command(subcommand)]
        command: CalendarCommand,
    },
    /// Choose where tokens are kept.
    Secrets {
        #[command(subcommand)]
        command: SecretsCommand,
    },
    /// Sync now: wake an account's (or every account's) sync and show progress until it is
    /// caught up. Exits 0 when caught up, 1 if a sync failed, 2 if an account needs a login.
    Sync {
        /// Account name or email address; every account when absent.
        account: Option<String>,
        /// Wake the sync and return at once.
        #[arg(long)]
        no_wait: bool,
    },
    /// Search the local store and each account's mailbox on its server: one line per thread.
    Search {
        /// What to look for (Gmail's search syntax for Gmail accounts; from:, subject:, to:, body: and words for Microsoft 365).
        #[arg(required = true, num_args = 1.., allow_hyphen_values = true)]
        query: Vec<String>,
        /// Only this account (name or address).
        #[arg(long)]
        account: Option<String>,
        /// At most this many threads, 1 to 100.
        #[arg(
            long,
            default_value_t = DEFAULT_LIMIT,
            value_parser = clap::value_parser!(u8).range(1..=MAX_LIMIT)
        )]
        limit: u8,
    },
    /// Check config, store, secrets, accounts, each account's sync and the daemon.
    Doctor,
    /// Serve Rail's tools to an AI coding agent over MCP on stdin and stdout.
    Mcp,
    /// The background daemon that runs every operation. Started on demand, or at login once
    /// `rail daemon install` has run.
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Run the daemon in the foreground (Rail starts it this way when needed).
    Run,
    /// Say whether the daemon is running, and what it is doing.
    Status,
    /// Ask the daemon to exit once running saves finish.
    Stop,
    /// Start the daemon at login: write and enable a systemd user unit (Linux) or a launchd
    /// agent (macOS) that runs this binary. Stops a daemon already running first.
    Install,
    /// Stop, disable and remove the login unit.
    Uninstall,
}

#[derive(Debug, Subcommand)]
pub enum SecretsCommand {
    /// Keep tokens in the OS keyring, a private file or 1Password, moving every account's
    /// tokens there. Shows what changes and asks first, so it runs only on an interactive
    /// terminal.
    Set(SecretsSetArgs),
}

#[derive(Debug, clap::Args)]
pub struct SecretsSetArgs {
    /// Where tokens go from now on.
    pub backend: BackendArg,
    /// 1Password only: the vault Rail keeps its items in (needed unless config.toml has one).
    #[arg(long)]
    pub vault: Option<String>,
    /// 1Password only: the account, when several are signed in.
    #[arg(long)]
    pub account: Option<String>,
    /// Change the setting without moving tokens; each account then needs `rail account login`.
    #[arg(long)]
    pub no_migrate: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BackendArg {
    Keyring,
    File,
    #[value(name = "1password")]
    OnePassword,
}

#[derive(Debug, Subcommand)]
pub enum AccountCommand {
    /// Add an account. With no arguments, or only a provider, the setup wizard opens.
    Add(AddArgs),
    /// Log in again to an account already in config.toml and replace its tokens.
    Login {
        /// Account name or email address.
        account: String,
    },
    /// List configured accounts and whether tokens are stored.
    List,
    /// Remove an account's config entry and stored tokens. Its mail stays in the store.
    /// Asks first, so it runs only on an interactive terminal.
    Remove {
        /// Account name or email address.
        account: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum CalendarCommand {
    /// Sign in to the account again with the calendar permissions added, then turn its
    /// calendar on. Nothing changes if the sign-in or the first read of its calendars fails.
    Enable {
        /// Account name or email address.
        account: String,
    },
    /// Turn the account's calendar off and delete its stored calendars and events. Its
    /// tokens and your notes stay.
    Disable {
        /// Account name or email address.
        account: String,
    },
    /// List the calendars of each account with its calendar on, and when each last synced.
    List {
        /// Only this account (name or address).
        #[arg(long)]
        account: Option<String>,
    },
    /// Print the events of the coming days, day by day, in the system's time zone.
    Agenda {
        /// The first day, YYYY-MM-DD (default: today).
        #[arg(long)]
        from: Option<jiff::civil::Date>,
        /// How many days, 1 to 60.
        #[arg(
            long,
            default_value_t = DEFAULT_AGENDA_DAYS,
            value_parser = clap::value_parser!(u8).range(1..=MAX_AGENDA_DAYS)
        )]
        days: u8,
        /// Only this account (name or address).
        #[arg(long)]
        account: Option<String>,
    },
    /// Print one event: when and where, the organizer, the attendees and the description.
    Show {
        /// The event's number, the `#` one `rail calendar agenda` prints.
        id: i64,
    },
    /// Add an event: from a file, or else written in your editor.
    New {
        /// The calendar, `3` or `#3` as `rail calendar list` prints it; needed when more than
        /// one calendar takes new events.
        #[arg(long, value_parser = crate::cmd::calendar::write::parse_calendar)]
        calendar: Option<i64>,
        /// Read the event from this file, or from standard input with `-`.
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Change an event you organize in your editor, or open a failed change, or a new event
    /// still waiting, again.
    Edit {
        /// The event's number, the `#` one `rail calendar agenda` prints.
        #[arg(required_unless_present = "change")]
        id: Option<i64>,
        /// Change every occurrence of the event's series.
        #[arg(long)]
        series: bool,
        /// The change's row, `r12` or `12`, as `rail calendar queue` prints it.
        #[arg(
            long,
            value_parser = crate::cmd::calendar::queue::parse_row,
            allow_negative_numbers = true,
            conflicts_with_all = ["id", "series"]
        )]
        change: Option<OutboxId>,
    },
    /// Delete an event you organize, after asking.
    Delete {
        /// The event's number, the `#` one `rail calendar agenda` prints.
        id: i64,
        /// Delete every occurrence of the event's series.
        #[arg(long)]
        series: bool,
    },
    /// List the calendar changes waiting to be sent, oldest first, each with its row (`r12`)
    /// and its state.
    Queue {
        /// Only this account (name or address).
        #[arg(long)]
        account: Option<String>,
    },
    /// Take back changes not sent yet; one being sent, or sent, is too late.
    Undo {
        /// The changes' rows, `r12` or `12`, as `rail calendar queue` prints them.
        #[arg(required = true, num_args = 1..=MAX_UNDO_ROWS, allow_negative_numbers = true)]
        rows: Vec<String>,
    },
    /// Send a change that failed again, now.
    Retry {
        /// The change's row, `r12` or `12`, as `rail calendar queue` prints it.
        #[arg(allow_negative_numbers = true)]
        row: String,
    },
    /// List the meeting invitations in mail, newest first, each with its id (`m4812`) for
    /// `rail calendar rsvp`.
    Invitations {
        /// Only this account (name or address).
        #[arg(long)]
        account: Option<String>,
    },
    /// Answer an invitation. The answer is queued and sent at once; `rail calendar undo`
    /// takes it back until it goes out.
    Rsvp {
        /// The event's number (`812`, as `rail calendar agenda` prints it), or the invitation's
        /// id (`m4812`, as `rail calendar invitations` prints it).
        #[arg(value_parser = crate::cmd::calendar::rsvp::parse_id, allow_negative_numbers = true)]
        id: RsvpId,
        answer: RsvpArg,
        /// Answer every occurrence of the event's series.
        #[arg(long)]
        series: bool,
        /// A note to the organizer: one line of at most 500 characters.
        #[arg(long)]
        note: Option<String>,
    },
    /// Edit, set, remove or print your private note for a day or an event; it is never sent.
    #[command(group(ArgGroup::new("how").args(["file", "remove", "print"]).multiple(false)))]
    Note {
        /// A day (`2026-12-02`, `today`), an event's `#` number (`812`), or a kept note (`k5`).
        when: String,
        /// Set the note from this file, or from standard input with `-`, without asking.
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
        /// Remove the note, after asking.
        #[arg(long)]
        remove: bool,
        /// Print the note.
        #[arg(long)]
        print: bool,
    },
    /// List your notes of a span of days, kept notes included.
    Notes {
        /// The first day (default: 30 days ago): a date such as 2026-12-02, or a word such as
        /// today or fri.
        #[arg(long)]
        from: Option<String>,
        /// How many days, 1 to 400.
        #[arg(
            long,
            default_value_t = DEFAULT_NOTES_DAYS,
            value_parser = clap::value_parser!(u16).range(1..=i64::from(MAX_EVENT_DAYS))
        )]
        days: u16,
    },
}

/// The answers `rail calendar rsvp` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum RsvpArg {
    Accept,
    Tentative,
    Decline,
}

/// `rail calendar agenda`'s default `--days`.
const DEFAULT_AGENDA_DAYS: u8 = 7;
/// `rail calendar agenda`'s largest `--days`.
const MAX_AGENDA_DAYS: i64 = 60;
/// `rail calendar notes`'s default `--days`.
const DEFAULT_NOTES_DAYS: u16 = 60;

/// The flag form needs a provider, `--address` and `--client-id`; every other flag needs
/// `--address`. Without `--address` the wizard opens. The combinations are checked in
/// `cmd::account::new_account_from_args`.
#[derive(Debug, clap::Args)]
pub struct AddArgs {
    /// Provider. Alone, it opens the setup wizard for that provider.
    pub kind: Option<KindArg>,
    /// Email address of the account.
    #[arg(long)]
    pub address: Option<String>,
    /// OAuth client id from Google Cloud or Azure.
    #[arg(long)]
    pub client_id: Option<String>,
    /// OAuth client secret (Google desktop clients have one; Azure public clients do not).
    #[arg(long)]
    pub client_secret: Option<String>,
    /// Microsoft tenant (default: common).
    #[arg(long)]
    pub tenant: Option<String>,
    /// Short name used in the UI and config (default: derived from the address).
    #[arg(long)]
    pub name: Option<String>,
    /// Account colour in the UI.
    #[arg(long)]
    pub color: Option<String>,
    /// Store the client secret given in --client-secret in 1Password (the `[onepassword]`
    /// vault) and write an op:// reference into config.toml instead of the value.
    #[arg(long)]
    pub store_secret_in_1password: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum KindArg {
    Gmail,
    M365,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The search limits here are the daemon's.
    #[test]
    fn the_search_limits_match_the_daemon() {
        assert_eq!(
            usize::from(DEFAULT_LIMIT),
            rail_core::ops::DEFAULT_SEARCH_LIMIT
        );
        assert_eq!(
            usize::try_from(MAX_LIMIT).unwrap(),
            rail_core::ops::MAX_SEARCH_LIMIT
        );
    }

    #[test]
    fn a_search_limit_is_1_to_100() {
        let parse = |limit: &str| Cli::try_parse_from(["rail", "search", "--limit", limit, "x"]);
        assert!(parse("0").is_err());
        assert!(parse("101").is_err());
        assert!(parse("-1").is_err());
        for ok in ["1", "100"] {
            match parse(ok).unwrap().command {
                Some(Command::Search { limit, .. }) => assert_eq!(limit.to_string(), ok),
                other => panic!("{other:?}"),
            }
        }
        match Cli::try_parse_from(["rail", "search", "x"])
            .unwrap()
            .command
        {
            Some(Command::Search { limit, .. }) => assert_eq!(limit, 20),
            other => panic!("{other:?}"),
        }
    }

    fn agenda(args: &[&str]) -> Result<(Option<jiff::civil::Date>, u8), clap::Error> {
        let parsed = Cli::try_parse_from(["rail", "calendar", "agenda"].iter().chain(args))?;
        match parsed.command {
            Some(Command::Calendar {
                command: CalendarCommand::Agenda { from, days, .. },
            }) => Ok((from, days)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_agenda_runs_1_to_60_days_and_7_by_default() {
        assert!(agenda(&["--days", "0"]).is_err());
        assert!(agenda(&["--days", "61"]).is_err());
        assert_eq!(agenda(&["--days", "1"]).unwrap().1, 1);
        assert_eq!(agenda(&["--days", "60"]).unwrap().1, 60);
        assert_eq!(agenda(&[]).unwrap(), (None, 7));
    }

    #[test]
    fn an_agenda_starts_on_a_date_written_yyyy_mm_dd() {
        let from = agenda(&["--from", "2026-11-30"]).unwrap().0;
        assert_eq!(from, Some(jiff::civil::date(2026, 11, 30)));
        assert!(agenda(&["--from", "30/11/2026"]).is_err());
    }

    fn notes_days(args: &[&str]) -> Result<(Option<String>, u16), clap::Error> {
        let parsed = Cli::try_parse_from(["rail", "calendar", "notes"].iter().chain(args))?;
        match parsed.command {
            Some(Command::Calendar {
                command: CalendarCommand::Notes { from, days },
            }) => Ok((from, days)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn notes_run_1_to_400_days_and_60_by_default() {
        assert!(notes_days(&["--days", "0"]).is_err());
        assert!(notes_days(&["--days", "401"]).is_err());
        assert_eq!(notes_days(&["--days", "400"]).unwrap().1, 400);
        assert_eq!(notes_days(&[]).unwrap(), (None, 60));
    }

    #[test]
    fn show_takes_an_event_id() {
        let parsed = Cli::try_parse_from(["rail", "calendar", "show", "812"]).unwrap();
        match parsed.command {
            Some(Command::Calendar {
                command: CalendarCommand::Show { id },
            }) => assert_eq!(id, 812),
            other => panic!("{other:?}"),
        }
        assert!(Cli::try_parse_from(["rail", "calendar", "show", "x"]).is_err());
    }

    fn rsvp_of(args: &[&str]) -> (RsvpId, RsvpArg, bool, Option<String>) {
        let parsed = Cli::try_parse_from([&["rail", "calendar", "rsvp"], args].concat()).unwrap();
        match parsed.command {
            Some(Command::Calendar {
                command:
                    CalendarCommand::Rsvp {
                        id,
                        answer,
                        series,
                        note,
                    },
            }) => (id, answer, series, note),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rsvp_takes_an_event_id_one_of_three_answers_and_the_series_and_note_flags() {
        assert_eq!(
            rsvp_of(&["812", "accept"]),
            (RsvpId::Event(812), RsvpArg::Accept, false, None)
        );
        assert_eq!(
            rsvp_of(&["812", "tentative", "--series"]),
            (RsvpId::Event(812), RsvpArg::Tentative, true, None)
        );
        let late = Some("running late".to_string());
        assert_eq!(
            rsvp_of(&["812", "decline", "--note", "running late"]),
            (RsvpId::Event(812), RsvpArg::Decline, false, late)
        );
    }

    /// A malformed id is a usage error, which exits 2, with the id's two forms.
    #[test]
    fn rsvp_takes_an_invitation_id_and_refuses_a_malformed_one_as_misuse() {
        let ids = [&["#812", "accept"], &["m4812", "accept"]].map(|args| rsvp_of(args).0);
        let refused = Cli::try_parse_from(["rail", "calendar", "rsvp", "m48x", "accept"]);

        assert_eq!(ids, [RsvpId::Event(812), RsvpId::Invitation(4812)]);
        let refused = refused.unwrap_err();
        assert_eq!(refused.exit_code(), 2);
        assert!(refused.to_string().contains("such as m4812"), "{refused}");
    }

    #[test]
    fn rsvp_reads_a_negative_number_as_an_id_and_refuses_it_in_the_ids_words() {
        let refused = Cli::try_parse_from(["rail", "calendar", "rsvp", "-812", "accept"]);

        let refused = refused.unwrap_err();
        assert_eq!(refused.exit_code(), 2);
        assert!(refused.to_string().contains("such as m4812"), "{refused}");
    }

    #[test]
    fn rsvp_refuses_a_fourth_answer_and_names_the_three() {
        let refused =
            Cli::try_parse_from(["rail", "calendar", "rsvp", "812", "maybe"]).unwrap_err();

        assert_eq!(refused.kind(), clap::error::ErrorKind::InvalidValue);
        let words = refused.to_string();
        for answer in ["accept", "tentative", "decline"] {
            assert!(words.contains(answer), "{words}");
        }
        assert!(Cli::try_parse_from(["rail", "calendar", "rsvp", "812"]).is_err());
        assert!(Cli::try_parse_from(["rail", "calendar", "rsvp", "x", "accept"]).is_err());
    }

    fn note_of(args: &[&str]) -> Result<(String, Option<PathBuf>), clap::error::ErrorKind> {
        let parsed = Cli::try_parse_from([&["rail", "calendar", "note"], args].concat());
        match parsed.map_err(|error| error.kind())?.command {
            Some(Command::Calendar {
                command: CalendarCommand::Note { when, file, .. },
            }) => Ok((when, file)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn note_reads_standard_input_from_file_dash() {
        let piped = note_of(&["today", "--file", "-"]);
        assert_eq!(piped, Ok(("today".into(), Some("-".into()))));
    }

    #[test]
    fn note_refuses_two_of_its_flags_together() {
        let conflict = Some(clap::error::ErrorKind::ArgumentConflict);
        for pair in ["--remove --print", "--file=- --print", "--file=a --remove"] {
            let args: Vec<_> = ["812"].into_iter().chain(pair.split(' ')).collect();
            assert_eq!(note_of(&args).err(), conflict, "{pair}");
        }
    }
}
