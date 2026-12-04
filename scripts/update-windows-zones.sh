#!/bin/sh
# Regenerate crates/rail-core/src/provider/graph/windows_zones.txt, the Windows zone name of each
# IANA zone, from Unicode CLDR's windowsZones.xml (Unicode License V3) at CLDR_TAG and the tz
# database (public domain) release TZDATA. Needs curl, tar and awk.
# Each name CLDR lists keeps its Windows name, except the rows on DROPS. A tz name linked to a
# listed one, in either direction and through any number of links, takes that name too, so a
# system that reports Asia/Kolkata finds CLDR's Asia/Calcutta. Every name written is a Zone or a
# Link of the release.
# Usage: scripts/update-windows-zones.sh
set -eu

CLDR_TAG=release-49
TZDATA=2026f
STALE="CLDR's Windows zone no longer has this zone's offset in the tz database"
# CLDR rows left out, one per line: the IANA name, the Windows name CLDR gives it, and why. A
# dropped name gets no Windows name, through a link either, so Microsoft 365 refuses its all-day
# and repeating events rather than placing them hours off. A row that no longer reads as listed
# here fails the script, so the list is looked at again whenever the pins move.
DROPS="America/Scoresbysund|Azores Standard Time|$STALE
Antarctica/Casey|Central Pacific Standard Time|$STALE
Antarctica/Vostok|Central Asia Standard Time|$STALE"
CLDR="https://raw.githubusercontent.com/unicode-org/cldr/$CLDR_TAG"
TZ_URL="https://data.iana.org/time-zones/releases/tzdata$TZDATA.tar.gz"
TZ_FILES="africa antarctica asia australasia backward etcetera europe northamerica southamerica"
OUT="$(dirname "$0")/../crates/rail-core/src/provider/graph/windows_zones.txt"
TMP="$OUT.tmp"
TAB="$(printf '\t')"

fail() {
    printf 'update-windows-zones: %s\n' "$1" >&2
    exit 1
}

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"; rm -f "$TMP"' EXIT

curl -fsSL -o "$WORK/windowsZones.xml" "$CLDR/common/supplemental/windowsZones.xml" ||
    fail "could not download windowsZones.xml at $CLDR_TAG"
curl -fsSL -o "$WORK/LICENSE" "$CLDR/LICENSE" || fail "could not download CLDR's LICENSE at $CLDR_TAG"
curl -fsSL -o "$WORK/tzdata.tar.gz" "$TZ_URL" || fail "could not download tzdata$TZDATA.tar.gz"
mkdir "$WORK/tz"
# shellcheck disable=SC2086 # the file names are words
tar -xzf "$WORK/tzdata.tar.gz" -C "$WORK/tz" $TZ_FILES || fail "tzdata$TZDATA.tar.gz lacks a data file"
[ -s "$WORK/LICENSE" ] || fail "CLDR's LICENSE is empty"

