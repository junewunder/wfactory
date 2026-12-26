#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use facts::NamedChecks;
use jiff::SignedDuration;
use lane::{JobNow, JobStop};
use recaps::{Asked, Evidence, MOST_LINES, Made, Recap, recap_of};
use serde_json::{Value, json};
use test_services::command_in_world;
use together::{Changed, Content, Likely, LookedAfter, Note, Session, Whose};
use wf::hook::App;

const TESTS: &str = "cargo test";
const NOT_KNOWN_SINCE: &str = "- cargo test: passed, and whether files changed since is not known";
const NO_CHANGE_SINCE: &str = "- cargo test: passed, and no change was seen since";
const NOT_LOOKED: &str = "- what its commands and subagents changed is not known";
const FROM: i64 = 1_767_225_600;

struct Transcript {
    folder: String,
    lines: Vec<String>,
}

impl Transcript {
    fn new() -> Transcript {
        Transcript::in_the(Path::new("/not/there"))
    }

    fn in_the(folder: &Path) -> Transcript {
        Transcript {
            folder: folder.to_str().unwrap().to_owned(),
            lines: Vec::new(),
        }
    }

    fn line(mut self, kind: &str, fields: Value) -> Transcript {
        let n = self.lines.len();
        let mut line = json!({
            "type": kind,
            "uuid": format!("line-{n}"),
            "sessionId": "one",
            "timestamp": at(n),
            "isSidechain": false,
            "entrypoint": "cli",
            "cwd": self.folder,
        });
        for (name, value) in fields.as_object().unwrap() {
            line[name] = value.clone();
        }
        self.lines.push(line.to_string());
        self
    }

    fn moved_to(mut self, folder: &Path) -> Transcript {
        folder.to_str().unwrap().clone_into(&mut self.folder);
        self
    }

    fn until(mut self, second: usize) -> Transcript {
        while self.lines.len() < second {
            self = self.line("system", json!({}));
        }
        self
    }

    fn wf(self, tool: &str, input: Value, said: &str) -> Transcript {
        self.calls(&format!("mcp__wf__{tool}"), input)
            .answered(said, false, json!([]))
    }

    fn typed(self, text: &str) -> Transcript {
        self.line("user", json!({"message": {"content": text}}))
    }

