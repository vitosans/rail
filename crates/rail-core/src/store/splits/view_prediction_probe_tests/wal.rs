//! In-call snapshots on the actual production and candidate count bodies.
use super::*;
use fixture::{Pair, expected, list_oracle};

const PHASES: [CountPhase; 4] = [
    CountPhase::HeaderRead,
    CountPhase::IdsRead,
    CountPhase::BeforeAggregate,
    CountPhase::FirstAggregateRow,
];
const CHANGES: [&str; 4] = [
    "UPDATE split_runtime SET ready=0",
    "UPDATE split_definitions SET enabled=0",
    "thread-aba",
    "account-aba",
];

pub(super) fn run() -> usize {
    let cases = interleavings() + owned_errors() + caller_writes() + invalid_ids();
    println!(
        "prediction_probe_wal cases={cases} boundaries=4 arms=2 api_owned=true caller_unpinned=true caller_writes_retained=true"
    );
    cases
}

fn interleavings() -> usize {
    let mut cases = 0;
    for phase in PHASES {
        for change in CHANGES {
            for caller_owned in [false, true] {
                let pair = Pair::new(false);
                for arm in 0..2 {
                    interleave(&pair, arm, phase, change, caller_owned);
                    cases += 1;
                }
            }
        }
    }
    cases
}

fn interleave(pair: &Pair, arm: usize, phase: CountPhase, change: &str, caller: bool) {
    let reader = Store::open_reader(&pair.paths[arm]).unwrap();
    let writer = &pair.stores[arm].conn;
    assert_wal(&reader.conn);
    assert_wal(writer);
    let old = expected(&pair.config, &[1, 2], 7, 7, true);
    begin_if_caller(&reader.conn, caller);
    let mut seen = Vec::new();
    let mut commits = 0;
    let actual = phased_counts(&reader.conn, arm, |conn, current| {
        assert!(!conn.is_autocommit(), "{phase:?} arm={arm}");
        seen.push(current);
        if current == phase {
            cases::raw_change(writer, change);
            assert!(writer.is_autocommit());
            commits += 1;
        }
        Ok(())
    });
    assert_eq!(seen, PHASES);
    assert_eq!(commits, 1);
    assert_eq!(actual, old, "{phase:?} {change} arm={arm} caller={caller}");
    assert_eq!(reader.conn.is_autocommit(), !caller);
    if caller {
        assert_eq!(plain_counts(&reader.conn, arm), old);
        reader.conn.execute_batch("COMMIT").unwrap();
    }
    let fresh = changed_response(&pair.config, change);
    assert_eq!(list_oracle(writer, &[1, 2]), fresh);
    assert_eq!(plain_counts(&reader.conn, arm), fresh);
    assert_ne!(fresh, old);
    assert!(reader.conn.is_autocommit());
}

fn changed_response(config: &SplitSnapshot, change: &str) -> Result<SplitCounts> {
    let (unsorted, count) = match change {
        "UPDATE split_runtime SET ready=0" => (3, None),
        "UPDATE split_definitions SET enabled=0" => (3, Some(0)),
        "thread-aba" => (1, Some(2)),
        "account-aba" => (1, Some(1)),
        _ => panic!("unknown WAL fixture mutation"),
    };
    Ok(SplitCounts {
        unsorted: Some(unsorted),
        splits: config.definitions.iter().map(|d| (d.id, count)).collect(),
    })
}

fn owned_errors() -> usize {
    let mut cases = 0;
    for phase in PHASES {
        let pair = Pair::new(false);
        for arm in 0..2 {
            let reader = Store::open_reader(&pair.paths[arm]).unwrap();
            let mut hits = 0;
            assert!(reader.conn.is_autocommit());
            let result = phased_counts(&reader.conn, arm, |conn, current| {
                fail_at(conn, current, phase, &mut hits)
            });
            assert_eq!(result, Err(injected_error()));
            assert_eq!(hits, 1);
            assert!(reader.conn.is_autocommit());
            assert_eq!(
                plain_counts(&reader.conn, arm),
                expected(&pair.config, &[1, 2], 7, 7, true)
            );
            cases += 1;
        }
    }
    cases
}