# The two versions CLDR's mapping names, as the header quotes them.
VERSIONS="$(awk '
    /<mapTimezones / {
        if (match($0, /typeVersion="[^"]*"/)) type = substr($0, RSTART + 13, RLENGTH - 14)
        if (match($0, /otherVersion="[^"]*"/)) other = substr($0, RSTART + 14, RLENGTH - 15)
    }
    END {
        if (type == "" || other == "") exit 1
        printf "typeVersion %s, otherVersion %s", type, other
    }' "$WORK/windowsZones.xml")" || fail "windowsZones.xml names no typeVersion or otherVersion"

# CLDR's entries: one per name of each mapZone's space-separated type, with its Windows name.
awk '
    function bad(what) { printf "update-windows-zones: windowsZones.xml: %s\n", what > "/dev/stderr"; failed = 1; exit 1 }
    /<mapZone / {
        if (!match($0, /other="[^"]*"/)) bad("a mapZone without other: " $0)
        windows = substr($0, RSTART + 7, RLENGTH - 8)
        if (!match($0, /type="[^"]*"/)) bad("a mapZone without type: " $0)
        types = substr($0, RSTART + 6, RLENGTH - 7)
        if (windows !~ /^[A-Za-z0-9][A-Za-z0-9 .()+-]*[A-Za-z0-9)]$/) bad("an unexpected Windows name: " windows)
        count = split(types, names, " ")
        for (i = 1; i <= count; i++) {
            name = names[i]
            if (name == "") continue
            if (name !~ /^[A-Za-z0-9_+\/-]+$/) bad("an unexpected zone name: " name)
            entries++
            if ((name in zone) && zone[name] != windows) bad(name " has two Windows names: " zone[name] " and " windows)
            zone[name] = windows
        }
    }
    END {
        if (failed) exit 1
        if (entries == 0) bad("no mapZone entries")
        for (name in zone) print name "\t" zone[name]
    }' "$WORK/windowsZones.xml" > "$WORK/cldr.tsv"

# CLDR's rows without those on DROPS, each of which must still read as listed there.
printf '%s\n' "$DROPS" > "$WORK/drops.txt"
awk -v drops="$WORK/drops.txt" -v dropped="$WORK/dropped.txt" '
    function bad(what) { printf "update-windows-zones: %s\n", what > "/dev/stderr"; failed = 1; exit 1 }
    FILENAME == drops { split($0, field, "|"); stale[field[1]] = field[2]; why[field[1]] = field[3]; next }
    {
        tab = index($0, "\t"); name = substr($0, 1, tab - 1); windows = substr($0, tab + 1)
        if (!(name in stale)) { print; next }
        if (windows != stale[name]) bad(name " now has " windows " in CLDR; look at DROPS again")
        found[name] = 1
        printf "dropped %s (%s): %s\n", name, windows, why[name] > dropped
    }
    END {
        if (failed) exit 1
        for (name in stale) if (!(name in found)) bad(name " is on DROPS but not in CLDR; look at DROPS again")
    }' "$WORK/drops.txt" "$WORK/cldr.tsv" > "$WORK/kept.tsv"

# The closure under the tz database's links, checked against its Zone and Link names. A dropped
# name is never offered a Windows name through a link.
(cd "$WORK/tz" && awk -v release="$TZDATA" -v drops="$WORK/drops.txt" -v kept="$WORK/kept.tsv" '
    function bad(what) { printf "update-windows-zones: %s\n", what > "/dev/stderr"; failed = 1; exit 1 }
    function offer(from, to) {
        if (!(from in zone) || (to in zone) || (to in barred)) return
        if ((to in offered) && offered[to] != zone[from]) bad(to " is offered two Windows names in one round: " offered[to] " and " zone[from])
        offered[to] = zone[from]
    }
    FILENAME == drops { split($0, field, "|"); barred[field[1]] = 1; next }
    FILENAME == kept {
        tab = index($0, "\t")
        zone[substr($0, 1, tab - 1)] = substr($0, tab + 1)
        next
    }
    {
        sub(/#.*/, "")
        $0 = $0
        if ($1 == "Zone") known[$2] = 1
        if ($1 == "Link") { known[$3] = 1; links++; target[links] = $2; alias[links] = $3 }
    }
    END {
        if (failed) exit 1
        if (links == 0) bad("the tz database " release " has no Link lines")
        do {
            split("", offered)
            for (i = 1; i <= links; i++) { offer(target[i], alias[i]); offer(alias[i], target[i]) }
            added = 0
            for (name in offered) { zone[name] = offered[name]; added++ }
        } while (added > 0)
        for (name in zone) {
            if (!(name in known)) bad(name " is not a Zone or Link of the tz database " release)
            lower = tolower(name)
            if (lower in seen) bad(name " and " seen[lower] " differ only in case")
            seen[lower] = name
            print lower "\t" name "\t" zone[name]
        }
    }' "$WORK/drops.txt" "$WORK/kept.tsv" $TZ_FILES) > "$WORK/table.tsv" || exit 1

{
    printf '# generated by scripts/update-windows-zones.sh from Unicode CLDR %s' "$CLDR_TAG"
    printf ' (common/supplemental/windowsZones.xml, %s) and the tz database %s; do not edit\n' \
        "$VERSIONS" "$TZDATA"
    awk '{ sub(/[ \t\r]+$/, ""); if ($0 == "") print "#"; else print "# " $0 }' "$WORK/LICENSE"
    printf '# tz database: public domain\n'
    # Sort byte-wise on the lowercased name, the order the lookup's binary search needs.
    LC_ALL=C sort -t "$TAB" -k1,1 "$WORK/table.tsv" | cut -f2-
} > "$TMP"
mv "$TMP" "$OUT"
cat "$WORK/dropped.txt"
printf 'wrote %s (%s zones)\n' "$OUT" "$(grep -vc '^#' "$OUT")"
