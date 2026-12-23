//! Speed: real time from the write of a message until its answer arrived.
//!
//! Both servers run natively at the same time, but only one works: a step
//! is played on the one while the other is idle, then on the other. The
//! order changes each round. So a machine that becomes slower for a while
//! slows both down. Several pairs of processes are measured, because one
//! process can be faster than another of the same binary by the way its
//! memory is laid out.
//!
//! Nothing else may run on the machine meanwhile.

use std::path::PathBuf;
use std::time::Duration;

use super::player::{Binary, Pace, Player, Step};
use super::project::{Project, STATES};
use super::verdict::{Measured, Metric};

const PACE: Pace = Pace {
    patience: Duration::from_secs(30),
    quiet: Duration::from_millis(20),
};
/// The pairs of processes, and the rounds that each pair plays.
const PAIRS: usize = 2;
const ROUNDS: usize = 5;
/// How often a round asks what takes no time to prepare.
const QUICK: usize = 2;

/// The steps of a round. The slow ones, on a new text, come once in it.
fn steps(round: usize) -> Vec<Step> {
    let mut steps = vec![Step::Open(round)];
    for turn in 0..QUICK {
        let number = round + turn * STATES;
        steps.extend([
            Step::Definition(number),
            Step::AfterDot(number),
            Step::AfterLetters(number),
        ]);
    }
    steps.push(Step::Edit(round));
    steps.extend((0..QUICK).map(|turn| Step::KotlinEdit(round * QUICK + turn)));
    steps
}

/// The measurements of `main` and of `change`.
pub(super) async fn measure(
    main: &Binary,
    change: &Binary,
    project: &Project,
    out: PathBuf,
) -> Result<[Measured; 2], String> {
    let mut measured = [Measured::default(), Measured::default()];
    for pair in 0..PAIRS {
        let mut players = Vec::new();
        for (binary, name) in [(main, "main"), (change, "change")] {
            let log = out.join(name).join(format!("timed-{pair}.log"));
            let player = Player::start(binary, &[], &[], project, &log, PACE)
                .await
                .map_err(|error| format!("{name}: {error}"))?;
            players.push(player);
        }
        for round in 0..ROUNDS {
            let round = pair * ROUNDS + round;
            let order = if round.is_multiple_of(2) {
                [0, 1]
            } else {
                [1, 0]
            };
            for step in steps(round) {
                for server in order {
                    let times = players[server]
                        .play(step)
                        .await
                        .map_err(|error| format!("{}: {error}", ["main", "change"][server]))?;
                    for (scenario, millis) in times {
                        measured[server].add(scenario, Metric::Time, millis);
                    }
                }
            }
        }
    }
    Ok(measured)
}

/// A change that remembers answers is not asked the same thing twice.
#[test]
fn a_pair_never_plays_a_step_twice() {
    let mut played = Vec::new();
    for round in 0..PAIRS * ROUNDS {
        for step in steps(round) {
            assert!(!played.contains(&step), "{step:?} is played twice");
            played.push(step);
        }
    }
}
