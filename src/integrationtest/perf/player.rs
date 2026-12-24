//! The scenarios, played one step at a time on one server.
//!
//! The three measurements (`callgrind.rs`, `heap.rs`, `timing.rs`) play the
//! same steps and differ only in what they read before and after a step.
//! Each step checks its answers: a server that answers nothing, an error or
//! something else would look fast.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::project::{self, BOOK, Place, Project, REPORT, STATES};
use super::verdict::Scenario;
use crate::integrationtest::clock::millis_between;
use crate::integrationtest::server::{Session, jdk_home};

/// How often the harness looks whether the server still works.
const LOOK_AGAIN: Duration = Duration::from_millis(2);

/// A server binary and what is set in its environment.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Binary {
    pub(super) path: PathBuf,
    pub(super) environment: Vec<(String, String)>,
}

/// One thing the harness asks of a server. The number picks the place: a
/// server that remembers its last answer gets another place each time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Step {
    /// Opens the large file and asks for a definition at once. The answer
    /// and the file's diagnostics are both waited for.
    Open(usize),
    /// A definition in the open file.
    Definition(usize),
    /// A completion just after the dot of `a.`.
    AfterDot(usize),
    /// A completion after `a.x`.
    AfterLetters(usize),
    /// Changes the large file and asks for a completion at once. The answer
    /// and the new text's diagnostics are both waited for.
    Edit(usize),
    /// The same in a small Kotlin file, on a Java type.
    KotlinEdit(usize),
}

impl Step {
    /// The row the CPU and the memory of the step belong to.
    pub(super) fn scenario(self) -> Scenario {
        match self {
            Self::Open(_) => Scenario::Open,
            Self::Definition(_) => Scenario::Definition,
            Self::AfterDot(_) => Scenario::AfterDot,
            Self::AfterLetters(_) => Scenario::AfterLetters,
            Self::Edit(_) => Scenario::Edit,
            Self::KotlinEdit(_) => Scenario::KotlinEdit,
        }
    }
}

/// How the harness waits for a server: one under Valgrind is much slower.
#[derive(Clone, Copy)]
pub(super) struct Pace {
    /// How long one answer may take.
    pub(super) patience: Duration,
    /// How long no thread may work before the server counts as idle.
    pub(super) quiet: Duration,
}

pub(super) struct Player<'a> {
    session: Session,
    project: &'a Project,
    pace: Pace,
    process: u32,
    /// The large file as the server has it, once it is open.
    book: String,
    book_is_open: bool,
    report_is_open: bool,
    /// The version of the last change, of either file.
    version: i32,
    /// The home and the workspace of this server alone, removed with it.
    _directory: tempfile::TempDir,
}

impl<'a> Player<'a> {
    /// Starts `binary` on its own copy of `project` and waits until it is
    /// idle. `wrapper` is a command that runs it (Valgrind).
    ///
    /// The server gets a home of its own, no `PATH`, no login shell and the JDK
    /// sources of the harness, so it finds no cache, no build tool and no
    /// other JDK, and both servers start cold.
    pub(super) async fn start(
        binary: &Binary,
        wrapper: &[String],
        extra_environment: &[(String, String)],
        project: &'a Project,
        log: &Path,
        pace: Pace,
    ) -> Result<Self, String> {
        let directory = tempfile::Builder::new()
            .prefix("javak-perf-")
            .tempdir()
            .map_err(|error| format!("no temporary directory: {error}"))?;
        let home = directory.path().join("home");
        // Named the same for each server: the paths in the answers have the
        // same length.
        let workspace = directory.path().join("ledger");
        for made in [&home, &workspace] {
            std::fs::create_dir(made).map_err(|error| format!("{}: {error}", made.display()))?;
        }
        project.write(&workspace);
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut environment = vec![
            ("HOME".to_owned(), text(&home)),
            ("XDG_CACHE_HOME".to_owned(), text(&home.join(".cache"))),
            ("GRADLE_USER_HOME".to_owned(), text(&home.join(".gradle"))),
            ("TMPDIR".to_owned(), text(&home)),
            ("PATH".to_owned(), String::new()),
            // The server asks the user's login shell for its environment,
            // which would bring the machine's build tools and JDK back.
            ("SHELL".to_owned(), String::new()),
            ("JAVA_HOME".to_owned(), text(&jdk_home("25"))),
        ];
        environment.extend(binary.environment.iter().cloned());
        environment.extend(extra_environment.iter().cloned());
        let mut command = wrapper.to_vec();
        command.push(text(&binary.path));
        let stderr = std::fs::File::create(log)
            .map_err(|error| format!("{} is not writable: {error}", log.display()))?;
        let session = Session::spawn_in_project(
            &command[0],
            &command[1..],
            &workspace,
            stderr.into(),
            pace.patience,
            &environment,
        )
        .await;
        let process = session
            .process_id()
            .ok_or("the server stopped at the start")?;
        let mut player = Self {
            session,
            project,
            pace,
            process,
            book: String::new(),
            book_is_open: false,
            report_is_open: false,
            version: 1,
            _directory: directory,
        };
        player.until_idle().await?;
        Ok(player)
    }

