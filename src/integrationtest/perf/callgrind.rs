//! CPU: the instructions of each step, counted by Callgrind.
//!
//! The counters are written out and set to zero after each step, once every
//! thread of the server is idle. Callgrind adds the threads up, so work that
//! a change moves to the background, to another thread or behind the answer
//! still counts for the step that caused it, and does not land on the next.
//! The windows follow each other without a gap.
//!
//! A step on the large file takes about 20 s under Callgrind, so each binary
//! runs twice, at the same time, and each run counts half of the steps. The
//! second run counts only from its first counted step on (`--instr-atstart`):
//! what comes before it is counted in the first run.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::player::{Binary, Pace, Player, Step};
use super::project::Project;
use super::verdict::{Measured, Metric, Scenario};

const PACE: Pace = Pace {
    patience: Duration::from_secs(300),
    quiet: Duration::from_millis(200),
};

/// What one run plays before it counts, and what it counts.
#[derive(Debug)]
pub(super) struct Plan {
    name: &'static str,
    /// What a failure of the run is called.
    pub(super) what: &'static str,
    /// The start of the server is counted too.
    from_start: bool,
    before: &'static [Step],
    counted: &'static [Step],
}

pub(super) const PLANS: [Plan; 2] = [
    Plan {
        name: "open",
        what: "CPU of the start and the open",
        from_start: true,
        before: &[],
        counted: &[
            Step::Open(0),
            Step::Definition(1),
            Step::Definition(2),
            Step::Definition(13),
            Step::AfterLetters(4),
            Step::AfterLetters(5),
            Step::AfterLetters(16),
        ],
    },
    Plan {
        name: "edit",
        what: "CPU of the edits",
        from_start: false,
        before: &[Step::Open(7), Step::KotlinEdit(0)],
        counted: &[
            Step::AfterDot(1),
            Step::AfterDot(2),
            Step::AfterDot(13),
            Step::Edit(7),
            Step::KotlinEdit(1),
        ],
    },
];

/// Valgrind and the tool that gives it commands, looked for once: a server
/// gets no `PATH`.
#[derive(Clone)]
pub(super) struct Valgrind {
    valgrind: PathBuf,
    vgdb: PathBuf,
}

impl Valgrind {
    pub(super) fn find(path: Option<&std::ffi::OsStr>) -> Result<Self, String> {
        let find = |name: &str| {
            std::env::split_paths(path.unwrap_or_default())
                .map(|directory| directory.join(name))
                .find(|file| file.is_file())
                .ok_or_else(|| {
                    format!("`{name}` is not on the PATH: install valgrind to measure the CPU")
                })
        };
        Ok(Self {
            valgrind: find("valgrind")?,
            vgdb: find("vgdb")?,
        })
    }
}

/// Counts the steps of `plan`. The profile of each step stays in `out`, for
/// `callgrind_annotate`.
pub(super) async fn count(
    valgrind: Valgrind,
    binary: Binary,
    project: &Project,
    plan: &Plan,
    out: PathBuf,
) -> Result<Measured, String> {
    let profile = out.join(format!("{}.profile", plan.name));
    // Not in `out`: who copies the results must not wait on a pipe.
    let pipes = tempfile::tempdir().map_err(|error| format!("no temporary directory: {error}"))?;
    let pipe = pipes.path().join("vgdb");
    let on = if plan.from_start { "yes" } else { "no" };
    let wrapper = [
        valgrind.valgrind.display().to_string(),
        "--tool=callgrind".to_owned(),
        format!("--instr-atstart={on}"),
        format!("--callgrind-out-file={}", profile.display()),
        format!("--vgdb-prefix={}", pipe.display()),
    ];
    let log = out.join(format!("{}.callgrind.log", plan.name));
    let mut player = Player::start(&binary, &wrapper, &[], project, &log, PACE).await?;
    let mut control = Control {
        vgdb: valgrind.vgdb,
        pipe,
        process: player.process(),
        profile,
        written: 0,
    };
    let mut measured = Measured::default();
    if plan.from_start {
        let start = out.join("start.callgrind");
        let instructions = control.instructions_since_last(&start).await?;
        measured.add(Scenario::Start, Metric::Instructions, instructions);
    }
    for step in plan.before {
        player.play(*step).await?;
    }
    if !plan.from_start {
        control.tell(&["instrumentation", "on"]).await?;
    }
    for step in plan.counted {
        player.play(*step).await?;
        let kept = out.join(format!("{step:?}.callgrind").replace(['(', ')'], "-"));
        let instructions = control.instructions_since_last(&kept).await?;
        measured.add(step.scenario(), Metric::Instructions, instructions);
    }
    Ok(measured)
}

/// The commands to one Callgrind.
struct Control {
    vgdb: PathBuf,
    pipe: PathBuf,
    process: u32,
    profile: PathBuf,
    /// How many profiles it wrote.
    written: usize,
}

impl Control {
    async fn tell(&self, command: &[&str]) -> Result<(), String> {
        let output = tokio::process::Command::new(&self.vgdb)
            .arg(format!("--pid={}", self.process))
            .arg(format!("--vgdb-prefix={}", self.pipe.display()))
            .args(command)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(PACE.patience, output)
            .await
            .map_err(|_| format!("callgrind did not answer `{}`", command.join(" ")))?
            .map_err(|error| format!("vgdb does not start: {error}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "callgrind refused `{}`: {}",
                command.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    /// Writes the counters out, which sets them to zero, and keeps the
    /// profile as `kept`.
    async fn instructions_since_last(&mut self, kept: &Path) -> Result<f64, String> {
        self.tell(&["dump"]).await?;
        self.written += 1;
        let mut written = self.profile.clone().into_os_string();
        written.push(format!(".{}", self.written));
        let written = PathBuf::from(written);
        let profile = std::fs::read_to_string(&written)
            .map_err(|error| format!("no profile {}: {error}", written.display()))?;
        let _ = std::fs::rename(&written, kept);
        total_of(&profile).ok_or_else(|| format!("no instructions in {}", kept.display()))
    }
}

/// The instructions a Callgrind profile counts in all its threads. A step
/// cannot take none, so 0 is an error of the measurement.
fn total_of(profile: &str) -> Option<f64> {
    let line = |name: &str| profile.lines().find_map(|line| line.strip_prefix(name));
    if line("events:")?.trim() != "Ir" {
        return None;
    }
    let total = line("totals:").or_else(|| line("summary:"))?;
    total.trim().parse().ok().filter(|total| *total > 0.0)
}

#[test]
fn the_total_of_a_profile_is_read() {
    let profile = "version: 1\nevents: Ir\nsummary: 41\n\nfn=main\n1 42\n\ntotals: 42\n";
    assert_eq!(total_of(profile), Some(42.0));
}

#[test]
fn a_profile_without_a_count_is_not_a_measurement() {
    for profile in [
        "",
        "events: Ir\n",
        "events: Ir\ntotals: 0\n",
        "events: Bc\ntotals: 5\n",
    ] {
        assert_eq!(total_of(profile), None, "{profile:?}");
    }
}

#[test]
fn a_missing_valgrind_is_named() {
    let empty = tempfile::tempdir().expect("a temporary directory");
    let error = Valgrind::find(Some(empty.path().as_os_str())).err();
    assert!(error.is_some_and(|error| error.starts_with("`valgrind` is not on the PATH")));
}
