#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mining::{
    AssignmentFiles, Friction, FrictionList, Kind, MAX_EXAMPLES, NeverEdited, NotJudged, Reason,
    StateLog, StateLookups, Subject, UnjudgedSession, friction,
};
use serde_json::{Value, json};

type ToolCall = (String, Value);
type Offer = (&'static str, &'static str);

fn bash(command: &str) -> ToolCall {
    (String::from("Bash"), json!({"command": command}))
}

fn read(path: &str) -> ToolCall {
    (String::from("Read"), json!({"file_path": path}))
}

fn served(tool: &str, input: Value) -> ToolCall {
    (lane::served_name(tool), input)
}

struct Fixture {
    root: tempfile::TempDir,
    state_dir: PathBuf,
}

impl Fixture {
    fn with_units(titles: &[&str]) -> Fixture {
        let root = tempfile::tempdir().unwrap();
        for title in titles {
            wf::add_unit(root.path(), title, "", "fix").unwrap();
        }
        let state_dir = root.path().to_path_buf();
        Fixture { root, state_dir }
    }

    fn offered(self, unit: i64, job: i64, checks: &[Offer], jobs: &[Offer]) -> Fixture {
        let named = |commands: &[Offer]| -> Vec<Value> {
            commands
                .iter()
                .map(|(name, command)| {
                    json!({"name": name, "command": command.split(' ').collect::<Vec<_>>()})
                })
                .collect()
        };
        let input = json!({"may_run": named(checks), "may_start": named(jobs)});
        self.offered_as_logged(unit, job, &input)
    }

    fn offered_as_logged(self, unit: i64, job: i64, input: &Value) -> Fixture {
        let store = rusqlite::Connection::open(self.state_dir.join(wf::DATABASE_FILE)).unwrap();
        store
            .execute(
                "INSERT OR IGNORE INTO effect (id, unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 1, ?1, 'session', ?3, 0)",
                rusqlite::params![job, unit, input.to_string()],
            )
            .unwrap();
        store
            .execute(
                "UPDATE effect SET result = ?2, ended_at = 1 WHERE id = ?1 AND ended_at IS NULL",
                rusqlite::params![job, json!({"said": "silent", "job": job}).to_string()],
            )
            .unwrap();
        self
    }

    fn log(self, sessions: &[(i64, i64, Vec<ToolCall>)]) -> Fixture {
        sessions
            .iter()
            .fold(self, |fixture, (unit, job, _)| {
                fixture.offered(*unit, *job, &[], &[])
            })
            .log_with_offers_as_they_are(sessions)
    }

    fn log_with_offers_as_they_are(self, sessions: &[(i64, i64, Vec<ToolCall>)]) -> Fixture {
        self.writes(|| {
            for (unit, job, calls) in sessions {
                let transcript: Vec<String> = calls
                    .iter()
                    .map(|(tool, input)| {
                        json!({"type": "assistant", "message": {"content": [
                            {"type": "tool_use", "name": tool, "input": input}
                        ]}})
                        .to_string()
                    })
                    .collect();
                lane::log_session_ended(&lane::SessionEnded {
                    unit: tracker::UnitId(*unit),
                    attempt: 1,
                    effect: *job,
                    job: jobs::JobId(*job),
                    workspace: Path::new(&format!("/w/t{unit}")),
                    submit_command: &["/opt/toy", "submit"].map(String::from),
                    said: &lane::Said::Silent,
                    transcript: &lane::parse_stream_json(&transcript.join("\n")),
                });
            }
        })
    }

    fn found(&self) -> FrictionList {
        self.found_with_assignment_in(&["assignment.json", "issue.json"])
    }

    fn found_with_assignment_in(&self, files: &[&str]) -> FrictionList {
        let files: Vec<String> = files.iter().copied().map(String::from).collect();
        let log = StateLog::open(&self.state_dir)
            .unwrap()
            .with_assignment_in(AssignmentFiles::named(&files));
        friction(&log.calls(None, &[]).unwrap())
    }
}

fn titled<'a>(list: &'a FrictionList, kind: Kind, title: &str) -> &'a Friction {
    list.friction
        .iter()
        .find(|friction| friction.kind == kind && friction.title == title)
        .unwrap_or_else(|| panic!("no {kind:?} titled {title} in {list:#?}"))
}

#[test]
fn three_sessions_of_two_units_rank_above_one_session_calling_twenty_times() {
    let fixture = Fixture::with_units(&["one", "two", "three"]).log(&[
        (3, 10, vec![bash("cargo fmt"); 20]),
        (1, 11, vec![bash("just check")]),
        (1, 12, vec![bash("just check")]),
        (2, 13, vec![bash("just check")]),
    ]);
    let found = fixture.found();
    let ranked: Vec<_> = found
        .friction
        .iter()
        .map(|friction| {
            (
                friction.title.as_str(),
                friction.sessions,
                friction.units,
                friction.calls,
                friction.coverage.sessions_examined,
            )
        })
        .collect();
    assert_eq!(
        ranked,
        [("just check", 3, 2, 3, 4), ("cargo fmt", 1, 1, 20, 4)]
    );
}

#[test]
fn units_break_a_tie_of_sessions_before_calls_do() {
    let fixture = Fixture::with_units(&["one", "two"]).log(&[
        (1, 10, vec![bash("cargo fmt"); 9]),
        (1, 11, vec![bash("cargo fmt"), bash("just check")]),
        (2, 12, vec![bash("just check")]),
    ]);
    let found = fixture.found();
    let titles: Vec<&str> = found.friction.iter().map(|f| f.title.as_str()).collect();
    assert_eq!(titles, ["just check", "cargo fmt"]);
}

#[test]
fn examples_come_from_every_session_before_one_session_gives_a_second() {
    let fixture = Fixture::with_units(&["one", "two"]).log(&[
        (1, 10, vec![bash("cargo fmt"); 20]),
        (1, 11, vec![bash("cargo fmt")]),
        (2, 12, vec![bash("cargo fmt")]),
    ]);
    let found = fixture.found();
    let status = titled(&found, Kind::Command, "cargo fmt");
    let from: Vec<(Option<&str>, Option<i64>)> = status
        .examples
        .iter()
        .map(|example| (example.unit_title.as_deref(), example.job))
        .collect();
    assert_eq!(from.len(), MAX_EXAMPLES);
    assert_eq!(
        from[..3],
        [
            (Some("one"), Some(10)),
            (Some("one"), Some(11)),
            (Some("two"), Some(12))
        ]
    );
}

#[test]
fn a_call_that_repeats_a_shape_within_itself_is_one_call() {
    let fixture = Fixture::with_units(&["one"]).log(&[(
        1,
        10,
        vec![bash("cargo fmt && cargo fmt"), bash("cargo fmt")],
    )]);
    let found = fixture.found();
    let status = titled(&found, Kind::Command, "cargo fmt");
    assert_eq!((status.calls, status.examples.len()), (2, 2));
}

