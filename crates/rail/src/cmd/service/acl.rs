//! Whether a directory carries an extended ACL: access the owner, group and mode bits do not
//! show. `alias_trust` compares paths by those bits, so it trusts no directory whose ACL grants.
//!
//! Linux keeps a POSIX ACL in two extended attributes, read here with `getxattr`. macOS keeps
//! its ACLs out of the attributes a process may read, and its ACL calls need `unsafe`, so
//! there `/bin/ls -ldeq` is asked: it prints one more line for each ACL entry, and `-q` keeps
//! the directory's name on the first line by printing a newline in it as `?`. Entries that
//! only deny are told apart there: macOS puts one on every home directory.

use std::path::Path;
use std::process::{Command, Stdio};

use rustix::io::Errno;

/// The attributes of a POSIX ACL on Linux: the directory's own, and the one new entries get.
const ACL_ATTRIBUTES: [&str; 2] = ["system.posix_acl_access", "system.posix_acl_default"];
/// Root's own `ls` on macOS, by its full path: `PATH` is not trusted here.
const LS: &str = "/bin/ls";

/// What a directory's extended ACL does to the access its mode bits show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Acl {
    /// There is none: the mode bits say it all.
    Absent,
    /// Entries that deny and none that allows (macOS only): no one gets in whom the mode bits
    /// keep out, but someone they let in may be kept out.
    DenyOnly,
    /// An entry that allows, or one Rail cannot read: the mode bits say too little.
    Grants,
}

/// The extended ACL `dir` carries. `None` when that cannot be told, which callers take as
/// `Acl::Grants`.
pub(super) fn extended_acl(dir: &Path) -> Option<Acl> {
    if cfg!(target_os = "macos") {
        listed_acl(dir)
    } else {
        let any = ACL_ATTRIBUTES
            .iter()
            .map(|name| attribute_is_set(rustix::fs::getxattr_query(dir, *name)))
            .try_fold(false, |any, set| Some(any || set?))?;
        Some(if any { Acl::Grants } else { Acl::Absent })
    }
}

/// What one `getxattr` says: the attribute is there, or it is not, or there is no telling.
/// A file system that answers "not supported" is no telling: it may keep ACLs of another kind
/// (NFSv4 does), which this read does not show.
fn attribute_is_set(read: Result<usize, Errno>) -> Option<bool> {
    match read {
        Ok(_) => Some(true),
        Err(e) if e == Errno::NODATA => Some(false),
        Err(_) => None,
    }
}

/// `ls -ldeq <dir>` on macOS, read by `listing_shows_acl`. `-q` prints a character of the name
/// that is not graphic, a newline above all, as `?`: without it such a name would add a line
/// that is no ACL entry.
fn listed_acl(dir: &Path) -> Option<Acl> {
    let output = Command::new(LS)
        .arg("-ldeq")
        .arg(dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    listing_shows_acl(&output.stdout)
}

/// The first line is the directory's own; each further one is an ACL entry. Entries that deny
/// let no one in whom the mode bits keep out, so a directory with only those is told apart
/// (a macOS home has `group:everyone deny delete`). An entry that allows, or a line that is
/// not an entry Rail can read (a name holding a line break, say), grants. No line at all is
/// no answer.
fn listing_shows_acl(listing: &[u8]) -> Option<Acl> {
    let mut lines = listing
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty());
    lines.next()?;
    let entries: Vec<_> = lines.collect();
    Some(match entries.iter().all(|line| is_deny_entry(line)) {
        true if entries.is_empty() => Acl::Absent,
        true => Acl::DenyOnly,
        false => Acl::Grants,
    })
}

