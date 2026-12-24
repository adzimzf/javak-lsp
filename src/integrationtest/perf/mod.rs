//! Whether a change makes the server slower, larger or hungrier for CPU: a
//! binary with the change against a binary of `main`, in about a minute.
//!
//! ```text
//! JAVAK_PERF=1 JAVAK_PERF_MAIN=<binary> JAVAK_PERF_CHANGE=<binary> \
//!     cargo test --lib integrationtest::perf::a_change_costs_no_more_than_main \
//!     -- --exact --nocapture
//! ```
//!
//! Both are release binaries. The run ends with a table, one line for each
//! scenario and metric, and the reason of each failure. It fails when a row
//! is over its limit ([`verdict`]), and also when a row could not be
//! measured: valgrind is missing, a server stopped, or an answer was empty,
//! an error or wrong. The values of `main` are always measured in the same
//! run, never read from a file. A time that is over its limit is measured a
//! second time, and fails when it is over it both times. Memory that is over
//! its limit is measured in 4 more sessions, and fails when the mean of all 5
//! is over it.
//!
//! | Variable | Meaning |
//! | --- | --- |
//! | `JAVAK_PERF=1` | run at all |
//! | `JAVAK_PERF_MAIN`, `JAVAK_PERF_CHANGE` | the two binaries |
//! | `JAVAK_PERF_MAIN_ENV`, `JAVAK_PERF_CHANGE_ENV` | what is set for that server only, `NAME=value,NAME=value` |
//! | `JAVAK_PERF_OUT` | where the report, the profiles and the logs go (`target/perf`) |
//!
//! The servers read a fixed project ([`project`]) and the JDK sources of the
//! harness. They find no build tool, no login shell and no JDK of the
//! machine. The same steps ([`player`]) are played for each metric:
//!
//! - CPU ([`callgrind`]): instructions, which stay the same on a busy
//!   machine. It is the main signal.
//! - Memory ([`heap`]): allocated bytes, peak heap and resident memory.
//! - Speed ([`timing`]): real time. An instruction count does not show that
//!   an answer waits, for example for the diagnostics of the same edit.
//!
//! What a server does after its answer counts for the step that caused it,
//! because each step ends when no thread of the server works. Only work that
//! a timer starts later than that (after 200 ms for CPU, 100 ms for memory)
//! can count for the next step.
//!
//! Only the server's own process is measured. The CPU and the memory of a
//! program that it starts are in no row: Callgrind does not follow it, and
//! the heap counter leaves it out. So a change that moves work into another
//! process looks cheaper than it is.
//!
//! To see where the instructions of a step went, use
//! `callgrind_annotate target/perf/change/Edit-7-.callgrind`, and the same
//! file below `main`.
//!
//! It needs Linux with glibc, valgrind on the `PATH` and `rustc`.

mod callgrind;
mod heap;
mod player;
mod project;
mod timing;
mod verdict;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use super::cases::asked_for;
use callgrind::Valgrind;
use player::Binary;
use project::Project;
use verdict::Measured;

const RUN_VARIABLE: &str = "JAVAK_PERF";
/// The two binaries, in the order in which everything here has them.
const SIDES: [&str; 2] = ["main", "change"];
/// How often the memory is measured again when it is over its limit.
const MORE_SESSIONS: usize = 4;

#[test]
fn a_change_costs_no_more_than_main() {
    if !asked_for(RUN_VARIABLE) {
        eprintln!(
            "perf: skipped, set {RUN_VARIABLE}=1, {} and {} to compare two binaries",
            variable("main"),
            variable("change")
        );
        return;
    }
    let read = |name: &str| std::env::var(name).ok();
    let [main, change] = SIDES
        .map(|side| binary(side, read).unwrap_or_else(|error| panic!("perf: not run: {error}")));
    let out = output_directory();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a tokio runtime");
    let verdict = runtime.block_on(compare([main, change], &out));
    println!("{}", verdict.report);
    std::fs::write(out.join("report.txt"), &verdict.report).expect("the report is writable");
    println!(
        "The profiles and the servers' logs are in {}",
        out.display()
    );
    assert!(
        verdict.failures.is_empty(),
        "perf: the change is worse than main, or was not measured ({} reason(s), listed above)",
        verdict.failures.len()
    );
}

/// `JAVAK_PERF_MAIN` or `JAVAK_PERF_CHANGE`.
fn variable(side: &str) -> String {
    format!("{RUN_VARIABLE}_{}", side.to_uppercase())
}