#[test]
fn every_kind_is_found_and_counted_as_report_tools_counts_it() {
    let calls = |tree: &str, literal: &str| {
        vec![
            bash(&format!("cargo test -p {literal} | tail -n 5")),
            bash(&format!("python3 -c 'print(\"{literal}\")'")),
            read(&format!("{tree}/src/a.rs")),
            bash("cat src/b.rs"),
            served(lane::RUN_CHECK_TOOL, json!({"check": "gate"})),
            served(
                lane::START_JOB_TOOL,
                json!({"name": "test", "target": "-p lane --lib"}),
            ),
            bash("W=/opt/toy; $W job list"),
            bash("/opt/toy submit --outcome done"),
        ]
    };
    let fixture = Fixture::with_units(&["one", "two"]).log(&[
        (1, 10, calls("/w/t1", "x")),
        (2, 11, calls("/w/t2", "y")),
        (2, 11, calls("/w/t2", "z")),
    ]);
    let found = fixture.found();
    let kinds: BTreeSet<Kind> = found.friction.iter().map(|f| f.kind).collect();
    assert_eq!(kinds.len(), 4, "{found:#?}");
    assert!(
        found.friction.iter().all(|f| !f.title.contains("submit")),
        "{found:#?}"
    );
    assert!(
        found.friction.iter().all(|f| !f.title.is_empty()),
        "{found:#?}"
    );
    titled(&found, Kind::Read, "src/a.rs");
    titled(&found, Kind::Request, "start_job test -p lane --lib");

    let log = wf::log_path(&fixture.state_dir);
    let store = fixture.state_dir.join(wf::DATABASE_FILE);
    let reader = logdb::Reader::open(&log, Some(&store)).unwrap();
    let sources = wf::report::load(&reader, true, &fixture.state_dir, None).unwrap();
    let report = wf::report::tools_report(&sources, None, usize::MAX);
    assert_eq!(report.kinds.len(), 1);
    let tools = &report.kinds[0];
    assert_eq!(found.coverage.sessions_examined, tools.sessions);
    let reported: BTreeMap<(Kind, &str), (usize, usize)> = [
        (Kind::Command, &tools.commands),
        (Kind::InlineScript, &tools.inline_scripts),
        (Kind::Read, &tools.reads),
        (Kind::Request, &tools.requests),
    ]
    .into_iter()
    .flat_map(|(kind, recurring)| {
        recurring
            .iter()
            .map(move |item| ((kind, item.shape.as_str()), (item.sessions, item.calls)))
    })
    .filter(|((_, shape), _)| !["", "cat <path>"].contains(shape))
    .collect();
    let mined: BTreeMap<(Kind, &str), (usize, usize)> = found
        .friction
        .iter()
        .map(|f| ((f.kind, f.title.as_str()), (f.sessions, f.calls)))
        .collect();
    assert_eq!(
        mined, reported,
        "Count what recurs as report tools does, or the two lists disagree on one log"
    );
}

#[test]
fn a_name_is_the_kind_and_eight_hex_digits_of_the_title_alone() {
    let first = Fixture::with_units(&["one"]).log(&[(1, 10, vec![bash("cargo fmt"); 2])]);
    let second = Fixture::with_units(&["other"]).log(&[(1, 77, vec![bash("cargo fmt"); 7])]);
    let name = first.found().friction[0].name.clone();
    assert_eq!(name, second.found().friction[0].name);
    let hash = name.strip_prefix("command:").unwrap();
    assert!(
        hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit()),
        "{name}"
    );
}

#[test]
fn a_period_without_sessions_says_so() {
    let fixture = Fixture::with_units(&["one"]).log(&[]);
    assert_eq!(fixture.found().human(), "no sessions in this period");

    let fixture = fixture.log(&[(1, 10, vec![bash("cargo fmt"); 2])]);
    let log = StateLog::open(&fixture.state_dir).unwrap();
    let later = friction(&log.calls(Some(i64::MAX), &[]).unwrap());
    assert_eq!(later.human(), "no sessions in this period");
}

#[derive(Debug, Clone, Copy)]
enum Spelled {
    Unit,
    Task,
    TaskWithoutTheJobOfACall,
}

struct Partial {
    unit: i64,
    job: i64,
    ran: Option<usize>,
    logged: Vec<&'static str>,
    read_in_work_tree: Vec<&'static str>,
}

impl Fixture {
    fn writes(self, write: impl FnOnce()) -> Fixture {
        let (layer, guard) = logdb::open(
            &wf::log_path(&self.state_dir),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, write);
        drop(guard);
        self
    }

    fn log_partial(self, spelled: Spelled, sessions: &[Partial]) -> Fixture {
        let state = self.state_dir.clone();
        let offered = sessions.iter().fold(self, |fixture, session| {
            fixture.offered(session.unit, session.job, &[], &[])
        });
        offered.writes(|| {
            for session in sessions {
                let (unit, task) = match spelled {
                    Spelled::Unit => (Some(session.unit), None),
                    Spelled::Task | Spelled::TaskWithoutTheJobOfACall => (None, Some(session.unit)),
                };
                let job_of_a_call = match spelled {
                    Spelled::Unit | Spelled::Task => Some(session.job),
                    Spelled::TaskWithoutTheJobOfACall => None,
                };
                tracing::info!(
                    name: "session.ended",
                    unit,
                    task,
                    attempt = 1,
                    job = session.job,
                    tool_calls = session.ran,
                    "session.ended"
                );
                let tree = lane::work_tree(&state, tracker::UnitId(session.unit), 1);
                let commands = session
                    .logged
                    .iter()
                    .map(|command| ("Bash", String::from(*command)));
                let reads = session.read_in_work_tree.iter().map(|path| {
                    let (_, input) = read(tree.join(path).to_str().unwrap());
                    ("Read", input.to_string())
                });
                for (n, (tool, input)) in commands.chain(reads).enumerate() {
                    tracing::debug!(
                        name: "session.tool",
                        unit,
                        task,
                        attempt = 1,
                        job = job_of_a_call,
                        n,
                        tool,
                        input,
                        "session.tool"
                    );
                }
            }
        })
    }
}

fn two_complete_and_two_incomplete() -> Vec<Partial> {
    vec![
        Partial {
            unit: 1,
            job: 10,
            ran: Some(2),
            logged: vec!["just check", "just check"],
            read_in_work_tree: vec![],
        },
        Partial {
            unit: 1,
            job: 11,
            ran: Some(1),
            logged: vec!["cargo fmt"],
            read_in_work_tree: vec![],
        },
        Partial {
            unit: 2,
            job: 12,
            ran: Some(5),
            logged: vec!["ls", "just check", "pwd"],
            read_in_work_tree: vec![],
        },
        Partial {
            unit: 2,
            job: 13,
            ran: None,
            logged: vec!["ls"],
            read_in_work_tree: vec![],
        },
    ]
}

