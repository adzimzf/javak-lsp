//! Memory: the bytes that each step asks the allocator for, the peak of the
//! heap, and the memory that the system keeps for the server.
//!
//! `heap_counter.rs`, loaded into the server, counts the first two. In one
//! session it counted 3,467,462,335 allocated bytes and Valgrind's DHAT
//! counted 3,467,530,901, but DHAT made that session more than ten times
//! longer. Its peak is higher than DHAT's (41.4 MB against 34.4 MB), because
//! it counts the blocks as glibc rounds them and DHAT as they were asked for.
//!
//! It counts the server's own process. A program that the server starts, or
//! a child that it only forks, is not counted.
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
/// The file: the counters and the process that counts in them.
const FILE_SIZE: usize = (COUNTERS + 1) * 8;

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
    let file = out.join("heap.counters");
    // A new file, and not the old one cut to zeros: the server of a session
    // before can still stop, and it has the old one.
    let _ = std::fs::remove_file(&file);
    std::fs::write(&file, [0; FILE_SIZE])
        .map_err(|error| format!("{} is not writable: {error}", file.display()))?;
    let environment = [
        ("LD_PRELOAD".to_owned(), counter.display().to_string()),
        (
            "JAVAK_PERF_HEAP_FILE".to_owned(),
            file.display().to_string(),
        ),
        ("MALLOC_ARENA_MAX".to_owned(), "1".to_owned()),
    ];
    let mut player = Player::start(&binary, &[], &environment, project, &log, PACE).await?;
    let process = player.process();
    let mut measured = Measured::default();
    let [mut before, _, _] = read(&file, process)?;
    measured.add(Scenario::Start, Metric::Allocated, before);
    measured.add(Scenario::Start, Metric::Resident, resident(&player)?);
    for step in STEPS {
        player.play(*step).await?;
        let [allocated, _, _] = read(&file, process)?;
        // The first Kotlin step opens the file too.
        if *step != Step::KotlinEdit(0) {
            measured.add(step.scenario(), Metric::Allocated, allocated - before);
        }
        before = allocated;
    }
    let [_, _, peak] = read(&file, process)?;
    measured.add(Scenario::Whole, Metric::PeakHeap, peak);
    measured.add(Scenario::Whole, Metric::Resident, resident(&player)?);
    Ok(measured)
}

fn read(file: &Path, process: u32) -> Result<[f64; COUNTERS], String> {
    let bytes = std::fs::read(file)
        .map_err(|error| format!("{} is not readable: {error}", file.display()))?;
    counters_in(&bytes, process)
}

/// A server with another allocator than glibc's, or one that is linked
/// statically, never fills the counters: that is an error, not 0 bytes. So
/// are the counters of another process than the server.
fn counters_in(bytes: &[u8], process: u32) -> Result<[f64; COUNTERS], String> {
    let mut numbers = bytes
        .chunks_exact(8)
        .map(|number| i64::from_ne_bytes(number.try_into().expect("a counter has 8 bytes")));
    let mut next = || numbers.next().ok_or("the heap counters are cut short");
    let counters = [next()? as f64, next()? as f64, next()? as f64];
    let owner = next()?;
    if owner == 0 || counters[0] <= 0.0 {
        return Err("the server did not use glibc's allocator, so its heap is unknown".to_owned());
    }
    if owner != i64::from(process) {
        return Err(format!(
            "process {owner} counted its heap, and not the server, which is process {process}"
        ));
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
    let file = |numbers: [i64; COUNTERS + 1]| numbers.map(i64::to_ne_bytes).concat();
    assert_eq!(counters_in(&file([7, 5, 6, 42]), 42), Ok([7.0, 5.0, 6.0]));
    for (numbers, reason) in [
        ([0, 0, 0, 0], "did not use glibc's allocator"),
        ([0, 0, 0, 42], "did not use glibc's allocator"),
        ([7, 5, 6, 43], "process 43 counted its heap"),
    ] {
        let error = counters_in(&file(numbers), 42).expect_err("nothing was counted");
        assert!(error.contains(reason), "{error}");
    }
    assert!(counters_in(&[], 42).is_err());
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;

    const MIB: f64 = (1 << 20) as f64;

    /// The allocated, live and peak MiB of a Rust program with this source.
    fn counted(source: &str) -> [f64; COUNTERS] {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = |name: &str| directory.path().join(name);
        build_counter(&path("counter.so")).expect("the counter compiles");
        std::fs::write(path("program.rs"), source).expect("the program is writable");
        let compiled = std::process::Command::new("rustc")
            .arg("--edition=2024")
            .arg(path("program.rs"))
            .arg("-o")
            .arg(path("program"))
            .status();
        assert!(compiled.is_ok_and(|status| status.success()));
        std::fs::write(path("counters"), [0; FILE_SIZE]).expect("the counters are writable");
        let mut program = std::process::Command::new(path("program"))
            .env("LD_PRELOAD", path("counter.so"))
            .env("JAVAK_PERF_HEAP_FILE", path("counters"))
            .spawn()
            .expect("the program starts");
        let process = program.id();
        assert!(program.wait().is_ok_and(|status| status.success()));
        read(&path("counters"), process)
            .expect("the heap was counted")
            .map(|bytes| bytes / MIB)
    }

    fn assert_near(counted: [f64; COUNTERS], expected: [f64; COUNTERS]) {
        for (counted, expected) in counted.into_iter().zip(expected) {
            assert!(
                (counted - expected).abs() < 0.1,
                "{counted} MiB, not {expected}"
            );
        }
    }

    /// The counter agrees with what a small program is known to allocate.
    #[test]
    fn the_counter_counts_a_program() {
        let program = "fn main() { for _ in 0..10 { std::hint::black_box(vec![1u8; 1 << 20]); } }";
        assert_near(counted(program), [10.0, 0.0, 1.0]);
    }

    /// A child must not reset the counters nor add to them, whether it runs
    /// a program (which loads the counter too) or is only forked.
    #[test]
    fn a_child_changes_no_counter() {
        let program = r#"
            unsafe extern "C" {
                fn fork() -> i32;
                fn waitpid(process: i32, status: *mut i32, options: i32) -> i32;
                fn _exit(status: i32) -> !;
            }
            fn take(mib: usize) -> Vec<u8> {
                std::hint::black_box(vec![1u8; mib << 20])
            }
            fn main() {
                if std::env::args().nth(1).is_some() {
                    std::mem::forget(take(50));
                    return;
                }
                std::mem::forget(take(20));
                let program = std::env::current_exe().unwrap();
                let child = std::process::Command::new(program).arg("child").status();
                assert!(child.unwrap().success());
                let mut status = 1;
                unsafe {
                    let child = fork();
                    if child == 0 {
                        std::mem::forget(take(50));
                        _exit(0);
                    }
                    assert!(child > 0 && waitpid(child, &mut status, 0) == child);
                }
                assert_eq!(status, 0);
                drop(take(10));
            }
        "#;
        assert_near(counted(program), [30.0, 20.0, 30.0]);
    }
}