/// Whether `line` is ` <number>: <who> [inherited] deny <permissions>`, as `ls -le` prints an
/// entry that denies. A later `allow` means the `deny` was the end of a name with a space.
fn is_deny_entry(line: &[u8]) -> bool {
    let Ok(line) = std::str::from_utf8(line) else {
        return false;
    };
    let mut words = line.split_whitespace();
    let numbered = words
        .next()
        .and_then(|word| word.strip_suffix(':'))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));
    let _who = words.next();
    let kind = match words.next() {
        Some("inherited") => words.next(),
        other => other,
    };
    numbered && kind == Some("deny") && words.all(|word| word != "allow")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_attribute_is_an_acl_and_a_missing_one_is_not() {
        assert_eq!(attribute_is_set(Ok(28)), Some(true));
        assert_eq!(attribute_is_set(Err(Errno::NODATA)), Some(false));
    }

    /// "Not supported" too: NFSv4 answers that and keeps its own ACLs.
    #[test]
    fn an_unsupported_attribute_read_is_no_answer() {
        assert_eq!(attribute_is_set(Err(Errno::NOTSUP)), None);
    }

    #[test]
    fn a_listing_of_one_line_has_no_acl_and_an_empty_one_is_no_answer() {
        let plain = b"drwxr-xr-x  2 me  staff  64 Jan  1 00:00 /opt/homebrew/bin\n";
        assert_eq!(listing_shows_acl(plain), Some(Acl::Absent));
        let with_acl = b"drwxr-xr-x+ 2 me  staff  64 Jan  1 00:00 /opt/homebrew/bin\n 0: user:guest allow add_file,delete_child\n";
        assert_eq!(listing_shows_acl(with_acl), Some(Acl::Grants));
        assert_eq!(listing_shows_acl(b""), None);
        assert_eq!(listing_shows_acl(b"\n"), None);
    }

    /// A macOS home directory, as `/bin/ls -ldeq` prints it: its one entry denies, so it lets
    /// no one write who could not by the mode bits.
    #[test]
    fn a_listing_whose_entries_all_deny_has_no_acl_that_grants() {
        let home = b"drwxr-x---+ 60 me  staff  1920 Jan  1 00:00 /Users/me\n 0: group:everyone deny delete\n";
        assert_eq!(listing_shows_acl(home), Some(Acl::DenyOnly));
        let inherited = b"drwxr-x---+ 60 me  staff  1920 Jan  1 00:00 /Users/me\n 0: group:everyone deny delete\n 1: user:guest inherited deny add_file\n";
        assert_eq!(listing_shows_acl(inherited), Some(Acl::DenyOnly));
    }

    #[test]
    fn a_listing_with_an_allow_entry_has_an_acl() {
        let mixed = b"drwxr-xr-x+ 2 me  staff  64 Jan  1 00:00 /Users/me/bin\n 0: group:everyone deny delete\n 1: user:guest allow add_file,delete_child\n";
        assert_eq!(listing_shows_acl(mixed), Some(Acl::Grants));
        let inherited = b"drwxr-xr-x+ 2 me  staff  64 Jan  1 00:00 /Users/me/bin\n 0: user:guest inherited allow add_file\n";
        assert_eq!(listing_shows_acl(inherited), Some(Acl::Grants));
    }

    /// A line that is not an entry Rail can read refuses: a group name with a space, a name
    /// that holds a line break, text that is not UTF-8, a `deny` that is not the entry's type
    /// (a group named `x deny` that is allowed something).
    #[test]
    fn a_listing_with_a_line_that_cannot_be_parsed_has_an_acl() {
        let first = "drwxr-xr-x+ 2 me  staff  64 Jan  1 00:00 /Users/me/bin\n";
        for line in [
            " 0: group:domain users deny delete",
            "deny",
            " 0: group:everyone",
            " x: group:everyone deny delete",
            " 0: user:deny allow delete",
            " 0: group:x deny allow add_file",
            " 0: group:everyone inherited inherited deny delete",
        ] {
            let listing = format!("{first}{line}\n");
            assert_eq!(
                listing_shows_acl(listing.as_bytes()),
                Some(Acl::Grants),
                "{line}"
            );
        }
        let mut bytes = first.as_bytes().to_vec();
        bytes.extend_from_slice(b" 0: group:\xff deny delete\n");
        assert_eq!(listing_shows_acl(&bytes), Some(Acl::Grants));
    }

    /// The real read, on a directory this test made: no ACL, and an answer.
    #[test]
    fn a_fresh_directory_has_no_acl() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        assert_eq!(extended_acl(dir.path()), Some(Acl::Absent));
        assert_eq!(extended_acl(&dir.path().join("gone")), None);
    }
}