#[test]
fn a_detour_in_one_of_two_complete_sessions_reads_one_of_two_beside_incomplete_ones() {
    let found = Fixture::with_units(&["one", "two"])
        .log_partial(Spelled::Unit, &two_complete_and_two_incomplete())
        .found();
    let missing = [NotJudged {
        reason: Reason::CallsMissing,
        sessions: 2,
    }];
    let check = titled(&found, Kind::Command, "just check");
    for coverage in [&check.coverage, &found.coverage] {
        assert_eq!(
            (coverage.sessions_examined, coverage.sessions_judged),
            (4, 2)
        );
        assert_eq!(coverage.not_judged, missing);
    }
    assert_eq!((check.sessions, check.calls), (1, 2));
    assert!(
        check
            .human()
            .contains("sessions: 1 of 2 judged, units: 1, calls: 2"),
        "{}",
        check.human()
    );
    assert!(found.human().contains("\n1 of 2 "), "{}", found.human());
}

#[test]
fn a_session_with_fewer_rows_than_calls_is_listed_as_missing_calls() {
    let found = Fixture::with_units(&["one", "two"])
        .log_partial(Spelled::Unit, &two_complete_and_two_incomplete())
        .found();
    let every_kind = vec![
        Kind::Command,
        Kind::InlineScript,
        Kind::Read,
        Kind::Request,
        Kind::Detour,
        Kind::CallFailure,
    ];
    let unjudged = |job, calls_logged, calls_ran| UnjudgedSession {
        opened_session: None,
        unit_title: Some(String::from("two")),
        unit: Some(2),
        attempt: Some(1),
        job: Some(job),
        step: wf::report::Step::Session,
        reason: Reason::CallsMissing,
        calls_logged,
        calls_ran,
        not_judged_by: every_kind.clone(),
    };
    assert_eq!(
        found.unjudged,
        [unjudged(12, 3, Some(5)), unjudged(13, 1, None)]
    );
    assert!(
        found
            .human()
            .contains("two (unit 2), attempt 1, job 12: calls missing; 3 of 5 calls logged"),
        "{}",
        found.human()
    );
}

#[test]
fn a_log_that_spells_a_unit_task_gives_the_same_counts() {
    let found = |spelled| {
        Fixture::with_units(&["one", "two"])
            .log_partial(spelled, &two_complete_and_two_incomplete())
            .found()
    };
    let current = found(Spelled::Unit);
    assert_eq!(current.friction.len(), 1);
    assert_eq!(found(Spelled::Task), current);
    assert_eq!(found(Spelled::TaskWithoutTheJobOfACall), current);
}

#[test]
fn a_file_read_in_the_work_trees_of_two_units_is_one_read_however_the_log_spells_them() {
    let reading = |unit, job| Partial {
        unit,
        job,
        ran: Some(1),
        logged: vec![],
        read_in_work_tree: vec!["src/a.rs"],
    };
    for spelled in [
        Spelled::Unit,
        Spelled::Task,
        Spelled::TaskWithoutTheJobOfACall,
    ] {
        let found = Fixture::with_units(&["one", "two"])
            .log_partial(spelled, &[reading(1, 10), reading(2, 11)])
            .found();
        assert_eq!(found.friction.len(), 1, "{spelled:?}: {found:#?}");
        let file = titled(&found, Kind::Read, "src/a.rs");
        assert_eq!(
            (
                file.sessions,
                file.units,
                file.calls,
                file.coverage.sessions_judged
            ),
            (2, 2, 2, 2),
            "{spelled:?}"
        );
    }
}

#[test]
fn a_session_older_than_the_first_row_of_an_event_is_not_judged_and_the_event_is_named() {
    let found = Fixture::with_units(&["one"])
        .log_partial(
            Spelled::Unit,
            &[Partial {
                unit: 1,
                job: 9,
                ran: Some(2),
                logged: vec![],
                read_in_work_tree: vec![],
            }],
        )
        .log(&[(1, 10, vec![bash("cargo fmt"); 2])])
        .found();
    let not_yet = Reason::EventNotYetWritten {
        event: String::from("session.tool"),
    };
    let status = titled(&found, Kind::Command, "cargo fmt");
    for coverage in [&status.coverage, &found.coverage] {
        assert_eq!(
            (coverage.sessions_examined, coverage.sessions_judged),
            (2, 1)
        );
        assert_eq!(
            coverage.not_judged,
            [NotJudged {
                reason: not_yet.clone(),
                sessions: 1
            }]
        );
    }
    assert_eq!(found.unjudged[0].reason, not_yet);
    let human = found.human();
    assert!(
        human.contains("session.tool not yet written when the session ran"),
        "{human}"
    );
}

#[test]
fn a_cut_input_leaves_a_session_unjudged_only_where_nothing_matched() {
    let long = format!("cargo fmt && echo {}", "x".repeat(lane::BASH_COMMAND_CHARS));
    let edit = (
        String::from("Edit"),
        json!({"file_path": "/w/a.rs", "new_string": "x".repeat(lane::TOOL_INPUT_CHARS)}),
    );
    let found = Fixture::with_units(&["one"])
        .log(&[
            (1, 10, vec![bash("cargo fmt"), bash("just check")]),
            (1, 11, vec![bash(&long)]),
            (1, 12, vec![bash("just check"), edit]),
        ])
        .found();
    let cut = [NotJudged {
        reason: Reason::InputCut,
        sessions: 1,
    }];
    let status = titled(&found, Kind::Command, "cargo fmt");
    assert_eq!((status.sessions, status.coverage.sessions_judged), (2, 3));
    assert_eq!(status.coverage.not_judged, []);
    let check = titled(&found, Kind::Command, "just check");
    assert_eq!((check.sessions, check.coverage.sessions_judged), (2, 2));
    assert_eq!(check.coverage.not_judged, cut);

    assert_eq!(found.coverage.not_judged, cut);
    assert_eq!(found.unjudged[0].job, Some(11));
    assert_eq!(
        found.unjudged[0].not_judged_by,
        [Kind::InlineScript, Kind::Read, Kind::Detour]
    );
}

#[test]
fn a_thread_logs_its_calls_before_its_end_and_each_take_is_a_session_of_its_own() {
    let found = Fixture::with_units(&["one"])
        .writes(|| {
            for (ran, logged) in [(2, 2), (3, 1)] {
                for n in 0..logged {
                    tracing::debug!(
                        name: "session.tool",
                        unit = 1,
                        attempt = 1,
                        thread = "t",
                        n,
                        tool = "Bash",
                        input = "cargo fmt",
                        "session.tool"
                    );
                }
                tracing::info!(
                    name: "session.ended",
                    unit = 1,
                    attempt = 1,
                    thread = "t",
                    tool_calls = ran,
                    "session.ended"
                );
            }
        })
        .found();
    let status = titled(&found, Kind::Command, "cargo fmt");
    assert_eq!((status.sessions, status.calls), (1, 2));
    assert_eq!(
        (
            status.coverage.sessions_examined,
            status.coverage.sessions_judged
        ),
        (2, 1)
    );
}

