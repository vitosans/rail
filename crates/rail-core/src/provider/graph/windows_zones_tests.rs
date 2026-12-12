//! The vendored zone table: its shape, its count, its lookups, and that every zone the machine's
//! tz database lists has a Windows name, apart from a fixed list of names no Windows zone fits.

use jiff::tz::TimeZone;

use super::windows_zones::{COUNT, TABLE, parse_table, windows_name};

/// What the update script says of a CLDR row it drops.
const STALE: &str = "CLDR's Windows zone no longer has this zone's offset in the tz database";

/// The names the machine's tz database may list that need no Windows name, each with why. The
/// list is the same on every host; a name a host lacks is never asked for.
const NO_WINDOWS_ZONE: [(&str, &str); 11] = [
    ("America/Scoresbysund", STALE),
    ("Antarctica/Casey", STALE),
    ("Antarctica/Vostok", STALE),
    (
        "Factory",
        "zic's placeholder for a machine with no zone set, not a place",
    ),
    ("posixrules", "zic's template for POSIX rules, not a place"),
    (
        "localtime",
        "a link some Linux distributions add to the machine's own zone",
    ),
    (
        "Antarctica/Troll",
        "it switches between UTC and UTC+2, which no Windows zone does",
    ),
    ("EST5EDT", "a System V zone CLDR gives no Windows name"),
    ("CST6CDT", "a System V zone CLDR gives no Windows name"),
    ("MST7MDT", "a System V zone CLDR gives no Windows name"),
    ("PST8PDT", "a System V zone CLDR gives no Windows name"),
];

/// The table's lines that are not comments.
fn body_lines() -> Vec<&'static str> {
    TABLE
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect()
}

#[test]
fn every_line_has_two_fields_and_the_lines_are_sorted_and_unique_by_lower_cased_name() {
    let lines = body_lines();
    let mut names = Vec::new();
    for line in &lines {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 2, "two fields: {line:?}");
        assert!(fields.iter().all(|field| !field.is_empty()), "{line:?}");
        assert_eq!(fields[0].trim(), fields[0], "{line:?}");
        assert_eq!(fields[1].trim(), fields[1], "{line:?}");
        names.push(fields[0].to_ascii_lowercase());
    }
    assert!(
        names.windows(2).all(|pair| pair[0] < pair[1]),
        "sorted and unique"
    );
    assert!(
        TABLE.lines().all(|line| line.trim_end() == line),
        "no trailing white space"
    );
}

#[test]
fn the_table_holds_count_entries() {
    assert_eq!(body_lines().len(), COUNT);
    assert_eq!(parse_table(TABLE).map(|table| table.len()), Ok(COUNT));
}

#[test]
fn the_parse_refuses_a_line_with_one_field_and_names_it() {
    let text = "# a comment\nAmerica/Los_Angeles\tPacific Standard Time\nEurope/Paris\n";
    let refused = parse_table(text).unwrap_err();
    assert!(refused.contains("line 3"), "{refused}");
    assert!(!refused.contains("Europe/Paris"), "no zone text: {refused}");
}

#[test]
fn the_parse_refuses_a_line_with_an_empty_field_and_names_it() {
    for text in [
        "Asia/Tokyo\t\n",
        "\tTokyo Standard Time\n",
        "Asia/Tokyo\tTokyo Standard Time\textra\n",
    ] {
        let refused = parse_table(text).unwrap_err();
        assert!(refused.contains("line 1"), "{text:?}: {refused}");
    }
}

#[test]
fn the_parse_skips_comments_and_keys_by_the_lower_cased_name() {
    let text = "# header\n# more\nAmerica/Los_Angeles\tPacific Standard Time\n";
    let parsed = parse_table(text).unwrap();
    assert_eq!(
        parsed,
        [("america/los_angeles".to_string(), "Pacific Standard Time")]
    );
}

#[test]
fn the_lookups_give_cldr_windows_names() {
    assert_eq!(
        windows_name("America/Los_Angeles"),
        Some("Pacific Standard Time")
    );
    assert_eq!(windows_name("Asia/Kolkata"), Some("India Standard Time"));
    assert_eq!(windows_name("Asia/Calcutta"), Some("India Standard Time"));
    assert_eq!(windows_name("Etc/UTC"), Some("UTC"));
}

#[test]
fn a_lookup_ignores_ascii_case() {
    assert_eq!(
        windows_name("america/los_angeles"),
        windows_name("America/Los_Angeles")
    );
    assert_eq!(windows_name("ASIA/KOLKATA"), Some("India Standard Time"));
}

#[test]
fn a_made_up_zone_has_no_windows_name() {
    assert_eq!(windows_name("Mars/Olympus_Mons"), None);
    assert_eq!(windows_name(""), None);
}

#[test]
fn the_canonical_spot_names_load_in_jiff() {
    for name in ["America/Los_Angeles", "Asia/Kolkata", "Etc/UTC"] {
        assert!(TimeZone::get(name).is_ok(), "{name}");
    }
}

#[test]
fn every_zone_the_tz_database_lists_has_a_windows_name_but_the_fixed_few() {
    let excepted: Vec<&str> = NO_WINDOWS_ZONE.iter().map(|(name, _)| *name).collect();
    let missing: Vec<String> = jiff::tz::db()
        .available()
        .map(|name| name.as_str().to_string())
        .filter(|name| windows_name(name).is_none() && !excepted.contains(&name.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "these zones have no Windows name: {missing:?}. Run scripts/update-windows-zones.sh \
         with newer CLDR and tz database pins, or, for a zone no geographic Windows zone fits, \
         add it to NO_WINDOWS_ZONE with its reason"
    );
}

#[test]
fn the_tz_database_lists_zones_for_the_reverse_test_to_check() {
    assert!(jiff::tz::db().available().count() > COUNT / 2);
}