fn binary(side: &str, read: impl Fn(&str) -> Option<String>) -> Result<Binary, String> {
    let name = variable(side);
    let path = read(&name)
        .filter(|path| !path.trim().is_empty())
        .ok_or_else(|| format!("{name} must be the path of a javak-lsp binary"))?;
    let path = std::fs::canonicalize(path.trim())
        .map_err(|error| format!("{name}={path} is not readable: {error}"))?;
    let environment = read(&format!("{name}_ENV")).unwrap_or_default();
    let environment = environment
        .split(',')
        .map(str::trim)
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair
                .split_once('=')
                .ok_or_else(|| format!("{name}_ENV: `{pair}` is not NAME=value"))?;
            Ok((key.to_owned(), value.to_owned()))
        })
        .collect::<Result<_, String>>()?;
    Ok(Binary { path, environment })
}

/// An empty directory for each side, below `target/perf` or
/// `JAVAK_PERF_OUT`. Only what an earlier run made there is removed.
fn output_directory() -> PathBuf {
    let out = std::env::var("JAVAK_PERF_OUT").map_or_else(
        |_| Path::new(env!("CARGO_MANIFEST_DIR")).join("target/perf"),
        PathBuf::from,
    );
    for side in SIDES {
        let directory = out.join(side);
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("the output directory is writable");
    }
    std::fs::canonicalize(&out).expect("the output directory is there")
}

async fn compare(binaries: [Binary; 2], out: &Path) -> verdict::Verdict {
    let started = Instant::now();
    let project = Arc::new(Project::new());
    let mut measured = [Measured::default(), Measured::default()];
    let mut errors = Vec::new();
    for (side, binary) in SIDES.iter().zip(&binaries) {
        println!("{side}: {}", binary.path.display());
    }
    let same = |file: &Binary| std::fs::read(&file.path).ok();
    if binaries[0].environment == binaries[1].environment
        && same(&binaries[0]) == same(&binaries[1])
    {
        println!("note: the two binaries are identical, so nothing was changed or built");
    }

    let binaries = match copies(&binaries, out) {
        Ok(copies) => copies,
        Err(error) => {
            let nothing = Measured::default();
            return verdict::verdict(&nothing, &nothing, &[error]);
        }
    };

    // The counts do not depend on how busy the machine is, so all of them
    // are made at the same time.
    let mut counts: Vec<(usize, &str, Part<Measured>)> = Vec::new();
    let valgrind = Valgrind::find(std::env::var_os("PATH").as_deref());
    if let Err(error) = &valgrind {
        errors.push(error.clone());
    }
    let counter = out.join("heap_counter.so");
    let counter = heap::build_counter(&counter).map(|()| counter);
    if let Err(error) = &counter {
        errors.push(error.clone());
    }
    for (side, binary) in binaries.iter().enumerate() {
        let directory = out.join(SIDES[side]);
        if let Ok(valgrind) = &valgrind {
            for plan in &callgrind::PLANS {
                let (valgrind, binary) = (valgrind.clone(), binary.clone());
                let (project, out) = (Arc::clone(&project), directory.clone());
                counts.push((
                    side,
                    plan.what,
                    tokio::spawn(async move {
                        callgrind::count(valgrind, binary, &project, plan, out).await
                    }),
                ));
            }
        }
        if let Ok(counter) = &counter {
            counts.push((side, "heap", heap_of(counter, binary, &project, directory)));
        }
    }
    for (side, what, count) in counts {
        match result_of(count).await {
            Ok(values) => measured[side].join(values),
            Err(error) => errors.push(format!("{}, {what}: {error}", SIDES[side])),
        }
    }
    if let (Ok(counter), Some(why)) = (&counter, verdict::memory_needs_another_look(&measured)) {
        println!("note: {why}");
        for _ in 0..MORE_SESSIONS {
            let sessions = [0, 1].map(|side| {
                let directory = out.join(SIDES[side]);
                heap_of(counter, &binaries[side], &project, directory)
            });
            for (side, session) in sessions.into_iter().enumerate() {
                match result_of(session).await {
                    Ok(values) => measured[side].join(values),
                    Err(error) => {
                        errors.push(format!("{}, heap, measured again: {error}", SIDES[side]));
                    }
                }
            }
        }
    }
    let counted = started.elapsed();

    // The times do, so nothing else runs now.
    let binaries = Arc::new(binaries);
    match timed(&binaries, &project, out).await {
        Ok(mut times) => {
            if let Some(why) = verdict::times_need_another_look(&times) {
                println!("note: {why}");
                match timed(&binaries, &project, out).await {
                    Ok(again) => times = verdict::calmer(times, again),
                    Err(error) => errors.push(format!("time, measured again: {error}")),
                }
            }
            for (all, times) in measured.iter_mut().zip(times) {
                all.join(times);
            }
        }
        Err(error) => errors.push(format!("time: {error}")),
    }
    println!(
        "measured in {:.0} s: CPU and heap {:.0} s, time {:.0} s\n",
        started.elapsed().as_secs_f64(),
        counted.as_secs_f64(),
        (started.elapsed() - counted).as_secs_f64()
    );
    let [main, change] = measured;
    let values = main.listed(SIDES[0]) + &change.listed(SIDES[1]);
    std::fs::write(out.join("values.txt"), values).expect("the values are writable");
    verdict::verdict(&main, &change, &errors)
}