const DETOUR: &str = "detour:jobs-directory-search";

impl Fixture {
    fn at(state: &str) -> Fixture {
        let mut fixture = Fixture::with_units(&[]);
        fixture.state_dir = fixture.root.path().join(state);
        std::fs::create_dir(&fixture.state_dir).unwrap();
        for title in ["one", "two", "three"] {
            wf::add_unit(&fixture.state_dir, title, "", "fix").unwrap();
        }
        fixture
    }

    fn jobs(&self) -> String {
        self.state_dir.join(lane::JOBS_DIR).display().to_string()
    }

    fn detour_calls_of(self, command: &str) -> usize {
        let found = self.log(&[(1, 10, vec![bash(command); 2])]).found();
        found.named(DETOUR).map_or(0, |detour| detour.calls)
    }
}

#[test]
fn listing_and_searching_the_jobs_directory_is_a_detour_and_tailing_one_output_is_not() {
    let fixture = Fixture::at(".wf");
    let jobs = fixture.jobs();
    let list = format!("ls -t {jobs} | head");
    let search = format!("grep -rn FAILED {jobs}");
    let found = fixture
        .log(&[
            (1, 10, vec![bash(&list)]),
            (2, 11, vec![bash(&search)]),
            (
                3,
                12,
                vec![
                    bash(&format!("tail -n 40 {jobs}/41.out")),
                    bash("cat crates/jobs/src/lib.rs"),
                    read("/w/t3/crates/jobs/src/lib.rs"),
                ],
            ),
        ])
        .found();
    let detour = found.named(DETOUR).unwrap();
    assert_eq!(
        (
            detour.kind,
            detour.sessions,
            detour.coverage.sessions_judged,
            detour.calls
        ),
        (Kind::Detour, 2, 3, 2)
    );
    let examples: Vec<&str> = detour.examples.iter().map(|e| e.input.as_str()).collect();
    assert_eq!(examples, [list, search]);
}

#[test]
fn one_call_can_be_both_detours_and_only_the_sleep_poll_is_listed_when_it_happened_once() {
    let list = |calls: usize| {
        let fixture = Fixture::at(".wf");
        let command = format!("sleep 30; ls -t {}", fixture.jobs());
        fixture.log(&[(1, 10, vec![bash(&command); calls])]).found()
    };
    let once = list(1);
    assert!(once.named("detour:sleep-poll").is_some());
    assert_eq!(once.named(DETOUR), None);

    let twice = list(2);
    let poll = twice.named("detour:sleep-poll").unwrap();
    assert_eq!((poll.calls, poll.loops_by_session[0].loops), (2, 2));
    let search = twice.named(DETOUR).unwrap();
    assert_eq!((search.calls, search.loops_by_session.len()), (2, 0));
}

#[test]
fn every_way_to_name_the_jobs_directory_counts_whatever_the_state_directory_is_called() {
    for state in [".wf", "factory-state"] {
        for command in [
            "ls -t {jobs} | head",
            "ls -t {jobs}/ | head",
            "ls -t {state}/jobs | head",
            "ls ./{state}/work/../jobs",
            "cd {jobs} && ls -t",
            "cd {root} && ls {state}/jobs",
            "cd {root}/{state}; grep -rl FAILED jobs",
            "find {jobs} -newer x -name '*.out'",
            "grep -l FAILED {jobs}/*.out",
            "grep -rn 463 {jobs}",
            "grep -rn -A 3 463 {jobs}",
            "grep -rl \"65\" {jobs}",
            "rg 101 {jobs}",
            "grep -l 463 {jobs}/*.out",
            "for f in {jobs}/4?.out; do tail $f; done",
            "tail -n 40 $(ls -t {jobs} | head -1)",
            "tail -n 40 \"{jobs}/$(ls -t {jobs} | head -1)\"",
            "newest=$(ls -t {jobs} | head -1); tail $newest",
            "out={jobs}; ls -t $out",
            "export out={jobs}; ls -t $out",
            "ls \"$WF_STATE_DIR/jobs\"",
            "ls ${WF_STATE_DIR}/jobs",
        ] {
            let fixture = Fixture::at(state);
            let command = spelled(command, &fixture, state);
            assert_eq!(fixture.detour_calls_of(&command), 2, "{command}");
        }
    }
}

#[test]
fn naming_one_output_another_jobs_directory_or_the_path_as_text_is_no_detour() {
    for command in [
        "tail -n 40 {jobs}/41.out",
        "tail -n 40 {state}/jobs/41.out",
        "grep -n FAILED {jobs}/41.out",
        "ls crates/jobs",
        "ls crates/jobs/*",
        "ls jobs",
        "ls {jobs}-old",
        "ls /elsewhere/{state}/jobs",
        "cd /elsewhere && ls {state}/jobs",
        "cd $unknown && ls {state}/jobs",
        "ls {state}",
        "grep -rn {jobs} docs",
        "grep -n 463 {jobs}/41.out",
        "echo {jobs}",
        "echo 'run $(ls {jobs})'",
        "ls $unknown/jobs",
    ] {
        let fixture = Fixture::at(".wf");
        let command = spelled(command, &fixture, ".wf");
        assert_eq!(fixture.detour_calls_of(&command), 0, "{command}");
    }
}

#[test]
fn a_relative_path_out_of_the_work_tree_into_the_jobs_directory_counts() {
    let found = Fixture::at("factory-state");
    let state_dir = found.state_dir.clone();
    let found = found
        .writes(|| {
            let transcript = json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "name": "Bash", "input": {"command": "ls ../../jobs"}},
                {"type": "tool_use", "name": "Bash", "input": {"command": "ls ../jobs"}},
                {"type": "tool_use", "name": "Bash", "input": {"command": "cd ../.. && ls jobs"}}
            ]}});
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(1),
                attempt: 1,
                effect: 10,
                job: jobs::JobId(10),
                workspace: &lane::work_tree(&state_dir, tracker::UnitId(1), 1),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&transcript.to_string()),
            });
        })
        .found();
    assert_eq!(found.named(DETOUR).unwrap().calls, 2);
}

fn spelled(command: &str, fixture: &Fixture, state: &str) -> String {
    command
        .replace("{jobs}", &fixture.jobs())
        .replace("{root}", &fixture.root.path().display().to_string())
        .replace("{state}", state)
}

struct Owner<'a>(&'a str);

#[derive(Clone, Copy)]
enum CopiedFrom {
    Thread,
    Session,
}

