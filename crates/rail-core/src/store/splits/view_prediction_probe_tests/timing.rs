use super::*;
use fixture::{Pair, hash, list_oracle, signature};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SELECTOR: &str = "store::splits::view::tests::prediction_probe::split_query_prediction_probe_full_api_measurement";
const CHILD: &str = "RAIL_COUNT_PROBE_RESTART_SAMPLE";
const SAMPLES: usize = 30;
const LIMIT_US: u128 = 50_000;
const COHORTS: [&str; 10] = [
    "ordinary",
    "all-current",
    "first",
    "restart",
    "cold-reader",
    "missing-optional",
    "postwriter",
    "all-manual",
    "all-dirty",
    "mixed",
];

#[derive(serde::Serialize, serde::Deserialize)]
struct Sample {
    cohort: String,
    pair: usize,
    order: [usize; 2],
    elapsed_us: [u128; 2],
    setup_us: u128,
    writer_us: [u128; 2],
}

pub(super) fn run() {
    assert_eq!(hash(counts_sql().as_bytes()), BASELINE_SQL_SHA);
    assert_eq!(hash(candidate_sql().as_bytes()), CANDIDATE_SQL_SHA);
    if let Ok(sample) = std::env::var(CHILD) {
        let index: usize = sample.parse().unwrap();
        assert!(index < SAMPLES);
        emit(&fresh("restart", index));
        return;
    }
    println!(
        "prediction_probe_measurement full_api=true os_page_cache=uncontrolled vm_step=retired memory=runner_whole_process_rss no_per_arm_rss_claim=true"
    );
    for cohort in COHORTS {
        let samples = if cohort == "restart" {
            restart()
        } else if [
            "ordinary",
            "all-current",
            "all-manual",
            "all-dirty",
            "mixed",
        ]
        .contains(&cohort)
        {
            warm(cohort)
        } else {
            (0..SAMPLES).map(|i| fresh(cohort, i)).collect()
        };
        report(cohort, &samples);
    }
}

fn configured(cohort: &str) -> Pair {
    let pair = Pair::new(true);
    assert_eq!(
        fixture::population(&pair.stores[0].conn),
        (10000, 20, 200000, 150000, 100000)
    );
    match cohort {
        "all-current" => all_current(&pair),
        "all-manual" => {
            pair.both("UPDATE split_memberships SET kind='included',source='conversation'")
        }
        "all-dirty" => pair.both("UPDATE split_thread_state SET dirty_revision=2"),
        "mixed" => pair.both(
            "UPDATE split_memberships SET source='conversation' WHERE thread_id%3=0;
            UPDATE split_thread_state SET dirty_revision=2 WHERE thread_id%3=1",
        ),
        "missing-optional" => pair.both(
            "DROP INDEX IF EXISTS split_counts_memberships_thread_cover;
            DROP INDEX IF EXISTS split_counts_predictions_thread_cover",
        ),
        _ => {}
    }
    pair
}

fn readers(pair: &Pair) -> [Store; 2] {
    [
        Store::open_reader(&pair.paths[0]).unwrap(),
        Store::open_reader(&pair.paths[1]).unwrap(),
    ]
}

fn fresh(cohort: &str, index: usize) -> Sample {
    let setup = Instant::now();
    let mut pair = configured(cohort);
    let mut writer_us = [0; 2];
    if cohort == "postwriter" {
        for (arm, store) in pair.stores.iter_mut().enumerate() {
            let start = Instant::now();
            store
                .split_write(
                    &SplitWrite::MarkDirty {
                        threads: vec![1],
                        reason: DirtyReason::LocalFilter,
                    },
                    40,
                )
                .unwrap();
            writer_us[arm] = start.elapsed().as_micros();
        }
    }
    let oracle = list_oracle(&pair.stores[0].conn, &[1, 2]);
    let before = pair.stores.each_ref().map(|s| signature(&s.conn));
    let stores = readers(&pair); // No count/list/plan/signature reads on these handles before the timer.
    let setup_us = setup.elapsed().as_micros();
    let sample = measure(cohort, index, &stores, setup_us, writer_us, &oracle);
    for (arm, store) in stores.iter().enumerate() {
        before[arm].assert_same_contents(&signature(&store.conn));
        assert_eq!(store.conn.total_changes(), 0);
        assert!(store.conn.is_autocommit());
    }
    sample
}

