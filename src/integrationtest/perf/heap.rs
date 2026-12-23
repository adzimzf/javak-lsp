//! Memory: the bytes that each step asks the allocator for, the peak of the
//! heap, and the memory that the system keeps for the server.
//!
//! `heap_counter.rs`, loaded into the server, counts the first two. In one
//! session it counted 3,467,489,919 bytes and Valgrind's DHAT counted
//! 3,467,532,589, but DHAT made that session more than ten times longer.
//!
//! The server runs here with one glibc arena (`MALLOC_ARENA_MAX=1`). With
//! glibc's own number the threads share the arenas by chance, and the
//! resident memory of the same binary differed by 17 % between two runs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::player::{Binary, Pace, Player, Step};
use super::project::Project;
use super::verdict::{Measured, Metric, Scenario};

/// A longer quiet than the timed runs have: this one plays each step once,
/// beside the runs under Callgrind.
const PACE: Pace = Pace {
    patience: Duration::from_secs(120),
    quiet: Duration::from_millis(100),
};
const COUNTER_SOURCE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/integrationtest/perf/heap_counter.rs"
);
/// The counters in the file: allocated, live, peak.
const COUNTERS: usize = 3;

/// How often the server is started to count the start. Its threads read the
/// project at the same time, and in some starts of the same binary they
/// allocate up to 4 % more than in the others. The least of the starts is
/// what is compared.
const STARTS: usize = 5;

const STEPS: &[Step] = &[
    Step::Open(0),
    Step::Definition(1),
    Step::Definition(2),
    Step::Definition(13),
    Step::AfterDot(1),
    Step::AfterDot(2),
    Step::AfterDot(13),
    Step::AfterLetters(4),
    Step::AfterLetters(5),
    Step::AfterLetters(16),
    Step::Edit(7),
    Step::KotlinEdit(0),
    Step::KotlinEdit(1),
];

/// Compiles the counter to `library`.
pub(super) fn build_counter(library: &Path) -> Result<(), String> {
    let compiler = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let output = std::process::Command::new(&compiler)
        .args(["--edition=2024", "--crate-type=cdylib"])
        .args(["-Copt-level=2", "-Cpanic=abort", "-o"])
        .arg(library)
        .arg(COUNTER_SOURCE)
        .output()
        .map_err(|error| format!("`{compiler}` does not start: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "the heap counter does not compile: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

pub(super) async fn count(
    counter: PathBuf,
    binary: Binary,
    project: &Project,
    out: PathBuf,
) -> Result<Measured, String> {
    let log = out.join("heap.log");
    let mut least = f64::INFINITY;
    let mut last = None;
    for start in 0..STARTS {
        // The server before it stops now, and could still write to its file.
        drop(last.take());
        let file = out.join(format!("heap-{start}.counters"));
        std::fs::write(&file, [0; COUNTERS * 8])
            .map_err(|error| format!("{} is not writable: {error}", file.display()))?;
        let environment = [
            ("LD_PRELOAD".to_owned(), counter.display().to_string()),
            (
                "JAVAK_PERF_HEAP_FILE".to_owned(),
                file.display().to_string(),
            ),
            ("MALLOC_ARENA_MAX".to_owned(), "1".to_owned()),
        ];
        let player = Player::start(&binary, &[], &environment, project, &log, PACE).await?;
        let [allocated, _, _] = read(&file)?;
        least = least.min(allocated);
        last = Some((player, file));
    }
    let (mut player, file) = last.ok_or("no server was started")?;
    let mut measured = Measured::default();
    let [mut before, _, _] = read(&file)?;
    measured.add(Scenario::Start, Metric::Allocated, least);
    measured.add(Scenario::Start, Metric::Resident, resident(&player)?);
    for step in STEPS {
        player.play(*step).await?;
        let [allocated, _, _] = read(&file)?;
        // The first Kotlin step opens the file too.
        if *step != Step::KotlinEdit(0) {
            measured.add(step.scenario(), Metric::Allocated, allocated - before);
        }
        before = allocated;
    }
    let [_, _, peak] = read(&file)?;
    measured.add(Scenario::Whole, Metric::PeakHeap, peak);
    measured.add(Scenario::Whole, Metric::Resident, resident(&player)?);
    Ok(measured)
}

fn read(file: &Path) -> Result<[f64; COUNTERS], String> {
    let bytes = std::fs::read(file)
        .map_err(|error| format!("{} is not readable: {error}", file.display()))?;
    counters_in(&bytes)
}

/// A server with another allocator than glibc's, or one that is linked
/// statically, never fills the counters: that is an error, not 0 bytes.
fn counters_in(bytes: &[u8]) -> Result<[f64; COUNTERS], String> {
    let mut counters = [0.0; COUNTERS];
    for (counter, bytes) in counters.iter_mut().zip(bytes.chunks_exact(8)) {
        let bytes = bytes.try_into().expect("a counter has 8 bytes");
        *counter = i64::from_ne_bytes(bytes) as f64;
    }
    if counters[0] <= 0.0 {
        return Err("the server did not use glibc's allocator, so its heap is unknown".to_owned());
    }
    Ok(counters)
}

/// The bytes of the server that are in memory now.
fn resident(player: &Player) -> Result<f64, String> {
    let file = format!("/proc/{}/status", player.process());
    let status = std::fs::read_to_string(&file)
        .map_err(|error| format!("{file} is not readable: {error}"))?;
    resident_in(&status).ok_or_else(|| format!("{file} has no VmRSS"))
}

fn resident_in(status: &str) -> Option<f64> {
    let value = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kibibytes: f64 = value.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kibibytes * 1024.0)
}

#[test]
fn the_resident_memory_is_read() {
    let status = "Name:\tjavak-lsp\nVmHWM:\t  30 kB\nVmRSS:\t   20 kB\n";
    assert_eq!(resident_in(status), Some(20480.0));
    assert_eq!(resident_in("Name:\tzombie\n"), None);
}

#[test]
fn a_heap_that_was_not_counted_is_an_error() {
    assert!(counters_in(&[0; COUNTERS * 8]).is_err());
    let counted: Vec<u8> = [7_i64, 5, 6].iter().flat_map(|n| n.to_ne_bytes()).collect();
    assert_eq!(counters_in(&counted), Ok([7.0, 5.0, 6.0]));
}

/// The counter agrees with what a small program is known to allocate.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn the_counter_counts_a_program() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let path = |name: &str| directory.path().join(name);
    build_counter(&path("counter.so")).expect("the counter compiles");
    let source = "fn main() { for _ in 0..10 { std::hint::black_box(vec![1u8; 1 << 20]); } }";
    std::fs::write(path("program.rs"), source).expect("the program is writable");
    let compiled = std::process::Command::new("rustc")
        .arg(path("program.rs"))
        .arg("-o")
        .arg(path("program"))
        .status();
    assert!(compiled.is_ok_and(|status| status.success()));
    std::fs::write(path("counters"), [0; COUNTERS * 8]).expect("the counters are writable");
    let ran = std::process::Command::new(path("program"))
        .env("LD_PRELOAD", path("counter.so"))
        .env("JAVAK_PERF_HEAP_FILE", path("counters"))
        .status();
    assert!(ran.is_ok_and(|status| status.success()));
    let [allocated, live, peak] = read(&path("counters")).expect("the heap was counted");
    let mib = f64::from(1 << 20);
    assert!((10.0..10.1).contains(&(allocated / mib)), "{allocated}");
    assert!((1.0..1.1).contains(&(peak / mib)), "{peak}");
    assert!((0.0..0.1).contains(&(live / mib)), "{live}");
}
