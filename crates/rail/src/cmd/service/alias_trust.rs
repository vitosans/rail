//! Whether a `PATH` entry for `rail` may stand in for the binary's canonical path in a login
//! unit. The unit runs what it names at every login, so the entry is taken only when it lets no
//! one redirect it who could not already redirect the canonical path.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

/// Symlinks followed while resolving one path before it is refused (a loop, most likely).
const MAX_LINKS: usize = 40;
const GROUP_WRITE: u32 = 0o020;
const OTHER_WRITE: u32 = 0o002;
const STICKY: u32 = 0o1000;
const ROOT_UID: u32 = 0;

/// Someone other than root and the installing user who can change where a path leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Writer {
    User(u32),
    Group(u32),
    Everyone,
}

/// Whether everyone who can redirect `alias` can already redirect `canonical`, for the
/// installing user `uid`. Refused as well when either path cannot be walked (a loop, an error).
pub(super) fn adds_no_writer(alias: &Path, canonical: &Path, uid: u32) -> bool {
    match (writers(alias, uid), writers(canonical, uid)) {
        (Some(of_alias), Some(of_canonical)) => of_alias.is_subset(&of_canonical),
        _ => false,
    }
}

/// The writers of every directory walked when resolving `path`: each ancestor, and for each
/// symlink met in any component its owner and the ancestors of where it points, hop by hop
/// (see `add_directory` for a sticky directory).
/// `None` for a relative path, more than `MAX_LINKS` links, or a file-system error.
fn writers(path: &Path, uid: u32) -> Option<BTreeSet<Writer>> {
    if !path.is_absolute() {
        return None;
    }
    let mut found = BTreeSet::new();
    let mut links = 0;
    // Always fully resolved, so `..` is its parent.
    let mut dir = PathBuf::from("/");
    let mut pending = names_reversed(path);
    while let Some(name) = pending.pop() {
        if name == ".." {
            dir.pop();
            continue;
        }
        let entry = dir.join(&name);
        let meta = std::fs::symlink_metadata(&entry).ok()?;
        add_directory(&mut found, &std::fs::metadata(&dir).ok()?, &meta, uid);
        if !meta.file_type().is_symlink() {
            dir = entry;
            continue;
        }
        links += 1;
        if links > MAX_LINKS {
            return None;
        }
        add_owner(&mut found, &meta, uid);
        let target = std::fs::read_link(&entry).ok()?;
        if target.is_absolute() {
            dir = PathBuf::from("/");
        }
        pending.extend(names_reversed(&target));
    }
    Some(found)
}

/// The names in `path`, last first, with `..` kept and `/` and `.` dropped.
fn names_reversed(path: &Path) -> Vec<OsString> {
    path.components()
        .rev()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_os_string()),
            Component::ParentDir => Some(OsString::from("..")),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect()
}

/// Who can replace `entry` in the directory `meta`: the directory's owner, its group when
/// group-writable, everyone when other-writable. In a sticky directory only its owner and the
/// entry's owner can rename or remove the entry, so those two are added and no one else.
fn add_directory(found: &mut BTreeSet<Writer>, meta: &Metadata, entry: &Metadata, uid: u32) {
    add_owner(found, meta, uid);
    if meta.mode() & STICKY != 0 {
        add_owner(found, entry, uid);
        return;
    }
    if meta.mode() & GROUP_WRITE != 0 {
        found.insert(Writer::Group(meta.gid()));
    }
    if meta.mode() & OTHER_WRITE != 0 {
        found.insert(Writer::Everyone);
    }
}