fn warm(cohort: &str) -> Vec<Sample> {
    let setup = Instant::now();
    let pair = configured(cohort);
    let oracle = list_oracle(&pair.stores[0].conn, &[1, 2]);
    let before = pair.stores.each_ref().map(|s| signature(&s.conn));
    let stores = readers(&pair);
    let setup_us = setup.elapsed().as_micros();
    for i in 0..3 {
        let sample = measure(cohort, i, &stores, setup_us, [0; 2], &oracle);
        println!(
            "prediction_probe_warmup {}",
            serde_json::to_string(&sample).unwrap()
        );
    }
    let samples = (0..SAMPLES)
        .map(|i| measure(cohort, i, &stores, setup_us, [0; 2], &oracle))
        .collect();
    for (arm, store) in stores.iter().enumerate() {
        before[arm].assert_same_contents(&signature(&store.conn));
        assert_eq!(store.conn.total_changes(), 0);
    }
    samples
}

fn paired_order(index: usize) -> [usize; 2] {
    if index.is_multiple_of(2) {
        [0, 1]
    } else {
        [1, 0]
    }
}

fn measure(
    cohort: &str,
    index: usize,
    stores: &[Store; 2],
    setup_us: u128,
    writer_us: [u128; 2],
    oracle: &Result<SplitCounts>,
) -> Sample {
    let order = paired_order(index);
    let mut elapsed_us = [0; 2];
    let mut results = [None, None];
    for arm in order {
        let start = Instant::now();
        let result = if arm == 0 {
            counts(&stores[arm].conn, &[1, 2])
        } else {
            candidate_counts(&stores[arm].conn, &[1, 2])
        };
        elapsed_us[arm] = start.elapsed().as_micros();
        results[arm] = Some(result);
    }
    assert_eq!(results[0], results[1], "full API Result parity");
    let healthy = results[1]
        .as_ref()
        .unwrap()
        .as_ref()
        .expect("healthy timing candidate must return Ok");
    assert_eq!(healthy.splits.len(), 20);
    assert!(healthy.unsorted.is_some() && healthy.splits.values().all(Option::is_some));
    if cohort == "all-current" {
        assert_eq!(healthy.unsorted, Some(0));
        assert!(healthy.splits.values().all(|n| *n == Some(10000)));
    }
    assert_eq!(
        results[0].as_ref().unwrap(),
        oracle,
        "independent canonical list oracle"
    );
    Sample {
        cohort: cohort.into(),
        pair: index,
        order,
        elapsed_us,
        setup_us,
        writer_us,
    }
}

fn emit(sample: &Sample) {
    println!(
        "prediction_probe_sample {}",
        serde_json::to_string(sample).unwrap()
    );
}

fn all_current(pair: &Pair) {
    pair.both(
        "UPDATE split_thread_state SET completeness='complete';
        INSERT OR IGNORE INTO split_predictions(thread_id,split_id,input_hash,question_hash,
            requested_model,returned_model,probability,computed_at)
        SELECT s.thread_id,d.id,s.input_hash,d.question_hash,'jev-1.14.0','jev-1.14.0',0.9,1
        FROM split_thread_state s CROSS JOIN split_definitions d;
        UPDATE split_predictions SET probability=0.9;
        UPDATE split_memberships SET kind='included',source='jev',probability=0.9,removal_safe=1",
    );
}

fn restart() -> Vec<Sample> {
    (0..SAMPLES).map(|i| {
        let started=Instant::now();
        let mut command=Command::new(std::env::current_exe().unwrap());
        command.args([SELECTOR,"--exact","--ignored","--nocapture","--test-threads=1"])
            .env(CHILD,i.to_string()).stdin(Stdio::null());
        let output=child_output(&mut command);
        assert!(output.status.success(),"restart child failed: {}",String::from_utf8_lossy(&output.stderr));
        let stdout=String::from_utf8(output.stdout).unwrap();
        let records:Vec<_>=stdout.lines().filter_map(|line|
            line.split_once("prediction_probe_sample ").map(|(_,json)|json)).collect();
        assert_eq!(records.len(),1,"one child API pair required");
        let sample:Sample=serde_json::from_str(records[0]).unwrap();
        assert_eq!(sample.pair,i);
        println!("prediction_probe_restart process_total_us={} includes_seed_and_teardown=true child_deadline_seconds=60",started.elapsed().as_micros());
        sample
    }).collect()
}

const CAPTURE_LIMIT: usize = 512 * 1024;

struct OwnedChild {
    child: Child,
    deadline: Instant,
    reaped: bool,
}

