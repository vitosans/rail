//! `rail search` takes its flags anywhere and everything else as the query, hyphens included:
//! Gmail's search negates with one (`rail search invoice -has:attachment`), which clap would
//! read as flags. So the arguments are put in the order clap reads without guessing, flags
//! first and the query after `--`, before clap sees them.

use std::ffi::{OsStr, OsString};

const SUBCOMMAND: &str = "search";
/// The flags of `rail search` that take a value, as `--flag value` or `--flag=value`.
const VALUE_FLAGS: [&str; 2] = ["--account", "--limit"];
/// The flags of `rail search` that take none.
const PLAIN_FLAGS: [&str; 2] = ["-h", "--help"];
/// Ends the flags: every argument after it is the query.
const END_OF_FLAGS: &str = "--";

enum Kind {
    /// A flag whose value is the next argument.
    FlagBeforeItsValue,
    /// A flag that is complete: `--flag=value`, or one that takes no value.
    WholeFlag,
    EndOfFlags,
    QueryTerm,
}

fn kind(arg: &OsStr) -> Kind {
    let Some(arg) = arg.to_str() else {
        return Kind::QueryTerm;
    };
    let has_its_value = |flag: &&str| {
        arg.strip_prefix(flag)
            .is_some_and(|rest| rest.starts_with('='))
    };
    if arg == END_OF_FLAGS {
        Kind::EndOfFlags
    } else if VALUE_FLAGS.contains(&arg) {
        Kind::FlagBeforeItsValue
    } else if PLAIN_FLAGS.contains(&arg) || VALUE_FLAGS.iter().any(has_its_value) {
        Kind::WholeFlag
    } else {
        Kind::QueryTerm
    }
}

/// The command line with the arguments of `rail search` reordered: its flags, then `--` and
/// the query terms when there are any. Any other command line comes back as it is.
pub fn flags_first(args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut args = args.into_iter();
    let mut line: Vec<OsString> = args.by_ref().take(2).collect();
    if line.get(1).and_then(|command| command.to_str()) != Some(SUBCOMMAND) {
        line.extend(args);
        return line;
    }
    let mut query = Vec::new();
    while let Some(arg) = args.next() {
        match kind(&arg) {
            Kind::FlagBeforeItsValue => {
                line.push(arg);
                line.extend(args.next());
            }
            Kind::WholeFlag => line.push(arg),
            Kind::EndOfFlags => query.extend(args.by_ref()),
            Kind::QueryTerm => query.push(arg),
        }
    }
    if !query.is_empty() {
        line.push(END_OF_FLAGS.into());
        line.extend(query);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reordered(args: &[&str]) -> Vec<String> {
        flags_first(args.iter().map(OsString::from))
            .into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect()
    }

    #[test]
    fn the_flags_of_search_come_first_and_the_query_after_two_hyphens() {
        assert_eq!(
            reordered(&[
                "rail",
                "search",
                "invoice",
                "--limit",
                "5",
                "-has:x",
                "-h",
                "--account=a"
            ]),
            [
                "rail",
                "search",
                "--limit",
                "5",
                "-h",
                "--account=a",
                "--",
                "invoice",
                "-has:x"
            ]
        );
        assert_eq!(
            reordered(&["rail", "search", "--", "--limit", "5", "--"]),
            ["rail", "search", "--", "--limit", "5", "--"]
        );
    }

    /// A flag keeps the argument after it, whatever that is: clap then says what is wrong.
    #[test]
    fn a_flag_takes_the_next_argument_as_its_value() {
        assert_eq!(
            reordered(&["rail", "search", "x", "--account", "--help", "--limit"]),
            [
                "rail",
                "search",
                "--account",
                "--help",
                "--limit",
                "--",
                "x"
            ]
        );
    }

    #[test]
    fn a_search_without_query_terms_gets_no_two_hyphens() {
        assert_eq!(reordered(&["rail", "search"]), ["rail", "search"]);
        assert_eq!(reordered(&["rail", "search", "--"]), ["rail", "search"]);
    }

    #[test]
    fn any_other_command_line_is_left_alone() {
        for args in [
            &[][..],
            &["rail"],
            &["rail", "sync", "search", "-x", "--", "--limit"],
            &["rail", "--panic-test", "search", "x", "--limit", "5"],
        ] {
            assert_eq!(reordered(args), args, "{args:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_text_is_a_query_term() {
        use std::os::unix::ffi::OsStringExt;
        let odd = OsString::from_vec(vec![b'-', 0xff]);
        let line = flags_first(["rail".into(), "search".into(), odd.clone(), "-h".into()]);
        assert_eq!(line[..4], ["rail", "search", "-h", "--"]);
        assert_eq!(line[4..], [odd]);
    }
}