    pub(super) fn process(&self) -> u32 {
        self.process
    }

    /// Plays `step` and waits until the server is idle again, so what the
    /// server does after its answer still belongs to this step. Returns
    /// the times of its answers, in milliseconds.
    pub(super) async fn play(&mut self, step: Step) -> Result<Vec<(Scenario, f64)>, String> {
        self.session.clock.take_exchanges();
        let times = match step {
            Step::Open(number) => self.open(number).await,
            Step::Definition(number) => self.definition(number).await,
            Step::AfterDot(number) => self.completion(number, false).await,
            Step::AfterLetters(number) => self.completion(number, true).await,
            Step::Edit(number) => self.edit(number).await,
            Step::KotlinEdit(number) => self.kotlin_edit(number).await,
        }
        .map_err(|error| format!("{step:?}: {error}"))?;
        self.until_idle()
            .await
            .map_err(|error| format!("{step:?}: {error}"))?;
        Ok(times)
    }

    async fn open(&mut self, number: usize) -> Result<Vec<(Scenario, f64)>, String> {
        let state = state(number);
        if self.book_is_open {
            self.session.close_document(BOOK).await;
            // The close belongs to the step's CPU, but not to its times.
            self.until_idle().await?;
        }
        self.book = with_an_unknown_name(&self.project.book, &edit_mark(&state), &state, "");
        self.book_is_open = true;
        self.session.open_document(BOOK, &self.book).await;
        let opened = self.document_sent()?;
        let answer = self
            .ask_definition(&state, &definition_calls(&state)[0])
            .await?;
        let diagnosed = self.diagnosed(BOOK, &state).await?;
        Ok(vec![
            (Scenario::Open, between(opened, answer.at)?),
            (Scenario::OpenDiagnostics, between(opened, diagnosed)?),
        ])
    }

    async fn definition(&mut self, number: usize) -> Result<Vec<(Scenario, f64)>, String> {
        let state = state(number);
        let answer = self
            .ask_definition(&state, pick(&definition_calls(&state), number))
            .await?;
        Ok(vec![(
            Scenario::Definition,
            between(answer.sent, answer.at)?,
        )])
    }

    async fn completion(
        &mut self,
        number: usize,
        letters: bool,
    ) -> Result<Vec<(Scenario, f64)>, String> {
        let state = state(number);
        let (before, letters_there, label) = pick(&completion_places(&state), number).clone();
        let (scenario, place, expected) = if letters {
            let before = format!("{before}{letters_there}");
            (Scenario::AfterLetters, before, vec![label])
        } else {
            (Scenario::AfterDot, before, vec!["normalName", "approve"])
        };
        let place = project::after(&self.book, &place);
        let answer = self.ask_completion(BOOK, place, &expected).await?;
        Ok(vec![(scenario, between(answer.sent, answer.at)?)])
    }

    async fn edit(&mut self, number: usize) -> Result<Vec<(Scenario, f64)>, String> {
        if !self.book_is_open {
            return Err("the plan edits a file that is not open".to_owned());
        }
        let state = state(number);
        let typed = format!("posting{state}.");
        self.book = with_an_unknown_name(&self.project.book, &edit_mark(&state), &state, &typed);
        self.version += 1;
        self.session
            .change_document(BOOK, self.version, &self.book)
            .await;
        let changed = self.document_sent()?;
        let place = project::after(&self.book, &format!("missing{state};\n{typed}"));
        let answer = self
            .ask_completion(BOOK, place, &["normalName", "approve"])
            .await?;
        let diagnosed = self.diagnosed(BOOK, &state).await?;
        Ok(vec![
            (Scenario::Edit, between(changed, answer.at)?),
            (Scenario::EditDiagnostics, between(changed, diagnosed)?),
        ])
    }

    async fn kotlin_edit(&mut self, number: usize) -> Result<Vec<(Scenario, f64)>, String> {
        if !self.report_is_open {
            self.session
                .open_document(REPORT, &self.project.report)
                .await;
            self.report_is_open = true;
            self.until_idle().await?;
        }
        // Another name each time, so that no two texts are the same.
        let name = format!("{number:02}");
        let typed = "account.";
        let text = with_an_unknown_name(&self.project.report, "// edit kotlin", &name, typed);
        self.version += 1;
        self.session
            .change_document(REPORT, self.version, &text)
            .await;
        let changed = self.document_sent()?;
        let place = project::after(&text, &format!("missing{name};\n{typed}"));
        let answer = self
            .ask_completion(REPORT, place, &["balance", "children"])
            .await?;
        Ok(vec![(Scenario::KotlinEdit, between(changed, answer.at)?)])
    }