impl Owner<'_> {
    fn started(&self) {
        tracing::info!(
            name: "mcp.owner_session_started",
            owner_session = self.0,
            "mcp.owner_session_started"
        );
    }

    fn called(&self, tool: &str, refused: bool) {
        tracing::info!(
            name: "tool.called",
            owner_session = self.0,
            tool,
            refused,
            "tool.called"
        );
    }

    fn started_job(&self, run: &str, job: i64) {
        self.called(lane::START_JOB_TOOL, false);
        tracing::info!(
            name: "job.started_by_owner_session",
            owner_session = self.0,
            run,
            job,
            "job.started_by_owner_session"
        );
    }

    fn copied_to_unit(&self, unit: i64, from: CopiedFrom, commands: &[&str]) {
        let (thread, session) = match from {
            CopiedFrom::Thread => (Some("t"), None),
            CopiedFrom::Session => (None, Some("s")),
        };
        let _session = tracing::info_span!("owner_session", owner_session = self.0).entered();
        let _step = tracing::info_span!("step", unit).entered();
        for (n, command) in commands.iter().enumerate() {
            tracing::debug!(
                name: "session.tool",
                unit,
                attempt = 1,
                thread,
                session,
                n,
                tool = "Bash",
                input = command,
                "session.tool"
            );
        }
        tracing::debug!(
            name: "session.tool",
            unit,
            attempt = 1,
            thread,
            session,
            subagent = "a1",
            n = 0,
            tool = "Bash",
            input = "just check",
            "session.tool"
        );
        tracing::info!(
            name: "session.ended",
            unit,
            attempt = 1,
            thread,
            session,
            tool_calls = commands.len(),
            "session.ended"
        );
    }
}

impl Fixture {
    fn found_with_owner_jobs(&self, since_micros: Option<i64>) -> FrictionList {
        self.found_offering(&["lane_lib", "clippy"], since_micros)
    }

    fn found_offering(&self, jobs: &[&str], since_micros: Option<i64>) -> FrictionList {
        let jobs: Vec<_> = jobs.iter().copied().map(String::from).collect();
        let log = StateLog::open(&self.state_dir).unwrap();
        friction(&log.calls(since_micros, &jobs).unwrap())
    }
}

fn two_owner_sessions() -> Fixture {
    Fixture::with_units(&["one"]).writes(|| {
        let (starts_jobs, reads) = (Owner("a"), Owner("b"));
        starts_jobs.started();
        reads.started();
        starts_jobs.started_job("lane_lib", 1);
        reads.called(lane::GITHUB_READ_TOOL, false);
        reads.called(lane::GITHUB_READ_TOOL, true);
        starts_jobs.started_job("lane_lib", 2);
    })
}

#[test]
fn an_owner_job_counts_the_owner_sessions_that_started_it_out_of_those_started() {
    let owners = two_owner_sessions()
        .found_with_owner_jobs(None)
        .owner_sessions;
    assert_eq!(
        owners.sessions_started, 2,
        "Key owner sessions by owner_session: they have no unit, attempt or job"
    );
    let jobs: Vec<_> = owners
        .jobs
        .iter()
        .map(|job| (job.job.as_str(), job.sessions, job.starts))
        .collect();
    assert_eq!(jobs, [("lane_lib", 1, 2), ("clippy", 0, 0)]);
    let tools: Vec<_> = owners
        .tools
        .iter()
        .map(|tool| (tool.tool.as_str(), tool.sessions, tool.calls, tool.refused))
        .collect();
    assert_eq!(
        tools,
        [
            (lane::GITHUB_READ_TOOL, 1, 2, 1),
            (lane::START_JOB_TOOL, 1, 2, 0)
        ]
    );
}

#[test]
fn a_job_started_with_a_target_counts_under_the_longest_offered_name_it_starts_with() {
    let owners = Fixture::with_units(&["one"])
        .writes(|| {
            let (targets, slow) = (Owner("a"), Owner("b"));
            targets.started_job("lane_lib", 1);
            targets.started_job("lane_lib -p mining --test friction", 2);
            targets.started_job("lane_lib -p lane --lib", 3);
            slow.started_job("lane_lib_slow", 4);
            slow.started_job("lane_lib_slow -p lane --lib", 5);
            slow.started_job("lane_lib all -p lane", 6);
        })
        .found_offering(&["lane_lib", "lane_lib_slow", "lane_lib all"], None)
        .owner_sessions;
    let jobs: Vec<_> = owners
        .jobs
        .iter()
        .map(|job| (job.job.as_str(), job.sessions, job.starts))
        .collect();
    assert_eq!(
        jobs,
        [
            ("lane_lib", 1, 3),
            ("lane_lib_slow", 1, 2),
            ("lane_lib all", 1, 1)
        ],
        "Match a logged run to the offered job it names: a target follows the name after a space"
    );
}

#[test]
fn a_start_whose_name_was_forgotten_counts_its_session_and_no_job() {
    let fixture = Fixture::with_units(&["one"]).writes(|| {
        Owner("a").started_job("lane_lib", 1);
        Owner("b").started_job("lane_lib -p lane --lib", 2);
    });
    let log = wf::log_path(&fixture.state_dir);
    let forgotten = logdb::Reader::open(&log, None)
        .unwrap()
        .query("SELECT id FROM event WHERE instr(fields, '--lib')")
        .unwrap();
    let row = logdb::Row::Event(forgotten.rows[0][0].as_i64().unwrap());
    logdb::cut(&log, &[(row, &["run"])]).unwrap();
    let owners = fixture.found_with_owner_jobs(None).owner_sessions;
    assert_eq!(owners.sessions_started, 2);
    assert_eq!((owners.jobs[0].sessions, owners.jobs[0].starts), (1, 1));
}

#[test]
fn a_period_with_owner_sessions_and_no_lane_session_prints_the_group() {
    let fixture = two_owner_sessions();
    assert_eq!(
        fixture.found_with_owner_jobs(None).human(),
        "no lane or reviewer sessions in this period

owner sessions started: 2
  harness tool calls: 4
SESSIONS  CALLS  REFUSED  HARNESS TOOL
1 of 2    2      1        github_read
1 of 2    2      0        start_job
SESSIONS  STARTS  OWNER JOB
1 of 2    2       lane_lib
0 of 2    0       clippy"
    );
    assert_eq!(
        fixture.found_with_owner_jobs(Some(i64::MAX)).human(),
        "no sessions in this period"
    );
}

#[test]
fn an_owner_session_in_the_period_counts_whole_and_one_silent_since_before_it_does_not() {
    let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
    let fixture = Fixture::with_units(&["one"]).writes(|| {
        let (silent, goes_on) = (Owner("a"), Owner("b"));
        goes_on.started_job("lane_lib", 1);
        silent.called(lane::GITHUB_READ_TOOL, false);
        pause();
        goes_on.called(lane::JOB_TOOL, false);
    });
    let log = logdb::Reader::open(&wf::log_path(&fixture.state_dir), None).unwrap();
    let last = log.query("SELECT MAX(at) FROM event").unwrap().rows[0][0].as_i64();
    let owners = fixture.found_with_owner_jobs(last).owner_sessions;
    assert_eq!((owners.sessions_started, owners.harness_tool_calls), (1, 2));
    assert_eq!((owners.jobs[0].sessions, owners.jobs[0].starts), (1, 1));
}

