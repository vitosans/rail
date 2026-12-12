mod browser;
mod cli;
mod cmd;
mod daemon_link;
mod logging;
mod test_hooks;
mod tui;

use std::process::ExitCode;

use clap::Parser;
use cli::{AccountCommand, CalendarCommand, Cli, Command, DaemonCommand, SecretsCommand};
use rail_core::paths::Paths;

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(e) = color_eyre::install() {
        eprintln!("rail: {e}");
        return ExitCode::FAILURE;
    }
    let cli = Cli::parse();
    match run(cli).await {
        Ok(code) => code,
        Err(report) => {
            eprintln!("{report:?}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the command. Returning (rather than exiting) lets the log guard drop
/// and flush before the process ends.
async fn run(cli: Cli) -> color_eyre::Result<ExitCode> {
    if cli.panic_test {
        tui::terminal::panic_test();
    }
    let paths = Paths::from_env()?;
    let mcp = matches!(cli.command, Some(Command::Mcp));
    let _log_guard = logging::init(&paths, mcp);
    match cli.command {
        None => cmd::setup::first_run(&paths).await,
        Some(Command::Setup) => cmd::setup::wizard(&paths, None).await,
        Some(Command::Account { command }) => account(&paths, command).await,
        Some(Command::Calendar { command }) => {
            calendar(&paths, command).await.map(|()| ExitCode::SUCCESS)
        }
        Some(Command::Secrets {
            command: SecretsCommand::Set(args),
        }) => cmd::secrets::set(&paths, &args)
            .await
            .map(|()| ExitCode::SUCCESS),
        Some(Command::Sync { account, no_wait }) => cmd::sync::run(&paths, account, no_wait).await,
        Some(Command::Search {
            query,
            account,
            limit,
        }) => cmd::search::run(&paths, query.join(" "), account, usize::from(limit)).await,
        Some(Command::Doctor) => cmd::doctor::run(&paths).await,
        Some(Command::Mcp) => cmd::mcp::run(&paths).await,
        Some(Command::Daemon { command }) => match command {
            DaemonCommand::Run => cmd::daemon::run(&paths).await,
            DaemonCommand::Status => cmd::daemon::status(&paths).await,
            DaemonCommand::Stop => cmd::daemon::stop(&paths).await,
            DaemonCommand::Install => cmd::service::install(&paths).await,
            DaemonCommand::Uninstall => cmd::service::uninstall(&paths).await,
        },
    }
}

async fn calendar(paths: &Paths, command: CalendarCommand) -> color_eyre::Result<()> {
    match command {
        CalendarCommand::Enable { account } => cmd::calendar::access::enable(paths, &account).await,
        CalendarCommand::Disable { account } => {
            cmd::calendar::access::disable(paths, &account).await
        }
        CalendarCommand::List { account } => cmd::calendar::read::list(paths, account).await,
        CalendarCommand::Agenda {
            from,
            days,
            account,
        } => cmd::calendar::read::agenda(paths, from, days, account).await,
        CalendarCommand::Show { id } => cmd::calendar::read::show(paths, id).await,
        CalendarCommand::New { calendar, file } => {
            cmd::calendar::write::new(paths, calendar, file).await
        }
        CalendarCommand::Edit { id, series, change } => {
            cmd::calendar::write::edit(paths, id, series, change).await
        }
        CalendarCommand::Delete { id, series } => {
            cmd::calendar::delete::delete(paths, id, series).await
        }
        CalendarCommand::Queue { account } => cmd::calendar::queue::queue(paths, account).await,
        CalendarCommand::Undo { rows } => cmd::calendar::queue::undo(paths, &rows).await,
        CalendarCommand::Retry { row } => cmd::calendar::queue::retry(paths, &row).await,
        CalendarCommand::Invitations { account } => {
            cmd::calendar::invitations::invitations(paths, account).await
        }
        CalendarCommand::Rsvp {
            id,
            answer,
            series,
            note,
        } => cmd::calendar::rsvp::rsvp(paths, id, answer.into(), series, note).await,
        CalendarCommand::Note {
            when,
            file,
            remove,
            print,
        } => cmd::calendar::notes::note(paths, &when, file, remove, print).await,
        CalendarCommand::Notes { from, days } => {
            cmd::calendar::notes_list::notes(paths, from, days).await
        }
    }
}

async fn account(paths: &Paths, command: AccountCommand) -> color_eyre::Result<ExitCode> {
    match command {
        AccountCommand::Add(args) => {
            let kind_hint = args.kind.map(Into::into);
            match cmd::account::new_account_from_args(args)? {
                Some(new) => cmd::account::add(paths, new)
                    .await
                    .map(|()| ExitCode::SUCCESS),
                None => cmd::setup::wizard(paths, kind_hint).await,
            }
        }
        AccountCommand::Login { account } => cmd::account::relogin(paths, &account)
            .await
            .map(|()| ExitCode::SUCCESS),
        AccountCommand::List => cmd::account::list(paths).await.map(|()| ExitCode::SUCCESS),
        AccountCommand::Remove { account } => cmd::account::remove(paths, &account)
            .await
            .map(|()| ExitCode::SUCCESS),
    }
}