    /// Asks where the method of `call` is declared: it is the overload of
    /// `Journal.insertNN` that takes an account, a name and an amount.
    async fn ask_definition(&mut self, state: &str, call: &str) -> Result<Answered, String> {
        let place = project::within(&self.book, call, "journal.ins".len());
        let answer = self
            .ask("textDocument/definition", BOOK, place, Value::Null)
            .await?;
        let expected = project::after(
            &self.project.journal,
            &format!("public Account insert{state}(Account target"),
        )
        .line;
        let found = answer.result.as_array().and_then(|places| places.first());
        let found = found.unwrap_or(&answer.result);
        let uri = found["uri"].as_str().or(found["targetUri"].as_str());
        let range = if found["targetSelectionRange"].is_null() {
            &found["range"]
        } else {
            &found["targetSelectionRange"]
        };
        if !uri.is_some_and(|uri| uri.ends_with("/Journal.java"))
            || range["start"]["line"] != json!(expected)
        {
            return Err(format!(
                "wrong definition: expected Journal.java line {}, the server answered {}",
                expected + 1,
                shortened(&answer.result)
            ));
        }
        Ok(answer)
    }

    async fn ask_completion(
        &mut self,
        path: &str,
        place: Place,
        expected: &[&str],
    ) -> Result<Answered, String> {
        let context = json!({"triggerKind": 1});
        let answer = self
            .ask("textDocument/completion", path, place, context)
            .await?;
        let items = answer.result["items"]
            .as_array()
            .or_else(|| answer.result.as_array());
        for label in expected {
            let offered = items.is_some_and(|items| {
                items.iter().any(|item| {
                    item["label"].as_str().is_some_and(|offered| {
                        offered.split(|c: char| !c.is_alphanumeric()).next() == Some(label)
                    })
                })
            });
            if !offered {
                return Err(format!(
                    "wrong completion: `{label}` is not offered, the server answered {}",
                    shortened(&answer.result)
                ));
            }
        }
        Ok(answer)
    }

    async fn ask(
        &mut self,
        method: &str,
        path: &str,
        place: Place,
        context: Value,
    ) -> Result<Answered, String> {
        let mut params = json!({
            "textDocument": {"uri": self.session.uri(path)},
            "position": {"line": place.line, "character": place.character},
        });
        if !context.is_null() {
            params["context"] = context;
        }
        let deadline = Instant::now() + self.pace.patience;
        let result = self.session.request_by(method, params, deadline).await;
        let exchange = self.session.clock.take_exchanges().pop();
        let exchange = exchange.ok_or_else(|| format!("{method} was not asked"))?;
        let Some(at) = exchange.answered else {
            return Err(format!(
                "{method} got no answer in {} s",
                self.pace.patience.as_secs()
            ));
        };
        if exchange.refused {
            return Err(format!("{method} was answered with an error"));
        }
        Ok(Answered {
            result,
            sent: exchange.sent,
            at,
        })
    }

    /// When the diagnostics arrived that name what is unknown in this text
    /// only: those of an earlier text, or none, are not the answer.
    async fn diagnosed(&mut self, path: &str, state: &str) -> Result<Instant, String> {
        let name = format!("missing{state}");
        let deadline = Instant::now() + self.pace.patience;
        self.session
            .diagnosed_with(path, deadline, |diagnostics| {
                diagnostics.as_array().is_some_and(|all| {
                    all.iter().any(|diagnostic| {
                        diagnostic["message"]
                            .as_str()
                            .is_some_and(|message| message.contains(&name))
                    })
                })
            })
            .await
            .ok_or_else(|| format!("no diagnostics about `{name}` arrived"))
    }

    fn document_sent(&self) -> Result<Instant, String> {
        self.session
            .clock
            .document_sent
            .ok_or_else(|| "no document was sent".to_owned())
    }

    /// Answers the server until none of its threads worked for
    /// [`Pace::quiet`]. Work that it starts later than that (a timer) is
    /// not waited for.
    pub(super) async fn until_idle(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + self.pace.patience;
        let mut before = None;
        let mut since = Instant::now();
        loop {
            if !self.session.listen(Instant::now() + LOOK_AGAIN).await {
                return Err("the server went away".to_owned());
            }
            let now = Instant::now();
            let work = Work::of(self.process)?;
            if work.running || before != Some(work.nanos) {
                before = Some(work.nanos);
                since = now;
            } else if now - since >= self.pace.quiet {
                return Ok(());
            }
            if now >= deadline {
                return Err(format!(
                    "the server still works {} s after its answer",
                    self.pace.patience.as_secs()
                ));
            }
        }
    }
}