fn caller_writes() -> usize {
    let mut cases = 0;
    for phase in PHASES {
        for fail in [false, true] {
            let pair = Pair::new(false);
            for arm in 0..2 {
                retain_caller_write(&pair, arm, phase, fail);
                cases += 1;
            }
        }
    }
    cases
}

fn retain_caller_write(pair: &Pair, arm: usize, phase: CountPhase, fail: bool) {
    let conn = &pair.stores[arm].conn;
    let observer = Store::open_reader(&pair.paths[arm]).unwrap();
    let before = unread(conn);
    conn.execute_batch("BEGIN; UPDATE threads SET unread_count=91 WHERE id=3")
        .unwrap();
    let mut hits = 0;
    let actual = phased_counts(conn, arm, |conn, current| {
        assert!(!conn.is_autocommit());
        if current == phase {
            hits += 1;
            if fail {
                return Err(injected_error());
            }
        }
        Ok(())
    });
    let wanted = if fail {
        Err(injected_error())
    } else {
        expected(&pair.config, &[1, 2], 7, 7, true)
    };
    assert_eq!(actual, wanted);
    assert_eq!(hits, 1);
    assert!(!conn.is_autocommit());
    assert_eq!(unread(conn), 91);
    assert_eq!(
        unread(&observer.conn),
        before,
        "API must not commit caller writes"
    );
    conn.execute_batch("ROLLBACK").unwrap();
    assert!(conn.is_autocommit());
    assert_eq!(unread(conn), before);
}

fn invalid_ids() -> usize {
    let mut cases = 0;
    for caller in [false, true] {
        let pair = Pair::new(false);
        pair.both(
            "PRAGMA foreign_keys=OFF; UPDATE split_definitions SET id='invalid' WHERE position=0",
        );
        for (arm, path) in pair.paths.iter().enumerate() {
            let reader = Store::open_reader(path).unwrap();
            begin_if_caller(&reader.conn, caller);
            let mut seen = Vec::new();
            let actual = phased_counts(&reader.conn, arm, |conn, phase| {
                assert!(!conn.is_autocommit());
                seen.push(phase);
                Ok(())
            });
            assert_eq!(actual, Err(SplitStoreError::InvalidInput));
            assert_eq!(seen, [CountPhase::HeaderRead, CountPhase::IdsRead]);
            assert_eq!(reader.conn.is_autocommit(), !caller);
            if caller {
                reader.conn.execute_batch("ROLLBACK").unwrap();
            }
            assert!(reader.conn.is_autocommit());
            cases += 1;
        }
    }
    cases
}

fn fail_at(
    conn: &Connection,
    current: CountPhase,
    selected: CountPhase,
    hits: &mut usize,
) -> Result<()> {
    assert!(!conn.is_autocommit());
    if current == selected {
        *hits += 1;
        return Err(injected_error());
    }
    Ok(())
}

fn injected_error() -> SplitStoreError {
    SplitStoreError::Storage(ErrorClass::Permanent)
}

fn phased_counts(
    conn: &Connection,
    arm: usize,
    checkpoint: impl FnMut(&Connection, CountPhase) -> Result<()>,
) -> Result<SplitCounts> {
    if arm == 0 {
        counts_with_phase(conn, &[1, 2], checkpoint)
    } else {
        candidate_counts_with_phase(conn, &[1, 2], checkpoint)
    }
}

fn plain_counts(conn: &Connection, arm: usize) -> Result<SplitCounts> {
    if arm == 0 {
        counts(conn, &[1, 2])
    } else {
        candidate_counts(conn, &[1, 2])
    }
}

fn begin_if_caller(conn: &Connection, caller: bool) {
    assert!(conn.is_autocommit());
    if caller {
        conn.execute_batch("BEGIN").unwrap();
        // No read pins this transaction before the actual count body.
        assert!(!conn.is_autocommit());
    }
}

fn unread(conn: &Connection) -> i64 {
    conn.query_row("SELECT unread_count FROM threads WHERE id=3", [], |row| {
        row.get(0)
    })
    .unwrap()
}

fn assert_wal(conn: &Connection) {
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode.to_ascii_lowercase(), "wal");
}
