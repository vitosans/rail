//! The Windows zone name of each IANA zone, which Microsoft 365 takes for all-day and repeating
//! events. The table comes from Unicode CLDR's `common/supplemental/windowsZones.xml` (Unicode
//! License V3, whose notice the table's header carries) and the tz database (public domain).
//! `scripts/update-windows-zones.sh` regenerates `windows_zones.txt`; it is never edited by hand.
//! The script leaves out the few CLDR rows whose Windows zone no longer has the zone's offset in
//! the tz database, so those zones read as having no Windows name.

use std::sync::OnceLock;

/// The table `scripts/update-windows-zones.sh` writes.
pub(super) const TABLE: &str = include_str!("windows_zones.txt");
/// How many zones the table holds: the parse's capacity, and the count the tests pin.
pub(crate) const COUNT: usize = 589;

/// The Windows name of the IANA zone `iana`, ASCII case ignored as jiff ignores it.
pub(crate) fn windows_name(iana: &str) -> Option<&'static str> {
    let key = iana.to_ascii_lowercase();
    let table = table();
    let found = table.binary_search_by(|(name, _)| name.as_str().cmp(key.as_str()));
    found.ok().map(|index| table[index].1)
}

/// Every entry, keyed by the lower-cased IANA name, in the table's order (sorted on that key).
/// A table that does not parse is a build defect the tests catch: at run time it is logged once
/// and holds nothing, so every zone then reads as having no Windows name.
fn table() -> &'static [(String, &'static str)] {
    static ALL: OnceLock<Vec<(String, &'static str)>> = OnceLock::new();
    ALL.get_or_init(|| match parse_table(TABLE) {
        Ok(all) => all,
        Err(error) => {
            tracing::error!(error, "the vendored Windows zone table does not parse");
            Vec::new()
        }
    })
}

/// The table's text as entries. Lines starting with `#` are comments; every other line is an
/// IANA name and a Windows name, tab-separated, both non-empty. An error names the line by its
/// number and quotes none of it.
pub(super) fn parse_table(text: &'static str) -> Result<Vec<(String, &'static str)>, String> {
    let mut entries = Vec::with_capacity(COUNT);
    for (index, line) in text.lines().enumerate() {
        if line.starts_with('#') {
            continue;
        }
        let fields: Vec<&'static str> = line.split('\t').collect();
        match fields.as_slice() {
            [iana, windows] if !iana.is_empty() && !windows.is_empty() => {
                entries.push((iana.to_ascii_lowercase(), *windows));
            }
            _ => {
                return Err(format!(
                    "line {}: not an IANA name and a Windows name",
                    index + 1
                ));
            }
        }
    }
    Ok(entries)
}