/// Both binaries, copied in the same way one after the other. How much of a
/// binary the system keeps in memory depends on how its file was written:
/// one that `cp` had made took 2.7 MB more than the same one from the linker.
fn copies(binaries: &[Binary; 2], out: &Path) -> Result<[Binary; 2], String> {
    let mut copies = binaries.clone();
    for (side, copy) in SIDES.iter().zip(&mut copies) {
        let path = out.join(side).join("javak-lsp");
        std::fs::copy(&copy.path, &path)
            .map_err(|error| format!("{} is not copied: {error}", copy.path.display()))?;
        copy.path = path;
    }
    Ok(copies)
}

fn heap_of(
    counter: &Path,
    binary: &Binary,
    project: &Arc<Project>,
    out: PathBuf,
) -> Part<Measured> {
    let (counter, binary) = (counter.to_owned(), binary.clone());
    let project = Arc::clone(project);
    tokio::spawn(async move { heap::count(counter, binary, &project, out).await })
}

async fn timed(
    binaries: &Arc<[Binary; 2]>,
    project: &Arc<Project>,
    out: &Path,
) -> Result<[Measured; 2], String> {
    let (binaries, project) = (Arc::clone(binaries), Arc::clone(project));
    let out = out.to_owned();
    let part: Part<[Measured; 2]> = tokio::spawn(async move {
        let [main, change] = &*binaries;
        timing::measure(main, change, &project, out).await
    });
    result_of(part).await
}

type Part<T> = tokio::task::JoinHandle<Result<T, String>>;

/// The result of `part`. The session panics when its server dies, and that
/// is a failure of this part, with its reason.
async fn result_of<T>(part: Part<T>) -> Result<T, String> {
    part.await.unwrap_or_else(|error| {
        let reason = error.try_into_panic().ok().and_then(|panic| {
            panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
        });
        Err(reason.unwrap_or_else(|| "the measurement stopped".to_owned()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_binary_is_read_from_its_variables() {
        let read = |name: &str| match name {
            "JAVAK_PERF_MAIN" => Some("/".to_owned()),
            "JAVAK_PERF_MAIN_ENV" => Some("A=1, B=x=y".to_owned()),
            _ => None,
        };
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        assert_eq!(
            binary("main", read),
            Ok(Binary {
                path: PathBuf::from("/"),
                environment: vec![pair("A", "1"), pair("B", "x=y")],
            })
        );
    }

    #[test]
    fn a_binary_that_is_not_there_is_an_error() {
        let missing = binary("change", |_| None);
        assert!(missing.is_err_and(|error| error.contains("JAVAK_PERF_CHANGE must be")));
        let wrong = binary("main", |_| Some("/no/such/file".to_owned()));
        assert!(wrong.is_err_and(|error| error.contains("/no/such/file is not readable")));
    }

    #[test]
    fn a_part_that_panics_is_an_error_with_its_reason() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let result = runtime.block_on(async {
            let part: Part<()> = tokio::spawn(async { panic!("the server went away") });
            result_of(part).await
        });
        assert_eq!(result, Err("the server went away".to_owned()));
    }

    /// A server that stops at once fails every row, and says why.
    #[test]
    fn a_broken_server_does_not_pass() {
        let out = tempfile::tempdir().expect("a temporary directory");
        for side in SIDES {
            std::fs::create_dir(out.path().join(side)).expect("a directory");
        }
        let broken = Binary {
            path: PathBuf::from("/bin/true"),
            environment: Vec::new(),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let verdict = runtime.block_on(compare([broken.clone(), broken], out.path()));
        assert!(!verdict.failures.is_empty());
        assert!(verdict.report.contains("rows are not measured"));
        assert!(!verdict.report.contains("PASS"));
    }
}