#[test]
fn calls_copied_from_an_owner_session_stay_with_its_unit_and_apart_from_its_harness_tool_calls() {
    for from in [CopiedFrom::Thread, CopiedFrom::Session] {
        let found = Fixture::with_units(&["one"])
            .log(&[(1, 10, vec![bash("cargo fmt")])])
            .writes(|| {
                let owner = Owner("a");
                owner.started();
                owner.called(lane::TAKE_TOOL, false);
                owner.copied_to_unit(1, from, &["just check", "just check", "ls"]);
                owner.called(lane::SUBMIT_TOOL, false);
            })
            .found_with_owner_jobs(None);
        let check = titled(&found, Kind::Command, "just check");
        assert_eq!((check.sessions, check.units, check.calls), (1, 1, 2));
        assert_eq!(found.coverage.sessions_examined, 2);
        let owners = &found.owner_sessions;
        assert_eq!(
            (
                owners.sessions_started,
                owners.harness_tool_calls,
                owners.calls_copied_to_units
            ),
            (1, 2, 3),
            "Never add the calls copied to a unit to the harness tool calls: they hold the same calls"
        );
        let human = found.human();
        for line in [
            "  harness tool calls: 2\n",
            "  calls copied to the units they took, counted there and not here: 3\n",
        ] {
            assert!(human.contains(line), "{human}");
        }
    }
}

const OWN_ISSUE: u64 = 42;

fn edit() -> ToolCall {
    (
        String::from("Edit"),
        json!({"file_path": "/w/t1/src/a.rs", "old_string": "a", "new_string": "b"}),
    )
}

fn read_inputs() -> ToolCall {
    served(lane::READ_INPUTS_TOOL, json!({}))
}

fn github_read(kind: &str, number: u64) -> ToolCall {
    served(
        lane::GITHUB_READ_TOOL,
        json!({"kind": kind, "number": number}),
    )
}

fn with_an_issue(sessions: Vec<Vec<ToolCall>>) -> FrictionList {
    let fixture = Fixture::with_units(&[]);
    let issue = json!({"repo": "o/r", "number": OWN_ISSUE});
    let unit = wf::ensure_unit(
        &fixture.state_dir,
        "github:o/r#42",
        &tracker::NewUnit {
            title: "one",
            kind: "issue",
            payload: Some(&issue),
            ..tracker::NewUnit::default()
        },
    )
    .unwrap()
    .id()
    .0;
    let sessions: Vec<_> = (10..)
        .zip(sessions)
        .map(|(job, calls)| (unit, job, calls))
        .collect();
    fixture.log(&sessions).found()
}

fn reread(list: &FrictionList) -> Option<&Friction> {
    list.named("detour:assignment-reread")
}

fn rereads_in_one_session(calls: Vec<ToolCall>) -> usize {
    let found = with_an_issue(vec![calls]);
    assert_eq!(found.coverage.sessions_judged, 1, "{found:#?}");
    reread(&found).map_or(0, |friction| friction.calls)
}

#[test]
fn every_fetch_of_the_assignment_after_the_first_and_before_the_first_edit_is_a_reread() {
    let found = with_an_issue(vec![vec![
        read_inputs(),
        read("/w/t1/.wf-gathered/issue.json"),
        github_read("issue", OWN_ISSUE),
        bash("ls"),
        edit(),
        read_inputs(),
    ]]);
    let detour = reread(&found).unwrap();
    assert_eq!((detour.kind, detour.sessions), (Kind::Detour, 1));
    assert_eq!(
        detour.calls, 2,
        "Count neither the first fetch nor one after the first edit"
    );
    let medians = detour.detour.unwrap();
    assert_eq!(medians.median_calls, 2.0);
    assert_eq!(medians.median_share_of_calls_before_first_edit, 0.5);
    let line = "median in a session that took it: 2 calls, 50% of its calls before the first edit";
    assert!(detour.human().contains(line), "{}", detour.human());
    assert!(found.human().contains(line), "{}", found.human());
}

#[test]
fn one_fetch_of_the_assignment_before_an_edit_is_no_detour() {
    let found = with_an_issue(vec![
        vec![read_inputs(), edit()],
        vec![read_inputs(), edit(), read_inputs(), read_inputs()],
        vec![read_inputs(), bash("echo x > src/a.rs"), read_inputs()],
    ]);
    assert_eq!(reread(&found), None);
}

#[test]
fn a_read_of_anything_but_the_units_own_assignment_is_no_reread() {
    for other in [
        github_read("issue", OWN_ISSUE + 1),
        github_read("pr", OWN_ISSUE),
        read("/w/t1/.wf-gathered/previous.json"),
        read("/w/t2/.wf-gathered/issue.json"),
        bash("gh issue view 43"),
        bash("ls .wf-gathered/issue.json"),
    ] {
        assert_eq!(
            rereads_in_one_session(vec![read_inputs(), other.clone(), edit()]),
            0,
            "{other:?}"
        );
    }
}

#[test]
fn a_shell_command_that_fetches_the_assignment_is_a_reread() {
    for command in [
        "cat .wf-gathered/assignment.json; ls",
        "jq -r .body /w/t1/.wf-gathered/assignment.json",
        "python3 -c 'print(open(\".wf-gathered/issue.json\").read())'",
        "gh issue view 42 --repo o/r --json body",
    ] {
        assert_eq!(
            rereads_in_one_session(vec![read_inputs(), bash(command), edit()]),
            1,
            "{command}"
        );
    }
}

#[test]
fn every_gathered_file_is_the_assignment_where_the_factory_names_none() {
    let inputs = || read("/w/t1/.wf-gathered/inputs.md");
    let in_code = |file: &str| {
        bash(&format!(
            "python3 -c 'print(open(\".wf-gathered/{file}\"))'"
        ))
    };
    for (calls, rereads) in [
        (vec![inputs(), inputs()], 1),
        (vec![inputs(), bash("cat .wf-gathered/inputs.md")], 1),
        (vec![inputs(), in_code("inputs.md")], 1),
        (vec![read_inputs(), inputs()], 1),
        (vec![inputs(), read_inputs()], 1),
        (vec![inputs(), bash("cat .wf-gathered/updates.md")], 0),
        (vec![inputs(), in_code("updates.md")], 0),
        (vec![inputs(), bash("ls .wf-gathered")], 0),
        (vec![inputs(), edit(), inputs()], 0),
    ] {
        let fixture = Fixture::with_units(&["one"]).log(&[(1, 10, calls.clone())]);
        let found = fixture.found_with_assignment_in(&[]);
        let counted = reread(&found).map_or(0, |friction| friction.calls);
        assert_eq!(counted, rereads, "{calls:?}");
    }
}