/// The owner of a directory or a symlink, unless that is root or the installing user.
fn add_owner(found: &mut BTreeSet<Writer>, meta: &Metadata, uid: u32) {
    if meta.uid() != ROOT_UID && meta.uid() != uid {
        found.insert(Writer::User(meta.uid()));
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    /// `<root>/Cellar/rail/1/bin/rail` reached through `<root>/<alias_dir>/rail`, all private.
    struct Layout {
        _dir: tempfile::TempDir,
        root: PathBuf,
        canonical: PathBuf,
        alias_dir: PathBuf,
    }

    fn layout() -> Layout {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let bin = root.join("Cellar/rail/1/bin");
        let alias_dir = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&alias_dir).unwrap();
        for private in [&root.join("Cellar"), &alias_dir] {
            chmod(private, 0o755);
        }
        let canonical = bin.join("rail");
        std::fs::write(&canonical, "#!/bin/sh\n").unwrap();
        symlink(&canonical, alias_dir.join("rail")).unwrap();
        Layout {
            _dir: dir,
            root,
            canonical,
            alias_dir,
        }
    }

    fn chmod(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn accepted(layout: &Layout, alias: &Path) -> bool {
        let uid = std::fs::metadata(&layout.root).unwrap().uid();
        adds_no_writer(alias, &layout.canonical, uid)
    }

    #[test]
    fn an_alias_in_private_directories_is_accepted() {
        let l = layout();
        assert!(accepted(&l, &l.alias_dir.join("rail")));
        assert!(accepted(&l, &l.alias_dir.join("../bin/./rail")));
    }

    /// A shared `bin` early on `PATH`: its group could repoint the link later.
    #[test]
    fn an_alias_in_a_group_writable_directory_is_refused() {
        let l = layout();
        chmod(&l.alias_dir, 0o775);
        assert!(!accepted(&l, &l.alias_dir.join("rail")));
    }

    /// Homebrew: `bin` and `Cellar` are writable by the same group, which could replace the
    /// binary itself already.
    #[test]
    fn a_group_that_can_already_redirect_the_canonical_path_is_accepted() {
        let l = layout();
        chmod(&l.alias_dir, 0o775);
        chmod(&l.root.join("Cellar"), 0o775);
        assert!(accepted(&l, &l.alias_dir.join("rail")));
    }

    /// The system temp directory above both paths is sticky where it is world-writable, so it
    /// adds no one: only the alias directory's own bits decide.
    #[test]
    fn an_alias_in_a_world_writable_directory_is_refused() {
        let l = layout();
        for mode in [0o707, 0o777] {
            chmod(&l.alias_dir, mode);
            assert!(!accepted(&l, &l.alias_dir.join("rail")), "{mode:o}");
        }
    }

    /// In a sticky directory only its owner and an entry's owner can replace that entry, and
    /// here both are the installing user.
    #[test]
    fn an_own_alias_in_a_sticky_world_writable_directory_is_accepted() {
        let l = layout();
        chmod(&l.alias_dir, 0o1777);
        assert!(accepted(&l, &l.alias_dir.join("rail")));
    }

    /// A sticky directory above the binary gives its group and everyone no way to redirect the
    /// binary, so it does not excuse an alias they can redirect.
    #[test]
    fn a_sticky_directory_above_the_binary_does_not_cover_a_writable_alias_directory() {
        let l = layout();
        chmod(&l.root.join("Cellar"), 0o1777);
        for mode in [0o707, 0o775, 0o777] {
            chmod(&l.alias_dir, mode);
            assert!(!accepted(&l, &l.alias_dir.join("rail")), "{mode:o}");
        }
    }

    /// The link is not the last component: `<root>/shared/current` -> `<root>/bin`.
    #[test]
    fn an_intermediate_symlink_in_a_group_writable_directory_is_refused() {
        let l = layout();
        let shared = l.root.join("shared");
        std::fs::create_dir(&shared).unwrap();
        chmod(&shared, 0o755);
        symlink("../bin", shared.join("current")).unwrap();
        let alias = shared.join("current/rail");
        assert!(accepted(&l, &alias));
        chmod(&shared, 0o775);
        assert!(!accepted(&l, &alias));
    }

    /// The directory a link points into counts too, not only the one the link is in.
    #[test]
    fn a_symlink_into_a_group_writable_directory_is_refused() {
        let l = layout();
        let staging = l.root.join("staging");
        std::fs::create_dir(&staging).unwrap();
        chmod(&staging, 0o775);
        symlink(&l.canonical, staging.join("rail")).unwrap();
        let front = l.root.join("front");
        std::fs::create_dir(&front).unwrap();
        chmod(&front, 0o755);
        symlink(staging.join("rail"), front.join("rail")).unwrap();
        assert!(!accepted(&l, &front.join("rail")));
    }

    #[test]
    fn a_loop_a_missing_file_and_a_relative_path_are_refused() {
        let l = layout();
        symlink("b", l.alias_dir.join("a")).unwrap();
        symlink("a", l.alias_dir.join("b")).unwrap();
        assert!(!accepted(&l, &l.alias_dir.join("a")));
        assert!(!accepted(&l, &l.alias_dir.join("gone/rail")));
        assert!(!accepted(&l, Path::new("bin/rail")));
    }
}
