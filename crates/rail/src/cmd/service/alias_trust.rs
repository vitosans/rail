//! Whether a `PATH` entry for `rail` may stand in for the binary's canonical path in a login
//! unit. The unit runs what it names at every login, so the entry is taken only when it lets no
//! one redirect it who could not already redirect the canonical path.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use super::acl::{self, Acl};

/// Symlinks followed while resolving one path before it is refused (a loop, most likely).
const MAX_LINKS: usize = 40;
const GROUP_WRITE: u32 = 0o020;
const OTHER_WRITE: u32 = 0o002;
const GROUP_EXECUTE: u32 = 0o010;
const OTHER_EXECUTE: u32 = 0o001;
const STICKY: u32 = 0o1000;
const ROOT_UID: u32 = 0;

/// The extended ACL a directory carries; `None` when that cannot be told.
type AclRead<'a> = &'a dyn Fn(&Path) -> Option<Acl>;

/// Someone other than root and the installing user who can change where a path leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Writer {
    User(u32),
    Group(u32),
    Everyone,
}

/// Which path a walk is for. The two are counted differently so that a mistake refuses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    /// Every writer counts.
    Alias,
    /// A writer counts only where everyone but a directory's owner can get to it (a
    /// group-writable `~/bin` in a 0700 home lets no other member of the group in), and a
    /// directory's group or everyone only with the execute bit that renaming in it needs.
    Canonical,
}

/// Whether everyone who can redirect `alias` can already redirect `canonical`, for the
/// installing user `uid`. Refused as well when either path cannot be walked (a loop, an error)
/// or a directory walked for either carries an extended ACL, which the mode bits do not show.
pub(super) fn adds_no_writer(alias: &Path, canonical: &Path, uid: u32) -> bool {
    adds_no_writer_with(alias, canonical, uid, &acl::extended_acl)
}

/// `adds_no_writer` with the read of a directory's extended ACL given (see `AclRead`).
fn adds_no_writer_with(alias: &Path, canonical: &Path, uid: u32, acl: AclRead) -> bool {
    match (
        writers(alias, uid, Side::Alias, acl),
        writers(canonical, uid, Side::Canonical, acl),
    ) {
        (Some(of_alias), Some(of_canonical)) => of_alias.is_subset(&of_canonical),
        _ => false,
    }
}

/// The writers of every directory walked when resolving `path`: each ancestor, and for each
/// symlink met in any component its owner and the ancestors of where it points, hop by hop
/// (see `add_directory` for a sticky directory). On `Side::Canonical` a directory or a link
/// adds its writers only when `open_to_others` holds for it.
/// `None` for a relative path, more than `MAX_LINKS` links, a file-system error, or a walked
/// directory that carries an extended ACL or whose ACL cannot be read (`acl`): every directory
/// above another walked one is itself walked, so that covers `open_to_others` too.
/// No writer at all on `Side::Canonical` when a walked directory's ACL only denies.
fn writers(path: &Path, uid: u32, side: Side, acl: AclRead) -> Option<BTreeSet<Writer>> {
    if !path.is_absolute() {
        return None;
    }
    let mut found = BTreeSet::new();
    let mut checked = BTreeSet::new();
    let mut links = 0;
    let mut narrowed = false;
    // Always fully resolved, so `..` is its parent.
    let mut dir = PathBuf::from("/");
    let mut pending = names_reversed(path);
    while let Some(name) = pending.pop() {
        if name == ".." {
            dir.pop();
            continue;
        }
        // The bits read below say who can write `dir` and get to it only without an ACL.
        if checked.insert(dir.clone()) {
            match acl(&dir)? {
                Acl::Grants => return None,
                Acl::DenyOnly => narrowed = true,
                Acl::Absent => {}
            }
        }
        let entry = dir.join(&name);
        let meta = std::fs::symlink_metadata(&entry).ok()?;
        if side == Side::Alias || open_to_others(&dir)? {
            add_directory(&mut found, &std::fs::metadata(&dir).ok()?, &meta, uid, side);
        }
        if !meta.file_type().is_symlink() {
            dir = entry;
            continue;
        }
        links += 1;
        if links > MAX_LINKS {
            return None;
        }
        if side == Side::Alias || open_to_others(&entry)? {
            add_owner(&mut found, &meta, uid);
        }
        let target = std::fs::read_link(&entry).ok()?;
        if target.is_absolute() {
            dir = PathBuf::from("/");
        }
        pending.extend(names_reversed(&target));
    }
    // A deny entry may keep out a writer the bits credit, here or one directory down.
    if side == Side::Canonical && narrowed {
        found.clear();
    }
    Some(found)
}