#[test]
fn a_session_with_no_edit_is_counted_whole_and_its_submit_is_not_one_of_its_calls() {
    let found = with_an_issue(vec![vec![
        read_inputs(),
        bash("ls"),
        bash("ls"),
        read_inputs(),
        served(lane::SUBMIT_TOOL, json!({"outcome": "cant"})),
    ]]);
    let detour = reread(&found).unwrap();
    assert_eq!(detour.calls, 1);
    assert_eq!(
        detour
            .detour
            .unwrap()
            .median_share_of_calls_before_first_edit,
        0.25
    );
}

#[test]
fn the_medians_are_over_the_sessions_that_reread() {
    let rereading = |times: usize| {
        let mut calls = vec![read_inputs(); times + 1];
        calls.push(edit());
        calls
    };
    let found = with_an_issue(vec![
        rereading(0),
        rereading(0),
        rereading(1),
        rereading(3),
        rereading(4),
    ]);
    let detour = reread(&found).unwrap();
    assert_eq!((detour.sessions, detour.calls), (3, 8));
    assert_eq!(detour.coverage.sessions_judged, 5);
    let medians = detour.detour.unwrap();
    assert_eq!(medians.median_calls, 3.0);
    assert_eq!(medians.median_share_of_calls_before_first_edit, 0.75);
}

#[test]
fn an_input_cut_after_the_first_edit_leaves_the_detour_judged() {
    let long = bash(&format!("echo {}", "x".repeat(lane::BASH_COMMAND_CHARS)));
    let found = with_an_issue(vec![
        vec![read_inputs(), edit(), long.clone()],
        vec![read_inputs(), long, edit()],
        vec![read_inputs(), read_inputs(), edit()],
    ]);
    assert_eq!(reread(&found).unwrap().coverage.sessions_judged, 2);
}

fn state_lookup(list: &FrictionList) -> Option<&Friction> {
    list.named("detour:state-lookup")
}

fn on_each_subject(looked: &StateLookups) -> Vec<(Subject, [usize; 3])> {
    looked
        .by_subject
        .iter()
        .map(|on| (on.subject, [on.lookups, on.calls, on.sessions]))
        .collect()
}

#[test]
fn one_shell_line_with_three_lookups_before_the_first_edit_is_one_call_on_one_subject() {
    let line = "git fetch -q && git log --oneline -5 && git status";
    let found = with_an_issue(vec![vec![bash(line), bash("ls"), edit(), bash(line)]]);
    let detour = state_lookup(&found).unwrap();
    assert_eq!(
        (detour.kind, detour.sessions, detour.calls),
        (Kind::Detour, 1, 1),
        "Count nothing after the first edit"
    );
    let looked = detour.state_lookups.as_ref().unwrap();
    assert_eq!(
        on_each_subject(looked),
        [
            (Subject::BranchAndRemote, [3, 1, 1]),
            (Subject::WorkTrees, [0, 0, 0]),
            (Subject::Tracker, [0, 0, 0]),
            (Subject::Machine, [0, 0, 0]),
        ]
    );
    for human in [detour.human(), found.human()] {
        for said in [
            "what the branch and its remote hold: 3 lookups in 1 call of 1 session",
            "median in a session that took it: 1 calls, 50% of its calls before the first edit",
        ] {
            assert!(human.contains(said), "{human}");
        }
    }
}

#[test]
fn a_session_that_only_looks_after_its_first_edit_or_reads_code_has_no_state_lookup() {
    let found = with_an_issue(vec![
        vec![
            edit(),
            bash("git fetch; git log; git status"),
            bash("free -g"),
        ],
        vec![
            bash("git log -S name -- file"),
            bash("git show HEAD~1:src/a.rs"),
            github_read("job", 9),
            edit(),
        ],
    ]);
    assert_eq!(state_lookup(&found), None);
}

#[test]
fn the_lookups_divide_over_the_four_subjects_and_sessions_that_never_edited_are_told() {
    let found = with_an_issue(vec![
        vec![
            bash("git status; free -g; df -h"),
            github_read("issue", OWN_ISSUE),
            edit(),
        ],
        vec![
            bash("git worktree list"),
            bash("gh pr list"),
            github_read("pr", 7),
            served(lane::SUBMIT_TOOL, json!({"outcome": "cant"})),
        ],
        vec![bash("ls")],
    ]);
    let detour = state_lookup(&found).unwrap();
    assert_eq!((detour.sessions, detour.calls), (2, 5));
    let looked = detour.state_lookups.as_ref().unwrap();
    assert_eq!(
        on_each_subject(looked),
        [
            (Subject::BranchAndRemote, [1, 1, 1]),
            (Subject::WorkTrees, [1, 1, 1]),
            (Subject::Tracker, [3, 3, 2]),
            (Subject::Machine, [2, 1, 1]),
        ]
    );
    assert_eq!(
        looked.never_edited,
        NeverEdited {
            sessions_judged: 2,
            sessions: 1
        }
    );
    let said = "judged sessions that never edited, counted by every call they made: 2, 1 of them with a lookup";
    assert!(detour.human().contains(said), "{}", detour.human());
}

const PULL_REQUEST: Offer = ("pull_request", "cargo test -p lane --test pull_request");
const ANY_TEST: Offer = ("test", "cargo test");
const GATE: Offer = ("gate", "cargo xtask check");
const IN_SHELL: &str = "detour:offered-command-in-shell";

fn start(name: &str) -> ToolCall {
    served(lane::START_JOB_TOOL, json!({"name": name}))
}

fn shell_calls_of(found: &FrictionList) -> Vec<(&str, usize)> {
    found
        .offered_commands
        .iter()
        .map(|used| (used.name.as_str(), used.shell_calls))
        .collect()
}

fn one_session(checks: &[Offer], jobs: &[Offer], calls: Vec<ToolCall>) -> FrictionList {
    let found = Fixture::with_units(&["one"])
        .offered(1, 10, checks, jobs)
        .log_with_offers_as_they_are(&[(1, 10, calls)])
        .found();
    assert_eq!(found.coverage.sessions_judged, 1, "{found:#?}");
    found
}

#[test]
fn an_offered_job_run_in_the_shell_with_a_filter_counts_only_where_it_was_offered() {
    let command = "cargo test -p lane --test pull_request opens_one -- --nocapture";
    let sessions = [
        (1, 10, vec![bash(command); 2]),
        (2, 11, vec![bash(command); 2]),
    ];
    let found = Fixture::with_units(&["one", "two"])
        .offered(1, 10, &[], &[PULL_REQUEST])
        .offered(2, 11, &[GATE], &[])
        .log_with_offers_as_they_are(&sessions)
        .found();
    let detour = found.named(IN_SHELL).unwrap();
    assert_eq!(
        (detour.kind, detour.sessions, detour.calls),
        (Kind::Detour, 1, 2)
    );
    assert_eq!(detour.coverage.sessions_judged, 2);
    assert_eq!(shell_calls_of(&found), [("pull_request", 2), ("gate", 0)]);
}

