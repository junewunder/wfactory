#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use facts::NamedChecks;
use jiff::SignedDuration;
use lane::{JobNow, JobStop};
use recaps::{
    Asked, Evidence, MOST_LINES, Made, Question, Recap, Reply, Unanswered, Verdict, WithThePerson,
    recap_of,
};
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

    fn puts(self, questions: &Value) -> Transcript {
        self.calls("AskUserQuestion", json!({"questions": questions}))
    }

    fn given(self, answers: Value) -> Transcript {
        let mut about = json!({"questions": [], "answers": {}});
        for (name, value) in answers.as_object().unwrap() {
            about[name] = value.clone();
        }
        self.answered("Your questions have been answered.", false, about)
    }

    fn refused(self, said: &str) -> Transcript {
        self.answered(said, true, json!("Error"))
    }

    fn by_subagents(mut self) -> Transcript {
        for line in &mut self.lines {
            let mut of_a_subagent: Value = serde_json::from_str(line).unwrap();
            of_a_subagent["isSidechain"] = json!(true);
            of_a_subagent["agentId"] = json!("a1b2");
            of_a_subagent["toolUseResult"] = Value::Null;
            *line = of_a_subagent.to_string().replace("call-", "its-call-");
        }
        self
    }

    fn recap(&self, made: Made, note: Option<&Note>) -> Recap {
        self.recap_with(made, note, None)
    }

    fn recap_with(&self, made: Made, note: Option<&Note>, of: Option<&Transcript>) -> Recap {
        let mut evidence = self.evidence();
        if let Some(subagent) = of {
            let text = subagent.lines.join("\n");
            let read = evidence
                .exchanges
                .read_subagent("Explore (a1b2)", text.as_bytes());
            read.unwrap();
        }
        self.recap_from(&evidence, made, note)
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
                first_at: None,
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
fn a_job_answer_ends_the_check_that_started_it_just_once() {
    for (how, verdict) in [
        ("succeeded (exit 0)", Verdict::Passed),
        ("failed (exit 1)", Verdict::Failed),
        ("was stopped: by the session", Verdict::NotKnown),
    ] {
        let said = format!("the job gate (job 7) {how}, after 10s. Its whole output is in /out.");
        let ended = asks_in(Transcript::new(), SECOND, "gate", &gate_runs(7, 0))
            .until(20)
            .wf("job", json!({"id": 7}), &said);
        let evidence = ended.evidence();
        assert!(
            evidence.left_running.is_empty(),
            "{how}: {:?}",
            evidence.left_running
        );
        assert_eq!(evidence.checks.len(), 1, "{how}: {:?}", evidence.checks);
        let check = &evidence.checks[0];
        assert_eq!(check.name, "gate");
        assert_eq!(check.verdict, verdict);
        assert_eq!(check.ended.unwrap().earliest.to_string(), at(10));
        let again = ended.wf("job", json!({"id": 7}), &said).evidence();
        assert_eq!(again.checks, evidence.checks);
    }
}

const GATE_SUCCEEDED: &str =
    "the job gate (job 7) succeeded (exit 0), after 10s. Its whole output is in /out.";
const GATE_PASSED: &str = "the check gate passed. It ran 10s. Full output for job 7 is in /out.";
const NEXT_GATE_PASSED: &str =
    "the check gate passed. It ran 10s. Full output for job 8 is in /out.";

fn two_trees_following_one_job() -> Transcript {
    let running = gate_runs(7, 0);
    let first = asks_in(Transcript::new(), FIRST, "gate", &running);
    asks_in(first, SECOND, "gate", &running).until(20)
}

fn passed_in_both_trees(session: &Transcript) {
    let evidence = session.evidence();
    assert!(
        evidence.left_running.is_empty(),
        "{:?}",
        evidence.left_running
    );
    assert_eq!(evidence.checks.len(), 2);
    let recap = session
        .recap_from(&evidence, Made::FromItsTranscript, None)
        .to_string();
    has(&recap, "- gate: passed, and no change was seen since");
    has(
        &recap,
        "- gate (in /second): passed, and no change was seen since",
    );
}

#[test]
fn each_tree_hears_its_own_check_pass_on_the_same_job() {
    let first = asks_in(two_trees_following_one_job(), FIRST, "gate", GATE_PASSED);
    passed_in_both_trees(&asks_in(first, SECOND, "gate", GATE_PASSED));
}

#[test]
fn a_job_answer_ends_the_check_in_every_tree_following_it() {
    let ended = two_trees_following_one_job().wf("job", json!({"id": 7}), GATE_SUCCEEDED);
    passed_in_both_trees(&ended);
    let first = asks_in(ended, FIRST, "gate", GATE_PASSED);
    passed_in_both_trees(&asks_in(first, SECOND, "gate", GATE_PASSED));
}

#[test]
fn hearing_the_same_job_again_settles_an_unanswered_call_but_keeps_another_job() {
    let running = asks_in(Transcript::new(), FIRST, "gate", &gate_runs(7, 0));
    let ended = running
        .wf("run_check", json!({"check": "gate"}), "Connection closed")
        .until(20)
        .wf("job", json!({"id": 7}), GATE_SUCCEEDED);
    let told = asks_in(ended, FIRST, "gate", GATE_PASSED);
    let evidence = told.evidence();
    assert!(
        evidence.left_running.is_empty(),
        "{:?}",
        evidence.left_running
    );
    assert_eq!(evidence.checks.len(), 1);
    assert_eq!(evidence.checks[0].verdict, Verdict::Passed);
    assert_eq!(evidence.checks[0].asked.to_string(), at(0));

    let next = asks_in(told, FIRST, "gate", &gate_runs(8, 24));
    let again = asks_in(next, FIRST, "gate", GATE_PASSED);
    let evidence = again.evidence();
    assert_eq!(evidence.left_running.len(), 1);
    assert_eq!(evidence.checks.len(), 2);
    assert_eq!(evidence.checks[1].verdict, Verdict::EndNotSeen);
}

#[test]
fn a_checks_verdict_after_its_job_ended_keeps_the_first_times() {
    let edited = || {
        asks_in(Transcript::new(), FIRST, "gate", &gate_runs(7, 0))
            .until(20)
            .wf("job", json!({"id": 7}), GATE_SUCCEEDED)
            .edits("a.rs")
    };
    let mut first = edited().evidence().checks;
    let told = asks_in(edited(), FIRST, "gate", GATE_PASSED);
    assert_eq!(told.evidence().checks, first);
    has(&told.later(), "- gate: passed, then 1 file changed");

    let next = asks_in(told, FIRST, "gate", NEXT_GATE_PASSED);
    has(
        &next.later(),
        "- gate: passed, and no change was seen since (the last of 2 runs)",
    );

    let no_tests = format!(
        "the check gate gave no verdict: {}. It ran 10s. Full output for job 7 is in /out.",
        lane::NO_TEST_RAN
    );
    let judged = asks_in(edited(), FIRST, "gate", &no_tests);
    first[0].verdict = Verdict::NotKnown;
    assert_eq!(judged.evidence().checks, first);
}

#[test]
fn a_stopped_job_leaves_the_unanswered_call_for_a_new_run_open() {
    let edited = asks_in(Transcript::new(), FIRST, "gate", &gate_runs(7, 0)).edits("a.rs");
    let stopped = asks_in(edited, FIRST, "gate", "Connection closed").wf(
        "job",
        json!({"id": 7}),
        "the job gate (job 7) was stopped: the files changed. Its output is in /out.",
    );
    let evidence = stopped.evidence();
    assert_eq!(evidence.left_running.len(), 1);
    assert_eq!(evidence.left_running[0].what, "check gate");
    assert_eq!(evidence.checks.len(), 2);
    assert_eq!(evidence.checks[0].verdict, Verdict::NotKnown);
    assert_eq!(evidence.checks[1].verdict, Verdict::EndNotSeen);
    assert_eq!(evidence.checks[1].asked.to_string(), at(4));

    let ended = asks_in(
        stopped.edits("b.rs").until(20),
        FIRST,
        "gate",
        NEXT_GATE_PASSED,
    );
    assert!(ended.evidence().left_running.is_empty());
    has(
        &ended.later(),
        "- gate: passed, and whether files changed since is not known (the last of 2 runs)",
    );
}

#[test]
fn a_job_seen_before_the_check_named_it_is_counted_only_as_the_check() {
    let running = || {
        Transcript::new()
            .wf("run_check", json!({"check": "gate"}), "Connection closed")
            .wf(
                "job",
                json!({}),
                "Jobs of this session:\n- job 7, gate (a check): running for 3s",
            )
            .wf(
                "job",
                json!({"id": 7}),
                &format!(
                    "the job gate (job 7) is still running: it started at {}, 5s ago.",
                    at(0)
                ),
            )
    };
    let named = asks_in(running(), FIRST, "gate", &gate_runs(7, 0));
    assert_eq!(named.evidence().left_running.len(), 1);
    for ended in [
        named.until(20).wf("job", json!({"id": 7}), GATE_SUCCEEDED),
        asks_in(running().until(20), FIRST, "gate", GATE_PASSED),
        asks_in(
            running()
                .until(20)
                .wf("job", json!({"id": 7}), GATE_SUCCEEDED)
                .edits("a.rs"),
            FIRST,
            "gate",
            GATE_PASSED,
        ),
    ] {
        let evidence = ended.evidence();
        assert!(
            evidence.left_running.is_empty(),
            "{:?}",
            evidence.left_running
        );
        assert_eq!(evidence.checks.len(), 1);
        assert_eq!(evidence.checks[0].name, "gate");
        assert_eq!(evidence.checks[0].verdict, Verdict::Passed);
        assert_eq!(evidence.checks[0].asked.to_string(), at(0));
        assert_eq!(
            evidence.checks[0].ended.unwrap().earliest.to_string(),
            at(10)
        );
    }
}

#[test]
fn asking_to_stop_a_check_leaves_only_that_check_running_until_it_ends() {
    let asked = asks_in(Transcript::new(), SECOND, "gate", &gate_runs(7, 0)).wf(
        "job",
        json!({"id": 7, "stop": true}),
        "the job gate (job 7) was told to stop and has not ended yet.",
    );
    let recap = asked.recap(Made::FromItsTranscript, None);
    assert_eq!(recap.open.end_not_seen.shown, ["check gate (in /second)"]);
    let ended = asked.wf(
        "job",
        json!({"id": 7}),
        "the job gate (job 7) was stopped: by the session. Its output is in /out.",
    );
    let evidence = ended.evidence();
    assert!(evidence.left_running.is_empty());
    assert_eq!(
        evidence.checks[0].ended.unwrap().earliest.to_string(),
        at(3)
    );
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

    let second_ended = both().until(20).wf(
        "job",
        json!({"id": 2}),
        "the job gate (job 2) succeeded (exit 0), after 10s. Its whole output is in /out.",
    );
    let recap = second_ended.recap(Made::FromItsTranscript, None);
    has(
        &recap.to_string(),
        "- gate (in /second): passed, and no change was seen since",
    );
    assert_eq!(recap.open.end_not_seen.shown, ["check gate"]);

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
fn a_question_is_open_until_a_person_answers_it() {
    let open = Transcript::new().typed("go").asks();
    has(
        &open.later(),
        "- a question put at 2026-01-01 00:00 UTC has no answer",
    );
    has(&open.later(), "    - unanswered");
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
    let mut recap = session.asks().recap(Made::AtAStop, None);
    assert_eq!(with_the_person(&recap).questions.len(), 1);
    recap.exchanges = Some(WithThePerson::default());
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
    let mut recap = kept.recap(&session.asks());
    assert_eq!(with_the_person(&recap).questions.len(), 1);
    recap.exchanges = Some(WithThePerson::default());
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

const REFUSED: &str = "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file).";

fn colour_and_name() -> Value {
    json!([
        {"question": "Which colour?", "header": "Colour", "multiSelect": false, "options": [
            {"label": "Blue", "description": "as the sky"},
            {"label": "Green", "description": "as the grass"},
        ]},
        {"question": "Which name?", "header": "Name", "multiSelect": false, "options": [
            {"label": "Ada", "description": ""},
            {"label": "Bo", "description": ""},
        ]},
    ])
}

fn with_the_person(recap: &Recap) -> &WithThePerson {
    recap.exchanges.as_ref().unwrap()
}

fn replies(question: &Question) -> Vec<Reply> {
    question
        .parts
        .iter()
        .map(|part| part.reply.clone())
        .collect()
}

fn block(recap: &Recap, heading: &str) -> Vec<String> {
    let lines = recap.lines();
    let at = lines.iter().position(|line| line.starts_with(heading));
    let rest = &lines[at.unwrap_or_else(|| panic!("no {heading} in:\n{recap}"))..];
    let end = rest[1..]
        .iter()
        .position(|line| !line.starts_with([' ', '-']));
    rest[..=end.unwrap_or(rest.len() - 1)].to_vec()
}

#[test]
fn a_question_with_two_parts_keeps_a_choice_and_free_words_unshortened() {
    let words = "Neither: name it after the river, \"Ouse\",\nand ".to_owned()
        + &"keep it short ".repeat(100)
        + "at the end";
    let recap = Transcript::new()
        .puts(&colour_and_name())
        .given(json!({
            "answers": {"Which colour?": "Green", "Which name?": words},
            "annotations": {"Which colour?": {"notes": "a dark one"}},
        }))
        .recap(Made::FromItsTranscript, None);
    let [question] = with_the_person(&recap).questions.as_slice() else {
        panic!("{recap}");
    };
    assert_eq!(
        replies(question),
        [
            Reply::Chose(vec![String::from("Green")]),
            Reply::Typed(words.clone())
        ]
    );
    let on_one_line = words.replace('\n', " ");
    assert_eq!(
        block(&recap, "Questions"),
        [
            "Questions put to a person (1)",
            "- 2026-01-01 00:00 UTC, replied to 2026-01-01 00:00 UTC (call call-0)",
            "  - Which colour?",
            "    - offered: Blue (as the sky)",
            "    - offered: Green (as the grass)",
            "    - chose: Green",
            "    - noted: a dark one",
            "  - Which name?",
            "    - offered: Ada",
            "    - offered: Bo",
            &format!("    - typed: {on_one_line}"),
        ]
    );
}

#[test]
fn several_choices_are_told_apart_from_what_was_typed_beside_them() {
    let put = json!([{"question": "Which?", "multiSelect": true, "options": [
        {"label": "Red, dark"}, {"label": "Red"}, {"label": "Blue"},
    ]}]);
    let words = |all: &[&str]| all.iter().map(|&one| one.to_owned()).collect();
    for (answer, reply) in [
        (
            "Red, dark, Blue",
            Reply::Chose(words(&["Red, dark", "Blue"])),
        ),
        ("Red, Blue", Reply::Chose(words(&["Red", "Blue"]))),
        (
            "Blue, or a grey",
            Reply::ChoseAndTyped(String::from("Blue, or a grey")),
        ),
        ("a grey", Reply::Typed(String::from("a grey"))),
    ] {
        let recap = Transcript::new()
            .puts(&put)
            .given(json!({"answers": {"Which?": answer}}))
            .recap(Made::AtAStop, None);
        assert_eq!(
            replies(&with_the_person(&recap).questions[0]),
            [reply],
            "{answer}"
        );
    }
}

#[test]
fn a_question_nobody_answered_is_unanswered_whatever_the_tool_returned() {
    let put = || Transcript::new().puts(&colour_and_name());
    let stop = format!("{REFUSED} STOP what you are doing and wait");
    let half = json!({"Which colour?": "Green"});
    let placeholder = json!({"Which colour?": "[No preference]", "Which name?": "The user skipped this question"});
    let left = json!({"Which colour?": "[User dismissed the question]", "Which name?": "[User did not answer this question]"});
    let another_round = "The user asked for more questions before answering; this is a request for another round, not an answer.";
    let asked_for_more = json!({"Which colour?": another_round, "Which name?": "The user did not answer this question."});
    let by_the_app = "[From the app, not the user: a chat message closed these questions before their answers were submitted, nothing was refused. Chosen on the card so far: Green]";
    let by_the_app_in_each = json!({"Which colour?": by_the_app, "Which name?": by_the_app});
    let app_refuses = format!("{REFUSED} To tell you how to proceed, the user said:\n{by_the_app}");
    let stopped = format!(
        "{stop}. Correction to the text above: this call was stopped while running, not refused before it ran."
    );
    let closed = json!({"Which colour?": {"unanswered": "dismissed"}, "Which name?": {"unanswered": "replied_in_chat"}});
    for (session, first, second) in [
        (put(), Unanswered::NoAnswerSeen, Unanswered::NoAnswerSeen),
        (
            put().refused(&stop),
            Unanswered::Dismissed,
            Unanswered::Dismissed,
        ),
        (
            put().given(json!({"answers": half, "afkTimeoutMs": 60000})),
            Unanswered::RanOutOfTime,
            Unanswered::RanOutOfTime,
        ),
        (
            put().answered(
                "No response after 60s — the user may be away from keyboard.",
                false,
                Value::Null,
            ),
            Unanswered::RanOutOfTime,
            Unanswered::RanOutOfTime,
        ),
        (
            put().given(json!({"answers": placeholder})),
            Unanswered::Skipped,
            Unanswered::Skipped,
        ),
        (
            put().given(json!({
                "answers": {"Which colour?": "closed", "Which name?": "see the chat"},
                "annotations": closed,
            })),
            Unanswered::Dismissed,
            Unanswered::WroteAMessageInstead,
        ),
        (
            put().given(json!({})),
            Unanswered::NoAnswerSeen,
            Unanswered::NoAnswerSeen,
        ),
        (
            put().given(json!({"answers": left})),
            Unanswered::Dismissed,
            Unanswered::NoAnswerSeen,
        ),
        (
            put().given(json!({"answers": asked_for_more})),
            Unanswered::NoAnswerSeen,
            Unanswered::NoAnswerSeen,
        ),
        (
            put().given(json!({"response": another_round})),
            Unanswered::NoAnswerSeen,
            Unanswered::NoAnswerSeen,
        ),
        (
            put().refused(&app_refuses),
            Unanswered::WroteAMessageInstead,
            Unanswered::WroteAMessageInstead,
        ),
        (
            put().given(json!({"answers": half, "response": by_the_app})),
            Unanswered::WroteAMessageInstead,
            Unanswered::WroteAMessageInstead,
        ),
        (
            put().given(json!({"answers": by_the_app_in_each})),
            Unanswered::WroteAMessageInstead,
            Unanswered::WroteAMessageInstead,
        ),
        (
            put().answered(by_the_app, false, Value::Null),
            Unanswered::WroteAMessageInstead,
            Unanswered::WroteAMessageInstead,
        ),
        (
            put().refused(by_the_app),
            Unanswered::WroteAMessageInstead,
            Unanswered::WroteAMessageInstead,
        ),
        (
            put().refused(&stopped),
            Unanswered::NoAnswerSeen,
            Unanswered::NoAnswerSeen,
        ),
    ] {
        let recap = session.recap(Made::AtAStop, None);
        let expected = [first, second].map(Reply::Unanswered);
        assert_eq!(
            replies(&with_the_person(&recap).questions[0]),
            expected,
            "{recap}"
        );
        for never in [
            "replied to",
            "typed:",
            "typed instead",
            "From the app",
            "another round",
        ] {
            assert!(!recap.to_string().contains(never), "{recap}");
        }
        assert!(with_the_person(&recap).refused.is_empty(), "{recap}");
    }
    let of_an_unknown_kind = put()
        .given(json!({"answers": half, "annotations": {"Which colour?": {"unanswered": "new"}}}))
        .recap(Made::AtAStop, None);
    assert_eq!(
        replies(&with_the_person(&of_an_unknown_kind).questions[0])[0],
        Reply::Chose(vec![String::from("Green")])
    );
    let half_answered = put()
        .given(json!({"answers": half}))
        .recap(Made::AtAStop, None);
    assert_eq!(
        replies(&with_the_person(&half_answered).questions[0]),
        [
            Reply::Chose(vec![String::from("Green")]),
            Reply::Unanswered(Unanswered::NoAnswerSeen)
        ]
    );
}

#[test]
fn what_was_typed_in_place_of_every_answer_is_kept() {
    let put = || Transcript::new().puts(&colour_and_name());
    for session in [
        put().given(json!({"response": "Ask me tomorrow"})),
        put().refused(&format!(
            "{REFUSED} To tell you how to proceed, the user said:\nAsk me tomorrow"
        )),
    ] {
        let recap = session.recap(Made::AtAStop, None);
        has(&recap.to_string(), "  - typed instead: Ask me tomorrow");
        assert!(
            replies(&with_the_person(&recap).questions[0])
                .iter()
                .all(|reply| matches!(reply, Reply::Unanswered(_))),
            "{recap}"
        );
    }
}

#[test]
fn a_question_that_was_never_put_is_not_told() {
    let recap = Transcript::new()
        .puts(&json!([]))
        .refused("<tool_use_error>InputValidationError: questions is empty</tool_use_error>")
        .puts(&colour_and_name())
        .refused("PreToolUse:AskUserQuestion hook error: decide it yourself")
        .puts(&colour_and_name())
        .refused("Permission to use AskUserQuestion has been denied.")
        .recap(Made::AtAStop, None);
    assert!(with_the_person(&recap).questions.is_empty(), "{recap}");
}

#[test]
fn a_question_in_plain_text_is_not_one_and_the_next_message_stays_a_message() {
    let recap = Transcript::new()
        .typed("paint it")
        .says("Which colour? Blue or green?")
        .typed("green")
        .recap(Made::AtAStop, None);
    assert!(with_the_person(&recap).questions.is_empty());
    let told = recap.to_string();
    has(&told, "Asked (2)");
    has(&told, "- green");
    assert!(!told.contains("Questions put"), "{told}");
    assert!(!told.contains("Which colour?"), "{told}");
}

#[test]
fn calls_a_person_refused_are_told_with_the_reason_they_gave_or_without_one() {
    let push = json!({"command": "git push --force"});
    let recap = Transcript::new()
        .calls("Bash", push.clone())
        .refused(&format!(
            "{REFUSED} To tell you how to proceed, the user said:\nNever force it.\nUse a branch.\n\nNote: The user's next message may contain a correction or preference. Pay close attention"
        ))
        .calls("Write", json!({"file_path": "/w/a.rs", "content": "x"}))
        .refused(&format!("{REFUSED} STOP what you are doing"))
        .calls("Bash", push.clone())
        .refused(&format!("{REFUSED} STOP what you are doing and wait. Correction to the text above: this call was stopped while running, not refused before it ran."))
        .calls("Bash", push.clone())
        .refused("PreToolUse:Bash hook error: use a branch")
        .calls("Bash", push)
        .refused("This command requires approval")
        .recap(Made::AtAStop, None);
    assert_eq!(
        with_the_person(&recap).refused[0].reason.as_deref(),
        Some("Never force it.\nUse a branch.")
    );
    assert_eq!(
        block(&recap, "Calls a person refused"),
        [
            "Calls a person refused (2)",
            "- 2026-01-01 00:00 UTC Bash: git push --force (call call-0)",
            "  - saying: Never force it. Use a branch.",
            "- 2026-01-01 00:00 UTC Write: /w/a.rs (call call-2)",
        ]
    );
}

#[test]
fn one_question_asked_twice_keeps_both_answers_in_order() {
    let put = json!([{"question": "Which?", "options": [{"label": "Blue"}, {"label": "Green"}]}]);
    let recap = Transcript::new()
        .puts(&put)
        .given(json!({"answers": {"Which?": "Green"}}))
        .puts(&put)
        .given(json!({"answers": {"Which?": "Blue"}}))
        .recap(Made::AtAStop, None);
    let chosen: Vec<Reply> = with_the_person(&recap)
        .questions
        .iter()
        .flat_map(replies)
        .collect();
    assert_eq!(
        chosen,
        ["Green", "Blue"].map(|one| Reply::Chose(vec![one.to_owned()]))
    );
}

#[test]
fn a_question_and_a_refusal_of_a_subagent_name_it() {
    let its_own = Transcript::new()
        .puts(&colour_and_name())
        .answered(
            "Your questions have been answered: \"Which colour?\"=\"Green\", \"Which name?\"=\"Cy, of course\". You can now continue with these answers in mind.",
            false,
            Value::Null,
        )
        .calls("Bash", json!({"command": "rm a"}))
        .refused("Permission for this tool use was denied. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). The user said:\nLeave it")
        .by_subagents();
    let session = Transcript::new().typed("go");
    let recap = session.recap_with(Made::AtAStop, None, Some(&its_own));
    let told = recap.to_string();
    assert_eq!(
        replies(&with_the_person(&recap).questions[0]),
        [
            Reply::Chose(vec![String::from("Green")]),
            Reply::Typed(String::from("Cy, of course"))
        ],
        "{told}"
    );
    has(
        &told,
        "- 2026-01-01 00:00 UTC, replied to 2026-01-01 00:00 UTC (call its-call-0, by the subagent Explore (a1b2))",
    );
    has(
        &told,
        "- 2026-01-01 00:00 UTC Bash: rm a (call its-call-2, by the subagent Explore (a1b2))",
    );
    has(&told, "  - saying: Leave it");

    let in_the_sessions_own = its_own.recap(Made::AtAStop, None);
    assert_eq!(
        with_the_person(&in_the_sessions_own).questions[0]
            .subagent
            .as_deref(),
        Some("a1b2")
    );
    let copied = its_own.recap_with(Made::AtAStop, None, Some(&its_own));
    assert_eq!(
        (
            with_the_person(&copied).questions.len(),
            with_the_person(&copied).refused.len()
        ),
        (1, 1)
    );
}

#[test]
fn an_answer_that_cannot_be_told_apart_from_the_tools_words_is_not_known() {
    for said in [
        "Something else came back: Green",
        "The user answered: \"Which colour?\"=\"Green\". The user skipped \"Which name?\". Read the answers carefully",
    ] {
        let recap = Transcript::new()
            .puts(&colour_and_name())
            .answered(said, false, Value::Null)
            .recap(Made::AtAStop, None);
        assert_eq!(
            replies(&with_the_person(&recap).questions[0]),
            [Reply::NotKnown, Reply::NotKnown],
            "{said}"
        );
    }
}

#[test]
fn secrets_are_left_out_of_questions_answers_and_refusals() {
    let repo = Repo::new();
    std::fs::write(repo.at().join(".env"), "API_KEY=quartz-verbena-81723\n").unwrap();
    let put = json!([
        {"question": "Is quartz-verbena-81723 right?", "options": [
            {"label": "quartz-verbena-81723", "description": "quartz-verbena-81723"},
        ]},
        {"question": "And?", "options": []},
    ]);
    let recap = Transcript::in_the(&repo.at())
        .puts(&put)
        .given(json!({
            "answers": {"Is quartz-verbena-81723 right?": "quartz-verbena-81723", "And?": "no quartz-verbena-81723"},
            "annotations": {"And?": {"notes": "quartz-verbena-81723"}},
            "response": "quartz-verbena-81723",
        }))
        .calls("Bash", json!({"command": "login quartz-verbena-81723"}))
        .refused(&format!("{REFUSED} To tell you how to proceed, the user said:\nnot quartz-verbena-81723"))
        .recap(Made::AtAStop, None);
    let kept = serde_json::to_string(&recap).unwrap();
    assert!(
        !kept.contains("quartz") && !recap.to_string().contains("quartz"),
        "{kept}"
    );
    has(&recap.to_string(), "    - typed: no (hidden)");
    has(&recap.to_string(), "  - saying: not (hidden)");
}

#[test]
fn a_recap_shortened_to_fit_leaves_whole_questions_out_and_cuts_none() {
    let put = json!([{"question": "Which?", "options": []}]);
    let mut session = Transcript::new().typed("go");
    for n in 0..20 {
        let answer = format!("answer {n} {}", "word ".repeat(30));
        session = session
            .puts(&put)
            .given(json!({"answers": {"Which?": answer.trim()}}))
            .edits(&format!("file-{n}.rs"));
    }
    let recap = session.recap(Made::AtAStop, None);
    let short = recap.within(1500);
    let letters: usize = short.iter().map(|line| line.chars().count() + 1).sum();
    assert!(letters <= 1500, "{letters}: {short:#?}");
    let typed: Vec<&String> = short
        .iter()
        .filter(|line| line.contains("typed:"))
        .collect();
    assert!(!typed.is_empty() && typed.len() < 20, "{short:#?}");
    assert!(
        typed.iter().all(|line| line.ends_with(" word")),
        "{short:#?}"
    );
    assert!(typed.last().unwrap().contains("answer 19 "), "{short:#?}");
    let left_out = format!("- {} not shown here", 20 - typed.len());
    assert!(short.contains(&left_out), "{short:#?}");
    assert!(
        short.iter().any(|line| line.starts_with("Changed files")),
        "{short:#?}"
    );
}

#[test]
fn a_recap_kept_before_questions_were_calls_them_not_known() {
    let recap = Transcript::new().typed("go").recap(Made::AtAStop, None);
    let not_known = "Questions put to a person and calls they refused: not known";
    assert!(!recap.to_string().contains(not_known), "{recap}");
    let mut kept = serde_json::to_value(&recap).unwrap();
    kept.as_object_mut().unwrap().remove("exchanges").unwrap();
    let old: Recap = serde_json::from_value(kept).unwrap();
    assert_eq!(old.exchanges, None);
    assert!(old.to_string().contains(not_known), "{old}");
    let shortened = old.within(old.to_string().len() - 1).join("\n");
    assert!(
        !shortened.contains("Questions put to a person ("),
        "{shortened}"
    );
}
