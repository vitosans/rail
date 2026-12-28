use std::ffi::OsString;

use clap::{Parser, Subcommand, ValueEnum};
use rail_core::config::model::TlsMode;

mod search_args;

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

impl Cli {
    /// Reads a command line (the program's name first). `rail search` takes its flags
    /// anywhere and every other argument as the query (`search_args`).
    pub fn try_from_args<I, T>(args: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString>,
    {
        Self::try_parse_from(search_args::flags_first(args.into_iter().map(Into::into)))
    }

    /// Whether a closed stdout or stderr ends this command quietly (`closed_pipe`): every
    /// command but the daemon itself, which must outlive whoever started it.
    pub fn quits_on_a_closed_pipe(&self) -> bool {
        !matches!(
            self.command,
            Some(Command::Daemon {
                command: DaemonCommand::Run
            })
        )
    }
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
    /// Choose where tokens and passwords are kept, or set an IMAP/SMTP account's password.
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
    /// Search the local store and each account's mailbox on its server (Gmail, Microsoft 365,
    /// IMAP/SMTP): one line per thread. Only `--account`, `--limit` and `-h`/`--help` are
    /// flags, wherever they stand; every other argument is part of the query, also one that
    /// starts with a hyphen (`rail search invoice -has:attachment`). After `--` everything is
    /// the query.
    Search {
        /// What to look for (Gmail's search syntax for Gmail accounts; from:, subject:, to:,
        /// body: and words for Microsoft 365; the words as one phrase in the Inbox for IMAP/SMTP).
        #[arg(required = true, num_args = 1..)]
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
    /// Keep tokens and passwords in the OS keyring, a private file or 1Password, moving every
    /// account's there. Shows what changes and asks first, so it runs only on an interactive
    /// terminal.
    Set(SecretsSetArgs),
    /// Set or update the stored password of an IMAP/SMTP account.
    Password {
        /// Account name or email address.
        account: String,
        /// Service name: imap or smtp (default: account-level, used for both).
        #[arg(long)]
        service: Option<String>,
    },
}

#[derive(Debug, clap::Args)]
pub struct SecretsSetArgs {
    /// Where tokens and passwords go from now on.
    pub backend: BackendArg,
    /// 1Password only: the vault Rail keeps its items in (needed unless config.toml has one).
    #[arg(long)]
    pub vault: Option<String>,
    /// 1Password only: the account, when several are signed in.
    #[arg(long)]
    pub account: Option<String>,
    /// Change the setting without moving anything; each account then needs `rail account login`
    /// (or `rail secrets password` for IMAP/SMTP).
    #[arg(long)]
    pub no_migrate: bool,
    /// Also delete, from the new store, the tokens and passwords it already holds for your
    /// accounts that the current store does not. Without this such a move is refused.
    #[arg(long, conflicts_with = "no_migrate")]
    pub replace_destination: bool,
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
    Add(Box<AddArgs>),
    /// Log in again to an account already in config.toml and replace its tokens. For an
    /// IMAP/SMTP account: ask for the password, test both servers and store it as the
    /// account's shared password. An account whose mailbox has a password of its own is
    /// refused: change that one with `rail secrets password <ACCOUNT> --service imap`.
    Login {
        /// Account name or email address.
        account: String,
    },
    /// List configured accounts and whether each one's tokens are stored; for an IMAP/SMTP
    /// account, whether a password for its mailbox is (the shared one or the `--service imap`
    /// one; a password for SMTP alone is not looked at).
    List,
    /// Remove an account's config entry and stored tokens and passwords. Its mail stays in the store.
    /// Asks first, so it runs only on an interactive terminal.
    Remove {
        /// Account name or email address.
        account: String,
    },
}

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
    /// IMAP server hostname for imapsmtp accounts.
    #[arg(long)]
    pub imap_host: Option<String>,
    /// IMAP server port for imapsmtp accounts (default: 993, or 143 with a --imap-tls of
    /// starttls, opportunistic or off).
    #[arg(long)]
    pub imap_port: Option<u16>,
    /// How the IMAP connection uses TLS: required (default; implicit TLS on port 993,
    /// STARTTLS on any other), implicit, starttls, opportunistic or off.
    #[arg(long, value_name = "MODE", value_parser = TlsMode::parse)]
    pub imap_tls: Option<TlsMode>,
    /// IMAP username override when different from address.
    #[arg(long)]
    pub imap_user: Option<String>,
    /// SMTP server hostname for imapsmtp accounts.
    #[arg(long)]
    pub smtp_host: Option<String>,
    /// SMTP server port for imapsmtp accounts (default: 465, or 587 with a --smtp-tls of
    /// starttls, opportunistic or off).
    #[arg(long)]
    pub smtp_port: Option<u16>,
    /// How the SMTP connection uses TLS: required (default; implicit TLS on port 465,
    /// STARTTLS on any other), implicit, starttls, opportunistic or off.
    #[arg(long, value_name = "MODE", value_parser = TlsMode::parse)]
    pub smtp_tls: Option<TlsMode>,
    /// SMTP username override when different from address.
    #[arg(long)]
    pub smtp_user: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KindArg {
    Gmail,
    M365,
    #[value(name = "imapsmtp")]
    ImapSmtp,
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;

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

    fn search(args: &[&str]) -> Result<(String, Option<String>, u8), clap::Error> {
        let args = ["rail", "search"].iter().chain(args);
        match Cli::try_from_args(args)?.command {
            Some(Command::Search {
                query,
                account,
                limit,
            }) => Ok((query.join(" "), account, limit)),
            other => panic!("{other:?}"),
        }
    }

    /// What clap refused, or the help it asked to print.
    fn search_error(args: &[&str]) -> ErrorKind {
        search(args).unwrap_err().kind()
    }

    fn found(query: &str, account: Option<&str>, limit: u8) -> (String, Option<String>, u8) {
        (query.to_string(), account.map(str::to_string), limit)
    }

    #[test]
    fn search_flags_work_before_after_and_inside_the_query() {
        let orders: [&[&str]; 4] = [
            &["plain", "text", "--account", "alice", "--limit", "5"],
            &["--account", "alice", "--limit", "5", "plain", "text"],
            &["plain", "--limit", "5", "text", "--account", "alice"],
            &["--limit=5", "plain", "--account=alice", "text"],
        ];
        for args in orders {
            let both = found("plain text", Some("alice"), 5);
            assert_eq!(search(args).unwrap(), both, "{args:?}");
        }
    }

    /// Gmail negates with a hyphen (`-has:attachment`), so only the flags of `rail search`
    /// are flags.
    #[test]
    fn every_other_argument_is_the_query_whatever_it_starts_with() {
        for (args, query) in [
            (
                &["invoice", "-has:attachment"][..],
                "invoice -has:attachment",
            ),
            (&["invoice", "-from:alice"], "invoice -from:alice"),
            (&["-from:alice", "invoice"], "-from:alice invoice"),
            (&["-has:attachment"], "-has:attachment"),
            (&["--draft"], "--draft"),
            (&["-draft", "-x", "-"], "-draft -x -"),
            (
                &["-help", "--helpful", "--help=x", "-hx"],
                "-help --helpful --help=x -hx",
            ),
            (
                &["--limits", "--accounts=x", "-l", "5"],
                "--limits --accounts=x -l 5",
            ),
            (&[""], ""),
        ] {
            assert_eq!(search(args).unwrap(), found(query, None, 20), "{args:?}");
        }
        assert_eq!(
            search(&[
                "invoice",
                "-from:alice",
                "--account",
                "work",
                "-has:attachment"
            ])
            .unwrap(),
            found("invoice -from:alice -has:attachment", Some("work"), 20)
        );
    }

    #[test]
    fn after_two_hyphens_everything_is_the_query() {
        assert_eq!(
            search(&["--", "--account", "alice"]).unwrap(),
            found("--account alice", None, 20)
        );
        assert_eq!(
            search(&[
                "--account",
                "alice",
                "--",
                "-draft",
                "--limit",
                "5",
                "--help",
                "--"
            ])
            .unwrap(),
            found("-draft --limit 5 --help --", Some("alice"), 20)
        );
    }

    #[test]
    fn help_is_asked_for_wherever_the_flag_stands() {
        for args in [
            &["--help"][..],
            &["-h"],
            &["invoice", "--help"],
            &["invoice", "-h", "-has:attachment"],
            &["--limit", "5", "-h"],
        ] {
            assert_eq!(search_error(args), ErrorKind::DisplayHelp, "{args:?}");
        }
    }

    #[test]
    fn a_search_without_a_query_is_a_usage_error() {
        for args in [
            &[][..],
            &["--"],
            &["--account", "alice"],
            &["--limit=5", "--"],
        ] {
            let kind = search_error(args);
            assert_eq!(kind, ErrorKind::MissingRequiredArgument, "{args:?}");
        }
    }

    #[test]
    fn a_flag_without_a_good_value_is_a_usage_error() {
        for args in [
            &["invoice", "--limit"][..],
            &["invoice", "--account"],
            &["--account", "--limit", "5", "invoice"],
            &["--limit", "--", "invoice"],
        ] {
            assert_eq!(search_error(args), ErrorKind::InvalidValue, "{args:?}");
        }
        for args in [
            &["invoice", "--limit", "x"][..],
            &["--limit=x", "invoice"],
            &["--limit=", "invoice"],
            &["invoice", "--limit", "0"],
            &["invoice", "--limit", "101"],
        ] {
            assert_eq!(search_error(args), ErrorKind::ValueValidation, "{args:?}");
        }
    }

    /// As clap does for any option given twice.
    #[test]
    fn a_repeated_flag_is_a_usage_error() {
        for args in [
            &["--account", "a", "invoice", "--account", "b"][..],
            &["invoice", "--limit", "5", "--limit=6"],
        ] {
            assert_eq!(search_error(args), ErrorKind::ArgumentConflict, "{args:?}");
        }
    }

    /// `search_args` names the flags again: this is every flag clap knows for `rail search`.
    #[test]
    fn the_flags_of_search_are_account_limit_and_help() {
        use clap::CommandFactory;
        let mut root = Cli::command();
        root.build();
        let search = root.find_subcommand("search").unwrap();
        let mut flags: Vec<String> = search
            .get_arguments()
            .flat_map(|arg| {
                let long = arg.get_long().map(|long| format!("--{long}"));
                let short = arg.get_short().map(|short| format!("-{short}"));
                long.into_iter().chain(short)
            })
            .collect();
        flags.sort();
        assert_eq!(flags, ["--account", "--help", "--limit", "-h"]);
    }

    #[test]
    fn other_commands_are_read_as_before() {
        let cli = Cli::try_from_args(["rail", "sync", "search", "--no-wait"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Sync { account: Some(account), no_wait: true }) if account == "search"
        ));
        assert!(Cli::try_from_args(["rail"]).unwrap().command.is_none());
    }

    #[test]
    fn the_help_of_search_names_every_provider_and_how_the_query_is_read() {
        use clap::CommandFactory;
        let mut root = Cli::command();
        let help = root
            .find_subcommand_mut("search")
            .unwrap()
            .render_long_help()
            .to_string();
        for needed in [
            "Gmail",
            "Microsoft 365",
            "IMAP/SMTP",
            "`--`",
            "-has:attachment",
            "[OPTIONS] <QUERY>...",
        ] {
            assert!(help.contains(needed), "{needed} is missing: {help}");
        }
    }

    #[test]
    fn only_the_daemon_itself_outlives_a_closed_pipe() {
        let quits = |args: &[&str]| Cli::try_from_args(args).unwrap().quits_on_a_closed_pipe();
        assert!(!quits(&["rail", "daemon", "run"]));
        for args in [
            &["rail"][..],
            &["rail", "doctor"],
            &["rail", "search", "x"],
            &["rail", "daemon", "status"],
        ] {
            assert!(quits(args), "{args:?}");
        }
    }

    #[test]
    fn a_search_limit_is_1_to_100() {
        assert_eq!(
            search_error(&["--limit", "-1", "x"]),
            ErrorKind::UnknownArgument
        );
        for ok in [1, 100] {
            let limit = ok.to_string();
            assert_eq!(
                search(&["--limit", &limit, "x"]).unwrap(),
                found("x", None, ok)
            );
        }
        assert_eq!(search(&["x"]).unwrap(), found("x", None, 20));
    }
}