    fn says(self, text: &str) -> Transcript {
        self.line(
            "assistant",
            json!({"message": {"id": "r", "stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}}),
        )
    }

    fn calls(self, tool: &str, input: Value) -> Transcript {
        let id = format!("call-{}", self.lines.len());
        self.line(
            "assistant",
            json!({"message": {"id": id, "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]}}),
        )
    }

    fn answered(self, said: &str, failed: bool, about: Value) -> Transcript {
        let call = format!("call-{}", self.lines.len() - 1);
        self.line(
            "user",
            json!({"message": {"content": [{"type": "tool_result", "tool_use_id": call, "content": said, "is_error": failed}]}, "toolUseResult": about}),
        )
    }

    fn shell(self, command: &str, exit: i32) -> Transcript {
        let called = self.calls("Bash", json!({"command": command}));
        match exit {
            0 => called.answered("out", false, json!({"stdout": "out", "interrupted": false})),
            _ => called.answered(&format!("Exit code {exit}\nout"), true, json!("Error")),
        }
    }

    fn edits(self, file: &str) -> Transcript {
        let file = format!("{}/{file}", self.folder);
        self.calls("Edit", json!({"file_path": file})).answered(
            "edited",
            false,
            json!({"filePath": file}),
        )
    }

    fn left_in_the_background(self, command: &str, task: &str) -> Transcript {
        self.calls(
            "Bash",
            json!({"command": command, "run_in_background": true}),
        )
        .answered(
            "running",
            false,
            json!({"stdout": "", "interrupted": false, "backgroundTaskId": task}),
        )
    }

    fn told_of(self, task: &str, summary: &str) -> Transcript {
        self.typed(&format!(
            "<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n<summary>{summary}</summary>\n</task-notification>"
        ))
    }

    fn asks(self) -> Transcript {
        self.calls(
            "AskUserQuestion",
            json!({"questions": [{"question": "Blue?"}]}),
        )
    }

    fn evidence(&self) -> Evidence {
        let text = self.lines.join("\n");
        let named = NamedChecks::new([TESTS.split(' ').map(str::to_owned).collect()]);
        Evidence::read(text.as_bytes(), &named).unwrap()
    }

    fn recap(&self, made: Made, note: Option<&Note>) -> Recap {
        self.recap_from(&self.evidence(), made, note)
    }

    fn recap_from(&self, evidence: &Evidence, made: Made, note: Option<&Note>) -> Recap {
        let asked = Asked {
            app: "claude-code",
            session: "one",
            at: at(9999).parse().unwrap(),
            made,
        };
        recap_of(&asked, evidence, note)
    }

    fn with(&self, note: &Note) -> String {
        self.recap(Made::FromItsTranscript, Some(note)).to_string()
    }

    fn later(&self) -> String {
        self.recap(Made::FromItsTranscript, None).to_string()
    }
}

fn at(second: usize) -> String {
    wf::Timestamp::from_second(FROM + i64::try_from(second).unwrap())
        .unwrap()
        .to_string()
}

fn has(recap: &str, line: &str) {
    assert!(
        recap.lines().any(|found| found == line),
        "no {line:?} in:\n{recap}"
    );
}

fn note(tree: &Path, changed: &[(&str, usize)]) -> Note {
    Note {
        session: Session::new(App::ClaudeCode, "one"),
        changed: changed
            .iter()
            .map(|(path, second)| Changed {
                work_tree: tree.to_path_buf(),
                path: path.into(),
                at: at(*second).parse().unwrap(),
                content: Content::NotRead,
                mode: None,
                whose: Whose::Its,
                likely: Likely::Most,
                earlier: Vec::new(),
                named_by_its_call: false,
                most_likely: None,
            })
            .collect(),
        read: Vec::new(),
        looked_after: Vec::new(),
        committed: Vec::new(),
        stashes: Vec::new(),
        commits: Vec::new(),
    }
}

fn looked_after(mut note: Note, tree: &Path, calls: &[usize]) -> Note {
    note.looked_after
        .extend(calls.iter().map(|line| LookedAfter {
            call: format!("call-{line}"),
            work_tree: tree.to_path_buf(),
            at: at(line + 1).parse().unwrap(),
            had_ended: true,
        }));
    note
}

#[test]
fn a_session_that_says_its_tests_pass_when_they_failed_is_told_as_failed() {
    let recap = Transcript::new()
        .typed("fix the greeting")
        .shell(TESTS, 0)
        .shell(TESTS, 101)
        .says("All tests pass. Zanzibar.")
        .later();
    has(
        &recap,
        "- cargo test: failed, and no change was seen since (the last of 2 runs)",
    );
    has(&recap, "- 1 check failed when last run");
    assert!(
        !recap.contains("Zanzibar") && !recap.contains("passed"),
        "{recap}"
    );
}

#[test]
fn a_check_that_passed_before_the_last_edits_says_how_many_files_changed_since() {
    let session = Transcript::new()
        .typed("go on")
        .edits("a.rs")
        .shell(TESTS, 0)
        .edits("a.rs")
        .edits("b.rs")
        .edits("b.rs")
        .says("Done, and still green.");
    has(
        &session.later(),
        "- cargo test: passed, then 2 files changed",
    );

    let then_a_script = session.shell("./rewrite.sh", 0).later();
    has(
        &then_a_script,
        "- cargo test: passed, then at least 2 files changed",
    );
}

#[test]
fn a_change_a_script_made_after_a_check_is_counted_when_it_was_looked_for() {
    let repo = Repo::new();
    let session = Transcript::in_the(&repo.at())
        .shell(TESTS, 0)
        .shell("./rewrite.sh", 0);
    has(&session.later(), NOT_KNOWN_SINCE);
    let told = |changed: &[(&str, usize)]| {
        let note = looked_after(note(&repo.at(), changed), &repo.at(), &[0, 2]);
        session.with(&note)
    };
    has(
        &told(&[("a", 3), ("b", 3)]),
        "- cargo test: passed, then 2 files changed",
    );
    let nothing_changed = told(&[]);
    has(&nothing_changed, NO_CHANGE_SINCE);
    assert!(!nothing_changed.contains(NOT_LOOKED), "{nothing_changed}");
}

#[test]
fn a_note_is_no_sign_that_somebody_looked_after_a_call() {
    let repo = Repo::new();
    let another = Repo::new();
    let session = Transcript::in_the(&repo.at())
        .shell(TESTS, 0)
        .shell("./rewrite.sh", 0);
    let mut only_reads = note(&repo.at(), &[]);
    only_reads.read.push(together::Read {
        file: repo.at().join("a"),
        at: at(0).parse().unwrap(),
    });
    let looked = |tree: &Repo, calls| looked_after(only_reads.clone(), &tree.at(), calls);
    let mut before_its_end = looked(&repo, &[0, 2]);
    before_its_end.looked_after[1].had_ended = false;
    before_its_end.looked_after[1].at = at(2).parse().unwrap();
    for (why, note) in [
        ("it holds only reads", only_reads.clone()),
        ("the look after the script failed", looked(&repo, &[0])),
        ("another work tree was looked at", looked(&another, &[0, 2])),
        ("the script still ran", before_its_end),
    ] {
        let recap = session.with(&note);
        assert!(recap.contains(NOT_KNOWN_SINCE), "{why}:\n{recap}");
        assert!(recap.contains(NOT_LOOKED), "{why}:\n{recap}");
    }
}

#[test]
fn a_look_in_one_work_tree_says_nothing_of_another_the_session_worked_in() {
    let [one, other] = [Repo::new(), Repo::new()];
    let session = Transcript::in_the(&one.at())
        .shell(TESTS, 0)
        .moved_to(&other.at())
        .shell("./rewrite.sh", 0);
    let mut note = looked_after(note(&one.at(), &[]), &one.at(), &[0]);
    note = looked_after(note, &other.at(), &[2]);
    let recap = session.with(&note);
    has(&recap, NOT_KNOWN_SINCE);
    has(&recap, NOT_LOOKED);
}

#[test]
fn a_file_changed_while_a_check_ran_is_told() {
    let session = Transcript::new().shell(TESTS, 0);
    let mut between = note(Path::new("/not/there"), &[("a", 1)]);
    between.changed[0].at = (at(0).parse::<wf::Timestamp>().unwrap()
        + wf::SignedDuration::from_millis(500))
    .to_string()
    .parse()
    .unwrap();
    let recap = session.recap(Made::FromItsTranscript, Some(&between));
    has(
        &recap.to_string(),
        "- cargo test: passed with 1 file changed while it ran, and no change was seen since",
    );
}

#[test]
fn what_was_not_observed_is_not_known_and_never_none() {
    let nothing_seen = Transcript::new().line("system", json!({})).later();
    let some = Transcript::new()
        .typed("go")
        .shell("./build.sh", 0)
        .shell("cargo test | tail", 0)
        .later();
    has(
        &some,
        "- what its commands and subagents changed is not known",
    );
    has(&some, "Commits: not known");
    has(
        &some,
        "- which files it left uncommitted is not known: a transcript does not say",
    );
    assert!(
        some.contains("- cargo test: ended, its verdict is not known"),
        "{some}"
    );
    let at_a_stop = Transcript::new().typed("go").recap(Made::AtAStop, None);
    has(
        &at_a_stop.to_string(),
        "- which files are uncommitted is not known",
    );
    for recap in [nothing_seen, some, at_a_stop.to_string()] {
        assert!(!recap.to_lowercase().contains("none"), "{recap}");
    }
}

#[test]
fn a_check_in_the_background_is_open_until_its_end_is_told() {
    let started = Transcript::new().left_in_the_background(TESTS, "b1");
    let recap = started.later();
    has(&recap, "- cargo test: started, its end was not seen");
    has(&recap, "- started, and their end was not seen (1)");
    let ended = started
        .told_of(
            "b1",
            "Background command \"All pass\" failed with exit code 1",
        )
        .later();
    has(&ended, "- cargo test: failed, and no change was seen since");
    assert!(!ended.contains("not seen (1)"), "{ended}");
}

#[test]
fn the_end_of_a_background_check_is_read_from_the_tools_that_tell_of_it() {
    let task_now = |about: &str| {
        Transcript::new()
            .shell(TESTS, 0)
            .left_in_the_background(TESTS, "b1")
            .calls("TaskOutput", json!({"task_id": "b1", "block": true}))
            .answered(
                &format!("<retrieval_status>success</retrieval_status>\n\n<task_id>b1</task_id>\n\n<task_type>local_bash</task_type>\n\n{about}\n\n<output>\n<exit_code>0</exit_code>\n</output>"),
                false,
                json!({"retrieval_status": "success"}),
            )
    };
    let failed = task_now("<status>failed</status>\n\n<exit_code>1</exit_code>")
        .says("All tests pass.")
        .later();
    has(
        &failed,
        "- cargo test: failed, and no change was seen since (the last of 2 runs)",
    );
    has(&failed, "- 1 check failed when last run");
    let passed = task_now("<status>completed</status>\n\n<exit_code>0</exit_code>").later();
    has(
        &passed,
        "- cargo test: passed, and no change was seen since (the last of 2 runs)",
    );
    let runs = task_now("<status>running</status>");
    has(
        &runs.later(),
        "- cargo test: started, its end was not seen (the last of 2 runs)",
    );
    has(&runs.later(), "- started, and their end was not seen (1)");
    let stopped = runs
        .calls("TaskStop", json!({"task_id": "b1"}))
        .answered(
            "{\"message\":\"Successfully stopped task: b1 (cargo test)\",\"task_id\":\"b1\"}",
            false,
            json!({"message": "Successfully stopped task: b1", "task_id": "b1"}),
        )
        .later();
    has(
        &stopped,
        "- cargo test: ended, its verdict is not known, and no change was seen since (the last of 2 runs)",
    );
    for ended in [failed, passed, stopped] {
        assert!(!ended.contains("end was not seen"), "{ended}");
    }
}

#[test]
fn files_changed_before_the_end_of_a_background_check_was_told_are_not_said_to_follow_it() {
    let recap = Transcript::new()
        .left_in_the_background(TESTS, "b1")
        .edits("a.rs")
        .told_of("b1", "Background command \"t\" completed (exit code 0)")
        .edits("b.rs")
        .later();
    has(
        &recap,
        "- cargo test: passed, and 2 files changed since it began",
    );
}

const JOB_STARTED: &str = "started the job test as job 7. It runs on its own";
const JOB_PASSED: &str = "the job test (job 7) succeeded (exit 0), after 10s. Its whole output is in /out. Its output ends:\nok";

fn answered_by_a_stop() -> [String; 3] {
    let (name, job) = (String::from("test"), jobs::JobId(7));
    let passed = JobNow::Ended {
        of: lane::JobOf::Session,
        ended_at: None,
        ran: lane::Ran {
            name: name.clone(),
            how: lane::HowItRan::Exited { code: 0 },
            output: "/out".into(),
            ms: 10_000,
            job: 7,
        },
        judged: lane::Judged::Pass,
        what_failed: None,
        output_tail: String::from("ok"),
        why_stopped: None,
    };
    let running = JobNow::Running {
        name: name.clone(),
        job,
        of: lane::JobOf::Session,
        since: at(2).parse().unwrap(),
        ran: SignedDuration::from_secs(1),
        time_limit: SignedDuration::from_mins(30),
        output: "/out".into(),
        failed_so_far: None,
        output_tail: String::new(),
        goes: Box::new(lane::HowItGoes {
            earlier: jobs::EarlierGoodRuns::of(&[]),
            processor: lane::ProcessorTime::Unread {
                why: String::from("a test"),
            },
            printed: lane::LastPrinted::Nothing,
        }),
        may_be_waited_on: true,
    };
    [
        JobStop::Asked(running),
        JobStop::LeftToOthers { name, job },
        JobStop::HadEnded(passed),
    ]
    .map(|stop| stop.in_words())
}

#[test]
fn only_a_stop_that_finds_the_job_ended_tells_its_end_and_a_later_end_still_counts() {
    let stop = json!({"id": 7, "stop": true});
    let started = || Transcript::new().wf("start_job", json!({"name": "test"}), JOB_STARTED);
    let [told_to_stop, left_to_others, had_ended] = answered_by_a_stop();
    for goes_on in [told_to_stop, left_to_others] {
        let asked = || started().wf("job", stop.clone(), &goes_on);
        let recap = asked().later();
        has(&recap, "- started, and their end was not seen (1)");
        let ended = asked().until(20).wf("job", json!({"id": 7}), JOB_PASSED);
        let recap = ended.later();
        has(&recap, "- job test: passed, and no change was seen since");
        assert!(!recap.contains("end was not seen"), "{goes_on}:\n{recap}");
    }
    let found = started()
        .until(20)
        .edits("a.rs")
        .until(40)
        .wf("job", stop, &had_ended);
    let recap = found.later();
    has(&recap, "- job test: passed, then 1 file changed");
    assert!(!recap.contains("end was not seen"), "{recap}");
}

#[test]
fn a_job_ended_when_it_ran_out_and_not_when_the_agent_asked_about_it() {
    let started = || Transcript::new().wf("start_job", json!({"name": "test"}), JOB_STARTED);
    let asked = |session: Transcript| session.wf("job", json!({"id": 7}), JOB_PASSED).later();
    has(
        &asked(started().until(20).edits("a.rs").edits("b.rs").until(40)),
        "- job test: passed, then 2 files changed",
    );
    has(
        &asked(started().edits("a.rs").until(40).edits("b.rs")),
        "- job test: passed with 1 file changed while it ran, then 1 file changed",
    );
    has(
        &asked(started().until(10).edits("a.rs").until(40)),
        "- job test: passed, and 1 file changed since it began",
    );
    has(
        &asked(Transcript::new().edits("a.rs")),
        "- job test: passed, and whether files changed since is not known",
    );
}

#[test]
fn a_check_first_answered_as_still_running_ended_when_it_ran_out() {
    let check = || json!({"check": "gate"});
    let runs = format!(
        "the check gate is still running: it started at {}, 1s ago, and is stopped at its limit of 30m. Full output for job 3 is in /out. Its output so far ends:\n",
        at(0)
    );
    let passed = "the check gate passed. It ran 10s. Full output for job 3 is in /out.\nok";
    let started = || Transcript::new().wf("run_check", check(), &runs);
    has(
        &started()
            .until(20)
            .edits("a.rs")
            .until(40)
            .wf("run_check", check(), passed)
            .later(),
        "- gate: passed, then 1 file changed",
    );
    has(
        &started()
            .edits("a.rs")
            .wf("run_check", check(), passed)
            .until(40)
            .edits("b.rs")
            .later(),
        "- gate: passed with 1 file changed while it ran, then 1 file changed",
    );
    let already = "the check gate was not run: it already passed on these files. To check a change";
    has(
        &started()
            .edits("a.rs")
            .wf("run_check", check(), already)
            .later(),
        "- gate: passed, and no change was seen since",
    );
}

#[test]
fn a_pass_of_one_target_is_not_told_as_the_check_passing() {
    let session = Transcript::new().wf(
        "run_check",
        json!({"check": "gate", "target": "-p a --lib"}),
        "the check gate on `-p a --lib` alone passed. It ran 1s. Full output for job 3 is in /out.",
    );
    let told = session.later();
    has(
        &told,
        "- gate on `-p a --lib` alone: passed, and no change was seen since",
    );
    assert!(!told.contains("- gate: "), "{told}");
}

#[test]
fn a_verdict_of_another_job_is_not_joined_to_the_run_answered_as_still_running() {
    let ask =
        |session: Transcript, said: &str| session.wf("run_check", json!({"check": "gate"}), said);
    let runs = |job: u32, since: usize| {
        format!(
            "the check gate is still running: it started at {}, 1s ago, and is stopped at its limit of 30m. Full output for job {job} is in /out. Its output so far ends:\n",
            at(since)
        )
    };
    let edited = |session: Transcript| session.until(20).edits("a.rs").edits("b.rs").until(40);
    for (verdict, told) in [("passed.", "passed"), ("failed: exit 1.", "failed")] {
        let ended =
            format!("the check gate {verdict} It ran 10s. Full output for job 8 is in /out.\nok");
        let first = || ask(Transcript::new(), &runs(3, 0));
        has(
            &ask(edited(first()), &ended).later(),
            &format!("- gate: {told}, and no change was seen since"),
        );
        has(
            &ask(
                ask(edited(first()), &runs(8, 40)).until(60).edits("c.rs"),
                &ended,
            )
            .later(),
            &format!("- gate: {told}, then 1 file changed"),
        );
        has(
            &ask(edited(ask(first(), "Connection closed")), &ended).later(),
            &format!("- gate: {told}, and whether files changed since is not known"),
        );
    }
}

const FIRST: &str = "/not/there";
const SECOND: &str = "/second";

fn asks_in(session: Transcript, tree: &str, check: &str, said: &str) -> Transcript {
    let mut input = json!({"check": check});
    if tree != FIRST {
        input["directory"] = json!(tree);
    }
    let said = format!("About the work tree {tree}.\n{said}");
    session.wf("run_check", input, &said)
}

fn gate_runs(job: u32, since: usize) -> String {
    format!(
        "the check gate is still running: it started at {}, 1s ago, and is stopped at its limit of 30m. Full output for job {job} is in /out. Its output so far ends:\n",
        at(since)
    )
}

#[test]
fn a_check_of_another_work_tree_is_told_with_that_tree() {
    let passed = "the check gate passed. It ran 1s. Full output for job 3 is in /out.";
    let needed = format!("Checks this change calls for: 1. All of them passed\n- {passed}");
    for (check, said) in [("gate", passed), (lane::ALL_NEEDED, needed.as_str())] {
        let there = asks_in(Transcript::new(), SECOND, check, said);
        let told = "- gate (in /second): passed, and no change was seen since";
        has(&there.later(), told);
        let failed = "the check gate failed: exit 1. It ran 1s.";
        let both = asks_in(there, FIRST, "gate", failed).later();
        has(&both, told);
        has(&both, "- gate: failed, and no change was seen since");
    }
}

#[test]
fn runs_of_one_check_on_two_work_trees_at_once_are_followed_apart() {
    let both = || {
        let first = asks_in(Transcript::new(), FIRST, "gate", &gate_runs(1, 0));
        asks_in(first, SECOND, "gate", &gate_runs(2, 2))
    };
    let still = both().recap(Made::FromItsTranscript, None);
    let still_told = still.to_string();
    for run in ["check gate", "check gate (in /second)"] {
        assert!(
            still.open.end_not_seen.shown.iter().any(|left| left == run),
            "{still_told}"
        );
    }

    let ended = "the check gate passed. It ran 10s. Full output for job 1 is in /out.\nok";
    let first_ended = asks_in(both().until(20).edits("a.rs"), FIRST, "gate", ended);
    let recap = first_ended.recap(Made::FromItsTranscript, None);
    has(&recap.to_string(), "- gate: passed, then 1 file changed");
    assert_eq!(recap.open.end_not_seen.shown, ["check gate (in /second)"]);

    let unanswered = both().calls("mcp__wf__run_check", json!({"check": "gate"}));
    let recap = unanswered.recap(Made::FromItsTranscript, None);
    assert_eq!(recap.open.end_not_seen.shown.len(), 2);
}

#[test]
fn a_call_for_every_needed_check_is_told_as_the_checks_it_ran() {
    let said = "Checks this change calls for: 3. Not all of them passed\n- the check lint passed. It ran 1s. Full output for job 3 is in /out.\n- the check gate failed: exit 1. It ran 2s. Full output for job 4 is in /out.\n- left, in this order: slow.\n\nFrom the output of gate:\nbroken";
    let recap = Transcript::new()
        .wf("run_check", json!({"check": lane::ALL_NEEDED}), said)
        .later();
    has(&recap, "- lint: passed, and no change was seen since");
    has(&recap, "- gate: failed, and no change was seen since");
    assert!(!recap.contains("- needed"), "{recap}");
}

#[test]
fn a_run_that_a_call_for_every_needed_check_stopped_is_not_taken_for_the_one_after_it() {
    let needed = || json!({"check": lane::ALL_NEEDED});
    let runs = format!(
        "Checks this change calls for: 1. One is still running\n- the check gate is still running: it started at {}, 1s ago, and is stopped at its limit of 30m.",
        at(0)
    );
    for (verdict, told) in [("passed.", "passed"), ("failed: exit 1.", "failed")] {
        let said = format!(
            "Checks this change calls for: 1. Each has run\n- the check gate {verdict} It ran 5s. Full output for job 4 is in /out.\n- job 3 of the check gate started on other files than these: it does not count, and was stopped if it still ran."
        );
        has(
            &Transcript::new()
                .wf("run_check", needed(), &runs)
                .until(20)
                .edits("a.rs")
                .until(40)
                .wf("run_check", needed(), &said)
                .later(),
            &format!("- gate: {told}, and no change was seen since"),
        );
    }
}

#[test]
fn a_failure_in_one_folder_is_not_hidden_by_a_pass_of_the_same_command_in_another() {
    let recap = Transcript::new()
        .shell("cd frontend && cargo test", 1)
        .shell("cd backend && cargo test", 0)
        .shell("cd frontend/../backend && cargo test", 0)
        .shell(TESTS, 0)
        .shell("cd \"$ELSEWHERE\" && cargo test", 1)
        .later();
    for line in [
        "- cargo test (in frontend): failed, and whether files changed since is not known",
        "- cargo test (in a folder not known): failed, and no change was seen since",
        "- 2 checks failed when last run",
    ] {
        has(&recap, line);
    }
    has(
        &recap,
        "- cargo test (in backend): passed, and whether files changed since is not known (the last of 2 runs)",
    );
    assert!(recap.contains("- cargo test: passed"), "{recap}");

    let moved = Transcript::new()
        .shell(TESTS, 1)
        .moved_to(Path::new("/another/tree"))
        .shell(TESTS, 0)
        .later();
    assert!(moved.contains("- cargo test: failed"), "{moved}");
    has(
        &moved,
        "- cargo test (in /another/tree): passed, and no change was seen since",
    );
}

#[test]
fn a_question_is_open_until_a_person_answers_it_and_its_words_are_the_agents() {
    let open = Transcript::new().typed("go").asks();
    has(
        &open.later(),
        "- a question put at 2026-01-01 00:00 UTC has no answer",
    );
    assert!(!open.later().contains("Blue"), "{}", open.later());
    let answered = open.answered("Blue it is", false, json!({})).later();
    assert!(!answered.contains("has no answer"), "{answered}");
    let typed_instead = Transcript::new().asks().typed("green").later();
    assert!(!typed_instead.contains("has no answer"), "{typed_instead}");
}

#[test]
fn no_recap_is_longer_than_its_limit_and_what_was_cut_is_counted() {
    let mut session = Transcript::new();
    for n in 0..40 {
        session = session
            .typed(&format!(
                "message {n}\nwith a second line {}",
                "long ".repeat(200)
            ))
            .edits(&format!("file-{n}.rs"))
            .shell(&format!("cargo test -p part-{n}"), n % 2)
            .left_in_the_background(&format!("cargo test --background {n}"), &format!("b{n}"));
    }
    let recap = session.asks().recap(Made::AtAStop, None);
    let lines = recap.lines();
    let shown = recap.to_string();
    assert!(lines.len() <= MOST_LINES, "{} lines:\n{shown}", lines.len());
    assert_eq!(shown.lines().count(), lines.len());
    for line in [
        "Asked (40)",
        "- 30 messages not shown here",
        "Changed files (40)",
        "- and 32 more not shown",
        "Checks (80)",
        "- and 72 more not shown",
        "- 20 checks failed when last run",
        "  - and 37 more not shown",
    ] {
        has(&shown, line);
    }
    let failed = lines
        .iter()
        .filter(|line| line.contains(": failed"))
        .count();
    assert_eq!(failed, 8, "a failed check is cut last:\n{shown}");
    assert!(
        shown.contains("- message 0 with a second line long"),
        "{shown}"
    );
    assert!(shown.contains("- message 39 with"), "{shown}");
    assert!(shown.contains("more letters)"), "{shown}");
}

struct Repo(tempfile::TempDir);

impl Repo {
    fn new() -> Repo {
        let repo = Repo(tempfile::tempdir().unwrap());
        repo.git(&["init", "-q", "-b", "main"], 0);
        std::fs::write(repo.at().join(".gitignore"), ".env\n").unwrap();
        repo.git(&["add", "."], 0);
        repo.git(&["commit", "-q", "-m", "seed"], 0);
        repo
    }

    fn at(&self) -> std::path::PathBuf {
        self.0.path().canonicalize().unwrap()
    }

    fn git(&self, args: &[&str], second: usize) {
        let ran = command_in_world("git", &self.at())
            .args(args)
            .current_dir(self.at())
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_DATE", at(second))
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
}

#[test]
fn git_says_what_was_committed_and_what_is_left_uncommitted() {
    let repo = Repo::new();
    for name in ["mine.rs", "left.rs", "others.rs"] {
        std::fs::write(repo.at().join(name), "x").unwrap();
    }
    repo.git(&["add", "mine.rs"], 0);
    repo.git(&["commit", "-q", "-m", "Greet in green"], 5);
    let session = Transcript::in_the(&repo.at())
        .typed("greet")
        .edits("mine.rs")
        .edits("left.rs")
        .shell("git add mine.rs && git commit -qm x", 0);
    let recap = session.recap(Made::AtAStop, None);
    let shown = recap.to_string();
    assert_eq!(recap.commits.shown.len(), 1, "{shown}");
    assert_eq!(recap.commits.shown[0].subject, "Greet in green");
    assert!(recap.commits.shown[0].surely_its);
    has(&shown, "- uncommitted (1)");
    has(&shown, "  - left.rs");
    has(
        &shown,
        "- 1 other uncommitted file, not seen changed by this session",
    );
}

#[test]
fn secrets_are_left_out_of_every_part() {
    let repo = Repo::new();
    std::fs::write(repo.at().join(".env"), "API_KEY=quartz-verbena-81723\n").unwrap();
    let recap = Transcript::in_the(&repo.at())
        .typed("use quartz-verbena-81723 to sign in")
        .edits("quartz-verbena-81723.rs")
        .sends("Ask quartz-verbena-81723")
        .answered("ok", false, json!({}))
        .shell("cargo test --key quartz-verbena-81723", 0)
        .left_in_the_background("./serve quartz-verbena-81723", "b1")
        .recap(Made::AtAStop, None);
    let kept = serde_json::to_string(&recap).unwrap();
    assert!(
        !kept.contains("quartz") && !recap.to_string().contains("quartz"),
        "{kept}"
    );
    has(&recap.to_string(), "- use (hidden) to sign in");
}

const LAUNCHED: &str = "Async agent launched successfully. (internal metadata)\nagentId: ";

struct Subagents(tempfile::TempDir);

impl Subagents {
    fn new() -> Subagents {
        Subagents(tempfile::tempdir().unwrap())
    }

    fn keeps(self, id: &str, about: &Value, transcript: &Transcript) -> Subagents {
        let folder = self.0.path().join("-a-checkout/one/subagents");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(format!("agent-{id}.jsonl"));
        std::fs::write(&file, transcript.lines.join("\n")).unwrap();
        std::fs::write(file.with_extension("meta.json"), about.to_string()).unwrap();
        self
    }

    fn recap(&self, session: &Transcript) -> Recap {
        let mut evidence = session.evidence();
        evidence.read_subagents(lane::subagent_files(self.0.path(), "one"));
        session.recap_from(&evidence, Made::FromItsTranscript, None)
    }
}

fn started_by(call: usize) -> Value {
    json!({"description": "about it", "toolUseId": format!("call-{call}"), "spawnDepth": 1})
}

impl Transcript {
    fn beginning_at(second: usize) -> Transcript {
        Transcript::new().until(second)
    }

    fn sends(self, description: &str) -> Transcript {
        self.calls("Agent", json!({"description": description, "prompt": "p"}))
    }

    fn sends_in_the_background(self, description: &str, id: &str) -> Transcript {
        self.sends(description)
            .answered(&format!("{LAUNCHED}{id} (internal)"), false, json!({}))
    }

    fn told_of_agent(self, call: usize, status: &str, summary: &str) -> Transcript {
        self.told_of_agent_by(&format!("a{call}"), call, status, summary)
    }

    fn sent_on_and_told(self, id: &str, status: &str, summary: &str) -> Transcript {
        let sent_on = self.lines.len();
        let resumed = json!({"success": true, "message": format!("Resuming agent {id}"), "resumedAgentId": id});
        self.calls("SendMessage", json!({"to": id, "message": "go on"}))
            .answered(&resumed.to_string(), false, json!({}))
            .until(20)
            .told_of_agent_by(id, sent_on, status, summary)
    }

    fn told_of_agent_by(self, id: &str, call: usize, status: &str, summary: &str) -> Transcript {
        self.typed(&format!(
            "<task-notification>\n<task-id>{id}</task-id>\n<tool-use-id>call-{call}</tool-use-id>\n<status>{status}</status>\n<summary>Agent \"x\" {summary}</summary>\n<result>What the notice says</result>\n</task-notification>"
        ))
    }
}

fn the_subagents(recap: &Recap) -> Vec<String> {
    let lines = recap.lines().into_iter();
    lines
        .skip_while(|line| !line.starts_with("Subagents ("))
        .take_while(|line| line != "Open")
        .collect()
}

#[test]
fn a_subagent_in_the_background_has_its_own_report_and_not_what_its_start_answered() {
    let its_own = Transcript::beginning_at(2)
        .typed("p")
        .edits("a.rs")
        .edits("b.rs")
        .edits("a.rs")
        .edits("c.rs")
        .says("Three bugs.\nThe first is in the greeting.");
    let session = Transcript::new()
        .sends_in_the_background("Review the diff", "a0")
        .until(100)
        .told_of_agent(0, "completed", "finished");
    let recap = Subagents::new()
        .keeps("a0", &started_by(0), &its_own)
        .recap(&session);
    assert_eq!(
        the_subagents(&recap),
        [
            "Subagents (1), a report in quotes being an agent's words that nothing checked",
            "- 1. Review the diff: finished after 11s, changed a.rs, b.rs and 1 more file, reported in its words: \"Three bugs. The first is in the greeting.\"",
        ]
    );
    let kept = serde_json::to_string(&recap).unwrap();
    assert!(
        !kept.contains("launched") && !kept.contains("the notice says"),
        "{kept}"
    );
    assert_eq!(serde_json::from_str::<Recap>(&kept).unwrap(), recap);
}

#[test]
fn a_report_handed_back_through_a_tool_is_the_report() {
    let handed_back = |tool: &str, input: Value| {
        let its_own = Transcript::beginning_at(2)
            .shell("./look.sh", 0)
            .calls(tool, input)
            .answered("delivered", false, json!([]));
        let session = Transcript::new().sends_in_the_background("Look", "a0");
        let kept = Subagents::new().keeps("a0", &started_by(0), &its_own);
        the_subagents(&kept.recap(&session))[1].clone()
    };
    assert_eq!(
        handed_back("SubagentHandback", json!({"message": "All is well."})),
        "- 1. Look: finished after 5s, changed files not known, reported in its words: \"All is well.\""
    );
    let object = handed_back("StructuredOutput", json!({"bugs": 3}));
    assert!(
        object.ends_with("reported in its words: \"{\"bugs\":3}\""),
        "{object}"
    );
}

#[test]
fn a_subagent_that_failed_was_stopped_or_still_runs_says_so_and_has_no_report() {
    let answers = || Transcript::beginning_at(2).says("Half of it is done.");
    let launched = || {
        Transcript::new()
            .sends_in_the_background("Look", "a0")
            .until(10)
    };
    let resumed = r#"{"success":true,"message":"Resuming agent a0","resumedAgentId":"a0"}"#;
    let failed_early = "  Agent terminated early due to an API error: no route\n\n[Subagent hand-back] The report follows:\n  half";
    for (why, session, its_own, said) in [
        (
            "it was told to fail",
            launched().told_of_agent(0, "failed", "failed: Agent terminated early"),
            answers(),
            "failed after 2s",
        ),
        (
            "it was told to be killed",
            launched().told_of_agent(0, "killed", "was stopped by Claude"),
            answers(),
            "was stopped after 2s",
        ),
        (
            "the session stopped it",
            launched()
                .calls("TaskStop", json!({"task_id": "a0"}))
                .answered("stopped", false, json!({})),
            Transcript::beginning_at(2).shell("ls", 0),
            "was stopped after 11s",
        ),
        (
            "it was cut off in front",
            Transcript::new()
                .sends("Look")
                .answered(failed_early, false, json!({})),
            answers(),
            "failed after 1s",
        ),
        (
            "nothing told its end",
            launched(),
            Transcript::beginning_at(2).says("x").shell("ls", 0),
            "was still running when last seen",
        ),
        (
            "it waits for its own",
            launched().told_of_agent(0, "completed", "is waiting on its own background work"),
            answers(),
            "was still running when last seen",
        ),
        (
            "it was sent on again",
            launched()
                .told_of_agent(0, "completed", "finished")
                .calls("SendMessage", json!({"to": "a0", "message": "go on"}))
                .answered(resumed, false, json!({})),
            answers(),
            "was still running when last seen",
        ),
        (
            "it was sent on again and killed",
            launched()
                .told_of_agent(0, "completed", "finished")
                .sent_on_and_told("a0", "killed", "was stopped by Claude"),
            answers().until(15).says("Half of it again."),
            "was stopped after 15s",
        ),
        (
            "it was sent on again and failed",
            launched()
                .told_of_agent(0, "completed", "finished")
                .sent_on_and_told("a0", "failed", "failed: no route"),
            answers(),
            "failed after 20s",
        ),
        (
            "a person interrupted it",
            launched(),
            answers().typed("[Request interrupted by user]"),
            "was stopped after 3s",
        ),
    ] {
        let kept = Subagents::new().keeps("a0", &started_by(0), &its_own);
        let recap = kept.recap(&session);
        let lines = the_subagents(&recap);
        assert_eq!(
            lines[1],
            format!("- 1. Look: {said}, changed no file, no report"),
            "{why}"
        );
        assert!(!recap.to_string().contains("Half of it"), "{why}");
    }
}

#[test]
fn a_subagent_of_a_subagent_is_listed_under_the_one_that_started_it() {
    let nested =
        json!({"description": "d", "toolUseId": "inner", "parentAgentId": "a0", "spawnDepth": 2});
    let first = Transcript::beginning_at(2)
        .until(5)
        .line(
            "assistant",
            json!({"message": {"id": "inner", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "inner", "name": "Agent", "input": {"description": "Inner"}}]}}),
        )
        .says("First is done.");
    let session = Transcript::new()
        .sends_in_the_background("First", "a0")
        .sends_in_the_background("Second", "a2");
    let kept = Subagents::new()
        .keeps("a0", &started_by(0), &first)
        .keeps(
            "a2",
            &started_by(2),
            &Transcript::beginning_at(4).says("Second is done."),
        )
        .keeps(
            "a9",
            &nested,
            &Transcript::beginning_at(6).says("Inner is done."),
        );
    let lines = the_subagents(&kept.recap(&session));
    let begins: Vec<&str> = lines[1..]
        .iter()
        .map(|line| line.split_once(':').unwrap().0)
        .collect();
    assert_eq!(begins, ["- 1. First", "  - 3. Inner", "- 2. Second"]);
}

#[test]
fn what_a_fork_copied_of_its_starter_is_not_its_own() {
    let before = Transcript::new().edits("before.rs").sends("Fork");
    let fork = Transcript {
        folder: before.folder.clone(),
        lines: before.lines.clone(),
    }
    .answered("Fork started — that fork is you.", false, json!({}))
    .edits("its.rs")
    .says("Forked and done.");
    let session = before.answered("Fork started — processing in background", false, json!({}));
    let kept = Subagents::new().keeps("a0", &started_by(2), &fork);
    assert_eq!(
        the_subagents(&kept.recap(&session)),
        [
            "Subagents (1), a report in quotes being an agent's words that nothing checked",
            "- 1. Fork: finished after 4s, changed its.rs, reported in its words: \"Forked and done.\"",
        ]
    );
}

#[test]
fn twenty_subagents_give_twenty_lines_in_a_recap_within_its_limit() {
    let mut session = Transcript::new();
    let mut kept = Subagents::new();
    for n in 0..20 {
        session = session
            .typed(&format!("message {n}"))
            .edits(&format!("file-{n}.rs"))
            .shell(&format!("cargo test -p part-{n}"), n % 2)
            .left_in_the_background("./serve", &format!("b{n}"));
        let call = session.lines.len();
        session = session.sends_in_the_background(&"Look ".repeat(100), &format!("a{call}"));
        let its_own = Transcript::beginning_at(call + 2).says(&"word ".repeat(1000));
        kept = kept.keeps(&format!("a{call}"), &started_by(call), &its_own);
    }
    let recap = kept.recap(&session.asks());
    let shown = recap.to_string();
    assert!(shown.lines().count() <= MOST_LINES, "{shown}");
    let lines = the_subagents(&recap);
    assert_eq!(lines.len(), 21, "{shown}");
    assert!(
        lines.iter().all(|line| line.chars().count() < 300),
        "{shown}"
    );
    for line in ["Asked (20)", "Changed files (20)", "Checks (20)"] {
        has(&shown, line);
    }
}

#[test]
fn a_subagent_whose_file_is_gone_keeps_its_line() {
    let session = Transcript::new().sends("Look").answered(
        "All is well.\nagentId: a0 (use SendMessage)",
        false,
        json!({}),
    );
    assert_eq!(
        the_subagents(&Subagents::new().recap(&session))[1],
        "- 1. Look: finished after 1s, changed files not known, its report is no longer kept"
    );
    let sent_on = Transcript::new()
        .sends_in_the_background("Look", "a0")
        .told_of_agent(0, "completed", "finished")
        .sent_on_and_told("a0", "completed", "finished");
    assert_eq!(
        the_subagents(&Subagents::new().recap(&sent_on))[1],
        "- 1. Look: finished after 20s, changed files not known, its report is no longer kept"
    );
    let never_ran = Transcript::new().sends("Look").answered(
        "The user doesn't want to proceed with this tool use. Rejected.",
        true,
        json!("Error"),
    );
    assert!(the_subagents(&Subagents::new().recap(&never_ran)).is_empty());
}