#[test]
fn another_target_of_the_same_program_and_subcommand_is_not_the_offered_command() {
    for other in [
        "cargo test -p lane --test check_runs",
        "cargo test -p lane",
        "echo cargo test -p lane --test pull_request",
        "echo 'cargo test -p lane --test pull_request'",
    ] {
        let found = one_session(&[], &[PULL_REQUEST], vec![bash(other); 2]);
        assert_eq!(found.named(IN_SHELL), None, "{other}");
        assert_eq!(shell_calls_of(&found), [("pull_request", 0)], "{other}");
    }
}

#[test]
fn what_stands_before_or_around_an_offered_command_does_not_hide_it() {
    for command in [
        "RUST_LOG=debug {}",
        "cd /w/t1 && {}",
        "cd /w/t1 && RUST_LOG=debug {} 2>&1 | tail -n 5",
        "time {}",
        "if {}; then echo passed; fi",
        "time RUST_BACKTRACE=1 {}",
        "if RUST_LOG=debug {}; then echo passed; fi",
        "if ! RUST_LOG=debug RUST_BACKTRACE=1 {}; then echo failed; fi",
        "for n in 1 2 3; do RUST_LOG=debug {}; done",
        "{ RUST_LOG=debug {}; }",
        "(cd /w/t1; {})",
        "said=$({} 2>&1); echo $said",
        "{} && {}",
    ] {
        let command = command.replace("{}", PULL_REQUEST.1);
        let found = one_session(&[], &[PULL_REQUEST], vec![bash(&command); 2]);
        assert_eq!(found.named(IN_SHELL).unwrap().calls, 2, "{command}");
        assert_eq!(shell_calls_of(&found), [("pull_request", 2)], "{command}");
    }
}

#[test]
fn a_session_whose_offer_is_unknown_is_not_judged() {
    let command = bash(PULL_REQUEST.1);
    let found = Fixture::with_units(&["one", "two"])
        .offered(1, 10, &[], &[PULL_REQUEST])
        .log_with_offers_as_they_are(&[
            (1, 10, vec![command.clone(); 2]),
            (2, 11, vec![command; 2]),
        ])
        .found();
    let unknown = [NotJudged {
        reason: Reason::OfferUnknown,
        sessions: 1,
    }];
    let detour = found.named(IN_SHELL).unwrap();
    assert_eq!((detour.sessions, detour.coverage.sessions_judged), (1, 1));
    assert_eq!(detour.coverage.not_judged, unknown);
    assert_eq!(found.offered_commands[0].sessions_offered, 1);
    let recurring = titled(&found, Kind::Command, "cargo test -p <arg> --test <arg>");
    assert_eq!(
        recurring.coverage.sessions_judged, 2,
        "Only a count that reads the offer leaves the session out"
    );
    assert_eq!(found.unjudged.len(), 1);
    assert_eq!(found.unjudged[0].job, Some(11));
    assert_eq!(found.unjudged[0].not_judged_by, [Kind::Detour]);
}

#[test]
fn each_offered_name_counts_the_sessions_that_ran_it_asked_for_it_and_did_both() {
    let gate = || served(lane::RUN_CHECK_TOOL, json!({"check": "gate"}));
    let sessions = [
        (1, 10, vec![bash(PULL_REQUEST.1), bash(PULL_REQUEST.1)]),
        (1, 11, vec![start("pull_request"), gate(), gate()]),
        (
            1,
            12,
            vec![start("pull_request"), bash(PULL_REQUEST.1), start("other")],
        ),
        (1, 13, vec![bash("ls")]),
    ];
    let offered = (10..14).fold(Fixture::with_units(&["one"]), |fixture, job| {
        fixture.offered(1, job, &[GATE], &[PULL_REQUEST])
    });
    let found = offered.log_with_offers_as_they_are(&sessions).found();
    let human = found.human();
    assert!(
        human.contains(
            "
IN SHELL  SHELL CALLS  ASKED FOR  BOTH  ASKED WITH  OFFERED
2 of 4    3            2 of 4     1     start_job   pull_request
0 of 4    0            1 of 4     0     run_check   gate"
        ),
        "{human}"
    );
}

#[test]
fn a_command_that_begins_with_two_offered_commands_counts_under_the_longer() {
    let found = one_session(
        &[],
        &[ANY_TEST, PULL_REQUEST],
        vec![
            bash(PULL_REQUEST.1),
            bash("cargo test -p lane --test check_runs"),
            bash("cargo test -p lane --test pull_request one"),
        ],
    );
    assert_eq!(shell_calls_of(&found), [("pull_request", 2), ("test", 1)]);
}

#[test]
fn a_test_command_typed_in_the_shell_is_the_test_job_whose_script_hands_its_words_on() {
    let script = include_str!("../../harness/src/test_target/keeps_what_passed.sh").trim_end();
    let job = json!({"name": "test", "command": ["sh", "-c", script, "test"]});
    let typed = bash("cargo test -p lane --test check_runs");
    let found = Fixture::with_units(&["one"])
        .offered_as_logged(1, 10, &json!({"may_run": [], "may_start": [job]}))
        .log_with_offers_as_they_are(&[(1, 10, vec![typed; 2])])
        .found();
    assert_eq!(found.named(IN_SHELL).unwrap().calls, 2);
    assert_eq!(shell_calls_of(&found), [("test", 2)]);
}

#[test]
fn scripts_are_ranked_by_their_work_and_what_every_session_does_is_not() {
    let script = |code: &str| bash(&format!("python3 - <<'EOF'\n{code}\nEOF"));
    let edit = "s=open('a').read()\nopen('a','w').write(s.replace('a','b'))";
    let fixture = Fixture::with_units(&["one", "two"]).log(&[
        (
            1,
            10,
            vec![
                script("import sqlite3\nprint(sqlite3.connect('a'))"),
                script(edit),
                bash("cat src/a.rs | head -5"),
            ],
        ),
        (
            2,
            11,
            vec![
                script("import sqlite3 as s\nfor row in s.connect('b').execute('x'): print(row)"),
                script(edit),
                bash("cat src/b.rs | head -9"),
            ],
        ),
    ]);
    let found = fixture.found();
    let ranked: Vec<(&str, usize)> = found
        .friction
        .iter()
        .filter(|friction| friction.kind != Kind::Read)
        .map(|friction| (friction.title.as_str(), friction.sessions))
        .collect();
    assert_eq!(ranked, [("a script that queries SQLite", 2)]);
}
