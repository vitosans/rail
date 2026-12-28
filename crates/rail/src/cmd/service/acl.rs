//! Whether a directory carries an extended ACL: access the owner, group and mode bits do not
//! show. `alias_trust` compares paths by those bits, so it trusts no directory that has one.
//!
//! Linux keeps a POSIX ACL in two extended attributes, read here with `getxattr`. macOS keeps
//! its ACLs out of the attributes a process may read, and its ACL calls need `unsafe`, so
//! there `/bin/ls -lde` is asked: it prints one more line for each ACL entry.

use std::path::Path;
use std::process::{Command, Stdio};

use rustix::io::Errno;

/// The attributes of a POSIX ACL on Linux: the directory's own, and the one new entries get.
const ACL_ATTRIBUTES: [&str; 2] = ["system.posix_acl_access", "system.posix_acl_default"];
/// Root's own `ls` on macOS, by its full path: `PATH` is not trusted here.
const LS: &str = "/bin/ls";

/// Whether `dir` carries an extended ACL. `None` when that cannot be told, which callers take
/// as a yes.
pub(super) fn has_extended_acl(dir: &Path) -> Option<bool> {
    if cfg!(target_os = "macos") {
        listed_acl(dir)
    } else {
        ACL_ATTRIBUTES
            .iter()
            .map(|name| attribute_is_set(rustix::fs::getxattr_query(dir, *name)))
            .try_fold(false, |any, set| Some(any || set?))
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

/// `ls -lde <dir>` on macOS: the directory's own line, then one line for each ACL entry.
fn listed_acl(dir: &Path) -> Option<bool> {
    let output = Command::new(LS)
        .arg("-lde")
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

/// One line is a directory without an ACL, more is one with (or a name holding a line break,
/// refused the same way); none is no answer.
fn listing_shows_acl(listing: &[u8]) -> Option<bool> {
    match listing
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .count()
    {
        0 => None,
        1 => Some(false),
        _ => Some(true),
    }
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
    fn a_failed_or_unsupported_attribute_read_is_no_answer() {
        assert_eq!(attribute_is_set(Err(Errno::NOTSUP)), None);
        assert_eq!(attribute_is_set(Err(Errno::OPNOTSUPP)), None);
        assert_eq!(attribute_is_set(Err(Errno::ACCESS)), None);
        assert_eq!(attribute_is_set(Err(Errno::IO)), None);
    }

    #[test]
    fn a_listing_of_one_line_has_no_acl_and_more_lines_have_one() {
        let plain = b"drwxr-xr-x  2 me  staff  64 Jan  1 00:00 /opt/homebrew/bin\n";
        assert_eq!(listing_shows_acl(plain), Some(false));
        let with_acl = b"drwxr-xr-x+ 2 me  staff  64 Jan  1 00:00 /opt/homebrew/bin\n 0: user:guest allow add_file,delete_child\n";
        assert_eq!(listing_shows_acl(with_acl), Some(true));
        assert_eq!(listing_shows_acl(b""), None);
        assert_eq!(listing_shows_acl(b"\n"), None);
    }

    /// The real read, on a directory this test made: no ACL, and an answer.
    #[test]
    fn a_fresh_directory_has_no_acl() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        assert_eq!(has_extended_acl(dir.path()), Some(false));
        assert_eq!(has_extended_acl(&dir.path().join("gone")), None);
    }
}