/// Whether every directory above `path` (fully resolved), from `/` down, has both the
/// group-execute and the other-execute bit: everyone can get to `path`, the members of those
/// directories' groups too (for them the group bits decide, so 0705 shuts them out).
/// `None` for a file-system error.
fn open_to_others(path: &Path) -> Option<bool> {
    const BOTH: u32 = GROUP_EXECUTE | OTHER_EXECUTE;
    for above in path.ancestors().skip(1) {
        if std::fs::metadata(above).ok()?.mode() & BOTH != BOTH {
            return Some(false);
        }
    }
    Some(true)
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
/// On `Side::Canonical` the group and everyone also need their execute bit on the directory:
/// without it they can rename nothing there. And everyone is credited there only when the
/// group is too: a 0757 directory shuts its group out, which may be another group than the one
/// an alias directory shuts out.
fn add_directory(
    found: &mut BTreeSet<Writer>,
    meta: &Metadata,
    entry: &Metadata,
    uid: u32,
    side: Side,
) {
    add_owner(found, meta, uid);
    if meta.mode() & STICKY != 0 {
        add_owner(found, entry, uid);
        return;
    }
    let can = |write: u32, execute: u32| {
        meta.mode() & write != 0 && (side == Side::Alias || meta.mode() & execute != 0)
    };
    let group = can(GROUP_WRITE, GROUP_EXECUTE);
    if group {
        found.insert(Writer::Group(meta.gid()));
    }
    // For a member of the directory's group the group bits decide, not the other bits.
    if can(OTHER_WRITE, OTHER_EXECUTE) && (side == Side::Alias || group) {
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
    /// `root` is 0755 below `/tmp`, so other people can traverse every directory above it
    /// (unlike `tempfile`'s own 0700 directory, or macOS's 0700 `$TMPDIR`).
    struct Layout {
        _dir: tempfile::TempDir,
        root: PathBuf,
        canonical: PathBuf,
        alias_dir: PathBuf,
    }

    fn layout() -> Layout {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let bin = root.join("Cellar/rail/1/bin");
        let alias_dir = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&alias_dir).unwrap();
        for private in [&root, &root.join("Cellar"), &alias_dir] {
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

    /// An ACL read for tests: `kind` on `marked`, no ACL anywhere else.
    fn acl_on(marked: &Path, kind: Acl) -> impl Fn(&Path) -> Option<Acl> + '_ {
        move |dir| Some(if dir == marked { kind } else { Acl::Absent })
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

    /// A group-writable `~/bin` in a 0700 home: no one else in the group can get there, so the
    /// group does not cover a shared directory its members can reach. With the home open to
    /// others (the Homebrew shape again) it does.
    #[test]
    fn a_group_that_cannot_reach_the_canonical_path_does_not_cover_the_alias() {
        let l = layout();
        let home = l.root.join("home");
        let own_bin = home.join("bin");
        std::fs::create_dir_all(&own_bin).unwrap();
        chmod(&own_bin, 0o775);
        let canonical = own_bin.join("rail");
        std::fs::write(&canonical, "#!/bin/sh\n").unwrap();
        let shared = l.root.join("shared");
        std::fs::create_dir(&shared).unwrap();
        chmod(&shared, 0o775);
        let alias = shared.join("rail");
        symlink(&canonical, &alias).unwrap();
        let uid = std::fs::metadata(&l.root).unwrap().uid();

        chmod(&home, 0o700);
        assert!(!adds_no_writer(&alias, &canonical, uid));
        chmod(&home, 0o755);
        assert!(adds_no_writer(&alias, &canonical, uid));
    }

    /// For a member of a directory's group the group bits decide, not the other bits: a 0705
    /// home shuts its group out, and a 0765 directory lets its group rename nothing in it. In
    /// neither case does the group cover a shared directory its members can write.
    #[test]
    fn a_group_without_the_execute_bits_it_needs_does_not_cover_the_alias() {
        let l = layout();
        let home = l.root.join("home");
        let own_bin = home.join("bin");
        std::fs::create_dir_all(&own_bin).unwrap();
        let canonical = own_bin.join("rail");
        std::fs::write(&canonical, "#!/bin/sh\n").unwrap();
        let shared = l.root.join("shared");
        std::fs::create_dir(&shared).unwrap();
        chmod(&shared, 0o775);
        let alias = shared.join("rail");
        symlink(&canonical, &alias).unwrap();
        let uid = std::fs::metadata(&l.root).unwrap().uid();

        for (home_mode, bin_mode, covered) in [
            (0o755, 0o775, true),
            (0o705, 0o775, false),
            (0o750, 0o775, false),
            (0o755, 0o765, false),
        ] {
            chmod(&home, home_mode);
            chmod(&own_bin, bin_mode);
            assert_eq!(
                adds_no_writer(&alias, &canonical, uid),
                covered,
                "{home_mode:o} {bin_mode:o}"
            );
        }
    }

    /// The same for everyone: a 0776 directory lets only its owner and group rename in it.
    #[test]
    fn everyone_without_the_execute_bit_does_not_cover_a_world_writable_alias() {
        let l = layout();
        let cellar = l.root.join("Cellar");
        chmod(&l.alias_dir, 0o757);
        chmod(&cellar, 0o777);
        assert!(accepted(&l, &l.alias_dir.join("rail")));
        chmod(&cellar, 0o776);
        assert!(!accepted(&l, &l.alias_dir.join("rail")));
    }

    /// Issue #297: for a member of a directory's group the group bits decide, so a 0757 or
    /// 0767 directory above the binary is not writable by everyone: its group is shut out,
    /// and may be another group than the one shut out of the alias directory.
    #[test]
    fn everyone_is_credited_only_where_the_group_can_write_and_search_too() {
        let l = layout();
        let cellar = l.root.join("Cellar");
        chmod(&l.alias_dir, 0o757);
        for (mode, covered) in [
            (0o777, true),
            (0o757, false),
            (0o767, false),
            (0o775, false),
        ] {
            chmod(&cellar, mode);
            assert_eq!(accepted(&l, &l.alias_dir.join("rail")), covered, "{mode:o}");
        }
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

    /// Issue #297: with an extended ACL the mode bits no longer say who can write a
    /// directory, so one on any directory walked for either path refuses the alias.
    #[test]
    fn an_extended_acl_on_a_directory_of_either_path_is_refused() {
        let l = layout();
        let alias = l.alias_dir.join("rail");
        let uid = std::fs::metadata(&l.root).unwrap().uid();
        let with_acl_on = |marked: PathBuf| {
            adds_no_writer_with(&alias, &l.canonical, uid, &acl_on(&marked, Acl::Grants))
        };
        assert!(with_acl_on(PathBuf::from("/nowhere")));
        assert!(!with_acl_on(l.alias_dir.clone()));
        assert!(!with_acl_on(l.root.join("Cellar/rail")));
        assert!(!with_acl_on(l.root.clone()));
        assert!(!with_acl_on(PathBuf::from("/")));
    }

    /// A deny entry above the binary may keep out a writer the mode bits credit there, so
    /// such a directory credits no one: the group that covers the alias directory by the bits
    /// no longer does. On the alias side a deny entry changes nothing.
    #[test]
    fn a_deny_only_acl_above_the_binary_credits_no_writer() {
        let l = layout();
        let alias = l.alias_dir.join("rail");
        let cellar = l.root.join("Cellar");
        chmod(&l.alias_dir, 0o775);
        chmod(&cellar, 0o775);
        let uid = std::fs::metadata(&l.root).unwrap().uid();
        let with_deny_on = |marked: &Path| {
            adds_no_writer_with(&alias, &l.canonical, uid, &acl_on(marked, Acl::DenyOnly))
        };
        assert!(with_deny_on(Path::new("/nowhere")));
        assert!(with_deny_on(&l.alias_dir));
        assert!(!with_deny_on(&cellar));
        assert!(!with_deny_on(&l.root.join("Cellar/rail")));
    }

    /// A macOS home carries `group:everyone deny delete`: an alias below it that adds no
    /// writer is still accepted.
    #[test]
    fn a_deny_only_acl_above_both_paths_accepts_an_alias_that_adds_no_writer() {
        let l = layout();
        let alias = l.alias_dir.join("rail");
        let uid = std::fs::metadata(&l.root).unwrap().uid();
        let home = acl_on(&l.root, Acl::DenyOnly);
        assert!(adds_no_writer_with(&alias, &l.canonical, uid, &home));
        chmod(&l.alias_dir, 0o775);
        assert!(!adds_no_writer_with(&alias, &l.canonical, uid, &home));
    }

    /// Not knowing is a refusal too.
    #[test]
    fn a_directory_whose_acl_cannot_be_read_is_refused() {
        let l = layout();
        let alias = l.alias_dir.join("rail");
        let uid = std::fs::metadata(&l.root).unwrap().uid();
        let unreadable = l.root.join("Cellar");
        assert!(!adds_no_writer_with(&alias, &l.canonical, uid, &|dir| {
            (dir != unreadable).then_some(Acl::Absent)
        }));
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