impl OwnedChild {
    fn cleanup(&mut self) -> bool {
        if self.reaped {
            return true;
        }
        let _ = self.child.kill();
        let cleanup_deadline = (Instant::now() + Duration::from_secs(2)).min(self.deadline);
        while Instant::now() < cleanup_deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    self.reaped = true;
                    return true;
                }
                Err(error) => {
                    eprintln!("restart cleanup wait error: {error}");
                    return false;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        false
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !self.reaped {
            let reaped = self.cleanup();
            eprintln!(
                "prediction_probe_child_cleanup pid={} reaped={reaped}",
                self.child.id()
            );
        }
    }
}

struct Capture {
    stream: UnixStream,
    bytes: Vec<u8>,
    eof: bool,
}

impl Capture {
    fn new() -> (Self, Stdio) {
        let (reader, writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        (
            Self {
                stream: reader,
                bytes: Vec::new(),
                eof: false,
            },
            Stdio::from(OwnedFd::from(writer)),
        )
    }

    fn drain(&mut self, deadline: Instant) -> std::io::Result<()> {
        let mut buffer = [0_u8; 8192];
        while !self.eof && Instant::now() < deadline {
            match self.stream.read(&mut buffer) {
                Ok(0) => self.eof = true,
                Ok(count) => {
                    if self.bytes.len() + count > CAPTURE_LIMIT {
                        return Err(std::io::Error::other(
                            "restart child exceeded 512 KiB output cap",
                        ));
                    }
                    self.bytes.extend_from_slice(&buffer[..count]);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

fn child_output(command: &mut Command) -> std::process::Output {
    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut stdout, stdout_write) = Capture::new();
    let (mut stderr, stderr_write) = Capture::new();
    command.stdout(stdout_write).stderr(stderr_write);
    let mut child = OwnedChild {
        child: command.spawn().unwrap(),
        deadline,
        reaped: false,
    };
    command.stdout(Stdio::null()).stderr(Stdio::null());
    // Closing command-owned write ends makes capture EOF independent of parent lifetime.
    poll_child(&mut child, &mut stdout, &mut stderr)
}

fn poll_child(
    child: &mut OwnedChild,
    stdout: &mut Capture,
    stderr: &mut Capture,
) -> std::process::Output {
    let capture_deadline = child.deadline - Duration::from_secs(2);
    let mut status = None;
    while Instant::now() < capture_deadline {
        stdout
            .drain(capture_deadline)
            .expect("bounded restart stdout capture");
        stderr
            .drain(capture_deadline)
            .expect("bounded restart stderr capture");
        if status.is_none() {
            status = child.child.try_wait().unwrap();
            child.reaped = status.is_some();
        }
        if let Some(status) = status
            && stdout.eof
            && stderr.eof
        {
            return std::process::Output {
                status,
                stdout: std::mem::take(&mut stdout.bytes),
                stderr: std::mem::take(&mut stderr.bytes),
            };
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let reaped = child.cleanup();
    panic!(
        "restart child/capture exceeded total 60s budget including 2s cleanup: pid={} reaped={reaped} stdout_eof={} stderr_eof={}",
        child.child.id(),
        stdout.eof,
        stderr.eof
    );
}

fn percentile(samples: &[Sample], arm: usize, numerator: usize) -> u128 {
    let mut values: Vec<_> = samples.iter().map(|s| s.elapsed_us[arm]).collect();
    values.sort_unstable();
    values[(values.len() * numerator).div_ceil(100) - 1]
}

fn report(cohort: &str, samples: &[Sample]) {
    assert_eq!(samples.len(), SAMPLES);
    for sample in samples {
        emit(sample);
    }
    let p95 = [percentile(samples, 0, 95), percentile(samples, 1, 95)];
    println!(
        "prediction_probe_percentiles {}",
        serde_json::json!({
            "cohort":cohort,"pairs":samples.len(),"p50_us":[percentile(samples,0,50),percentile(samples,1,50)],
            "p95_us":p95,"method":"nearest-rank","limit_us":LIMIT_US,"full_api":true,
            "timed_accounts":[1,2],"os_page_cache":"uncontrolled","sqlite_cache":if ["ordinary","all-current","all-manual","all-dirty","mixed"].contains(&cohort) {"warm-after-three-pairs"} else {"fresh-reader"}
        })
    );
    assert!(
        p95[1] < LIMIT_US,
        "candidate rejected: {cohort} full API p95={}us >= {LIMIT_US}us; later cohorts unrun, no retry or variant",
        p95[1]
    );
}