struct Answered {
    result: Value,
    sent: Instant,
    at: Instant,
}

/// How much a process worked, from `/proc`.
struct Work {
    /// The CPU time of its threads.
    nanos: u64,
    /// A thread runs or wants to run now. On a busy machine it can wait for
    /// a CPU so long that its time alone looks idle.
    running: bool,
}

impl Work {
    fn of(process: u32) -> Result<Self, String> {
        let tasks = format!("/proc/{process}/task");
        let threads = std::fs::read_dir(&tasks)
            .map_err(|error| format!("{tasks} is not readable: {error}"))?;
        let mut work = Self {
            nanos: 0,
            running: false,
        };
        for thread in threads.flatten() {
            let read = |name: &str| std::fs::read_to_string(thread.path().join(name));
            // A thread that ended meanwhile has neither.
            let (Ok(time), Ok(stat)) = (read("schedstat"), read("stat")) else {
                work.running = true;
                continue;
            };
            let nanos = time.split_whitespace().next().and_then(|n| n.parse().ok());
            work.nanos += nanos.unwrap_or(0_u64);
            // `<id> (<name>) <state> …`, and a name can hold anything.
            let state = stat.rsplit(") ").next().unwrap_or_default();
            work.running |= state.starts_with('R') || state.starts_with('D');
        }
        if work.nanos == 0 {
            return Err(format!(
                "{tasks}/*/schedstat has no CPU time: this kernel cannot say when a server is idle"
            ));
        }
        Ok(work)
    }
}

/// The two digits of the state that step `number` asks about.
fn state(number: usize) -> String {
    format!("{:02}", number % STATES + 1)
}

/// Another place of the same state after each full turn of the states.
fn pick<T>(places: &[T], number: usize) -> &T {
    &places[number / STATES % places.len()]
}

fn edit_mark(state: &str) -> String {
    format!("// edit {state}")
}

/// Two calls of the same overload.
fn definition_calls(state: &str) -> [String; 2] {
    [
        format!("journal.insert{state}(account, posting{state}.name(), "),
        format!("journal.insert{state}(account, \"interest\", "),
    ]
}

/// The text up to a dot, the letters after it and the member they begin.
fn completion_places(state: &str) -> [(String, &'static str, &'static str); 2] {
    [
        (
            format!("journal.insert{state}(account, posting{state}."),
            "na",
            "name",
        ),
        (
            format!("journal.close(name{state}).add(posting{state}."),
            "ap",
            "approve",
        ),
    ]
}

/// `text` with a use of an unknown name in the place of `mark`, then `typed`.
fn with_an_unknown_name(text: &str, mark: &str, number: &str, typed: &str) -> String {
    assert!(text.contains(mark), "the fixture has no `{mark}`");
    let used = format!("missing{number};\n{typed}");
    // Only Java ends its package line with a semicolon.
    let kind = if text.contains("package com.demo.ledger;") {
        "int"
    } else {
        "val"
    };
    text.replacen(mark, &format!("{kind} wrong{number} = {used}"), 1)
}

fn between(from: Instant, until: Instant) -> Result<f64, String> {
    millis_between(from, until).ok_or_else(|| "an answer came before its question".to_owned())
}

fn shortened(answer: &Value) -> String {
    let text = answer.to_string();
    match text.char_indices().nth(200) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

#[test]
fn every_step_finds_its_place_in_the_fixture() {
    let project = Project::new();
    for number in 0..2 * STATES {
        let state = state(number);
        let opened = with_an_unknown_name(&project.book, &edit_mark(&state), &state, "");
        for code in [
            pick(&definition_calls(&state), number),
            &pick(&completion_places(&state), number).0,
        ] {
            assert_eq!(opened.matches(code.as_str()).count(), 1, "{code}");
        }
        project::after(
            &project.journal,
            &format!("public Account insert{state}(Account target"),
        );
    }
}

#[test]
fn an_unknown_name_is_declared_in_the_language_of_the_file() {
    let java = with_an_unknown_name("package com.demo.ledger;\n// here\n", "// here", "07", "a.");
    assert_eq!(
        java,
        "package com.demo.ledger;\nint wrong07 = missing07;\na.\n"
    );
    let kotlin = with_an_unknown_name("package com.demo.ledger\n// here\n", "// here", "07", "");
    assert_eq!(
        kotlin,
        "package com.demo.ledger\nval wrong07 = missing07;\n\n"
    );
}
