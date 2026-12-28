#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod approaches;
mod arms;
mod corrections;
mod earlier_findings;
mod effort;
mod gate_shown;
mod guides;
mod review_guides;
mod second_arm;
#[path = "../../../lane/tests/support/mod.rs"]
pub(crate) mod support;
mod taken;
mod told;
mod usage;
mod words;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Mode, Plan, Programs, RateLimits, Settled, Submitted, Window};
use tracker::{NewUnit, Tracker, Unit};
use wf::{Cx, Gh, IssueRef, Outcome, Stop, json};

use super::{CodexShare, DEFAULT_SHARE, MODEL, Pick, Provider, SHARE};
use crate::arm::Arm;
use crate::chosen_tests::{CheckedBy, ChosenTests};
use crate::intake::tests::{parent_answer, raw_answer};
use crate::red_base::RedBase;
use crate::second_arm::SecondArm;
use crate::worker;
use support::{Harness, Reading, Readings, SessionPlan, exited};

const EVERY: SignedDuration = SignedDuration::from_mins(2);
const MOST_POLLS: u32 = 100;
const ASKED_WHAT_ELSE: usize = 1;
const HELD_FOR: SignedDuration = SignedDuration::from_mins(20);
const GATE: &str = "cargo xtask check";
const FAILED: &str = r#"[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.test/o/r/actions/runs/7/job/99"}]"#;
const PASSED: &str =
    r#"[{"__typename":"StatusContext","context":"wfactory/xtask","state":"SUCCESS"}]"#;

thread_local! {
    static GIVEN: RefCell<Option<(Gh, Option<CodexShare>)>> = const { RefCell::new(None) };
    static RED_BASE: RefCell<RedBase> = const { RefCell::new(RedBase::Strict) };
    static CHECKED_BY: Cell<CheckedBy> = const { Cell::new(CheckedBy::WholeCheck) };
    static ARM: RefCell<Option<Arm>> = const { RefCell::new(None) };
    static SECOND_ARM: RefCell<Option<SecondArm>> = const { RefCell::new(None) };
    static CHOSEN_TESTS: Cell<ChosenTests> = const { Cell::new(ChosenTests::Off) };
}

fn maintain(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let (gh, share) = GIVEN.with_borrow(|given| given.clone().unwrap());
    let with = crate::WorkedWith {
        gh,
        share,
        red_base: RED_BASE.with_borrow(RedBase::clone),
        by: CHECKED_BY.get(),
        compared: SECOND_ARM
            .with_borrow(Clone::clone)
            .and_then(|second| second.beside(CHOSEN_TESTS.get(), unit.id)),
    };
    match ARM.with_borrow(Clone::clone) {
        Some(arm) => {
            let workspace = cx.workspace()?;
            crate::maintain_under(cx, unit, &workspace, &arm, &with)
        }
        None => crate::maintain_with(cx, unit, &with),
    }
}

const STATUSES: [&str; 2] = [crate::GATE_PASSED, crate::NO_NEW_FAILURES];

fn posts(description: &str) -> String {
    crate::post_status("o/r", description).command.join(" ")
}

fn codex_writes(percent: u8) -> Option<CodexShare> {
    Some(CodexShare {
        model: String::from("test-model"),
        percent,
        reviews: true,
        hooks: false,
    })
}

fn codex_never_reviews(percent: u8) -> Option<CodexShare> {
    codex_writes(percent).map(|share| CodexShare {
        reviews: false,
        ..share
    })
}

struct Factory {
    harness: Harness,
    gh_state: PathBuf,
    gh: Gh,
    usage: PathBuf,
}

impl Factory {
    fn new(labels: &[&str], share: Option<CodexShare>) -> Factory {
        let at = IssueRef {
            repo: String::from("o/r"),
            number: 42,
        };
        Factory::with_payload(labels, share, &serde_json::to_value(&at).unwrap())
    }

    fn with_payload(
        labels: &[&str],
        share: Option<CodexShare>,
        payload: &serde_json::Value,
    ) -> Factory {
        let factory = Factory::empty(labels, share);
        queue(&factory.harness, "issue-42", payload);
        factory
    }

    fn empty(labels: &[&str], share: Option<CodexShare>) -> Factory {
        let harness = Harness::new();
        let root = harness.dir.path();
        let gh_state = root.join("gh");
        std::fs::create_dir_all(gh_state.join("pr")).unwrap();
        std::fs::write(gh_state.join("checks"), PASSED).unwrap();
        std::fs::write(gh_state.join("notices-pushed-merges"), "").unwrap();
        let program = root.join("fake-gh");
        test_github::install(&program, &gh_state, &harness.origin).unwrap();
        let gh = Gh {
            program,
            backoff: lane::Backoff {
                file: Some(gh_state.join("github.json")),
                first_wait: Duration::from_millis(20),
                longest_wait: Duration::from_millis(40),
                patience: Duration::from_secs(5),
                spread: Duration::ZERO,
            },
            ..Gh::on(harness.clock.clone())
        };
        let issue = root.join("issue.json");
        std::fs::write(&issue, raw_answer(labels).to_string()).unwrap();
        let parent = root.join("parent.json");
        std::fs::write(&parent, parent_answer().to_string()).unwrap();
        let issue_gh = root.join("issue-gh");
        os::write_program(
            &issue_gh,
            format!(
                "#!/bin/sh\ncase \"$1\" in api) exec '{}' \"$@\" ;; esac\ncase \"$3\" in */issues/40) cat '{}' ;; *) sed \"s/42/${{3##*/}}/g\" '{}' ;; esac\n",
                gh.program.display(),
                parent.display(),
                issue.display()
            ),
        )
        .unwrap();
        let issue_gh = Gh {
            program: issue_gh,
            ..gh.clone()
        };
        GIVEN.set(Some((issue_gh, share)));
        harness.check_ends(GATE, vec![exited(0)]);
        for description in STATUSES {
            harness.check_ends(&posts(description), vec![exited(0)]);
        }
        let usage = root.join("usage.json");
        Factory {
            gh_state,
            gh,
            usage,
            harness,
        }
    }

    fn hold(&self, plan: Plan) -> Timestamp {
        hold(&self.usage, plan, self.harness.clock.now())
    }

    fn session(&self, plan: SessionPlan) -> &Factory {
        self.harness.plan(plan);
        self
    }

    fn work(&self) -> Vec<Settled> {
        self.work_in(Mode::UntilEmpty)
    }

    fn work_in(&self, mode: Mode) -> Vec<Settled> {
        self.with_setup(|setup| {
            lane::work(setup, &Programs::new().with(crate::KIND, maintain), mode).unwrap()
        })
    }

    fn with_setup<T>(&self, run: impl FnOnce(&mut lane::Setup<'_>) -> T) -> T {
        let harness = &self.harness;
        let probes = lane::pull_request_probes(&self.gh, &lane::Repo::new(&harness.root), EVERY);
        let clock = harness.clock.clone();
        let polls = Cell::new(0);
        let run_probes = |store: &mut store::Store| {
            polls.set(polls.get() + 1);
            assert!(polls.get() < MOST_POLLS, "the unit never settles");
            self.stack_lander_round();
            support::ask_probes(store, &probes, &|| clock.now())
        };
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let usage = crate::unit_usage::SHOW_PR_USAGE;
        setup
            .passed_env
            .insert(usage.variable(), usage.default.to_string());
        setup.between_polls = Some(&run_probes);
        setup.settings.gh = self.gh.clone();
        setup.settings.probes = probes.iter().map(|probe| probe.name.clone()).collect();
        setup.settings.poll = EVERY;
        setup.settings.usage_file = Some(self.usage.clone());
        setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
        setup.named_workers.insert(
            String::from("codex"),
            Arc::new(lane::Codex::new("test-model")),
        );
        for tool in worker::hideable_tools() {
            setup.named_workers.insert(
                worker::name_without(tool),
                Arc::new(worker::without(tool, harness.worker.clone())),
            );
        }
        run(&mut setup)
    }

    fn work_until_it_opens(&self) -> Vec<Settled> {
        let settled = self.work_in(Mode::Once);
        assert!(
            self.gh_state.join("pr/1/body").exists(),
            "the pull request never opened: {settled:?}"
        );
        settled
    }

    fn stack_lander_round(&self) {
        lane::StackLander::new(
            self.gh.clone(),
            lane::Repo::new(&self.harness.root),
            &self.harness.state_dir,
            crate::GATE_STATUS,
        )
        .round(&mut |_: &lane::ToGate<'_>| {
            Ok::<_, lane::Error>(lane::Gated::Passed {
                job: jobs::JobId(1),
            })
        })
        .unwrap();
    }

    fn asked(&self) -> Vec<String> {
        self.harness
            .os
            .starts()
            .iter()
            .map(|spec| spec.command[0].clone())
            .filter(|program| ["claude", "codex"].contains(&program.as_str()))
            .collect()
    }

    fn body(&self) -> String {
        std::fs::read_to_string(self.gh_state.join("pr/1/body")).unwrap()
    }
}

fn queue(harness: &Harness, key: &str, payload: &serde_json::Value) {
    let new = NewUnit {
        title: "Say hello",
        body: "",
        kind: crate::KIND,
        needs: &[],
        starts_from: None,
        payload: Some(payload),
        labels: &[],
        priority: 0,
    };
    Tracker::new(&mut harness.store())
        .ensure(key, &new, harness.clock.now())
        .unwrap();
}

fn hold(usage: &std::path::Path, plan: Plan, now: Timestamp) -> Timestamp {
    let reset = now + HELD_FOR;
    let full = RateLimits {
        five_hour: Some(Window {
            used_percent: 99,
            resets_at: reset,
            refused: false,
        }),
        seven_day: None,
    };
    lane::take_reading(plan, &plan.file(usage), &full, now, now).unwrap();
    reset
}

fn wrote() -> SessionPlan {
    SessionPlan::done("hello, world")
}

fn passes() -> SessionPlan {
    SessionPlan::says(Submitted::Pass, "read it all")
}

fn finds() -> SessionPlan {
    SessionPlan::says(Submitted::Fix, "say it louder")
}

fn stops() -> SessionPlan {
    SessionPlan::says(Submitted::Cant, "the test has seen what it asks about")
}

fn wrote_repaired_and_fixed(factory: &Factory) -> Vec<String> {
    wrote_repaired_and_fixed_reading(factory, None)
}

fn wrote_repaired_and_fixed_reading(factory: &Factory, readings: Option<&Readings>) -> Vec<String> {
    let fixed = "hello, world!!";
    let checks = factory.gh_state.join("checks");
    std::fs::write(&checks, FAILED).unwrap();
    factory.harness.check_does(GATE, move |spec| {
        if std::fs::read_to_string(spec.dir.join(support::GREETING)).unwrap() == fixed {
            std::fs::write(&checks, PASSED).unwrap();
        }
        vec![exited(0)]
    });
    for plan in [
        wrote(),
        finds(),
        SessionPlan::done("hello, world!"),
        passes(),
        SessionPlan::done(fixed),
        passes(),
    ] {
        factory.session(SessionPlan {
            reads_what_its_prompt_names: readings.cloned(),
            ..plan
        });
    }
    let settled = factory.work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    factory.asked()
}

#[test]
fn a_contribution_reaches_work_and_review_without_reading_an_issue_or_running_the_authors_commands()
{
    let factory = Factory::empty(&[], None);
    let harness = &factory.harness;
    std::fs::remove_file(harness.dir.path().join("issue.json")).unwrap();
    let head = support::commits_straight_to(
        &harness.root,
        "original",
        &support::remote_head(harness),
        "contribution",
        "from the writer",
    );
    let note = "Add a greeting to the contribution";
    let words = "```acceptance\nfalse\n```";
    let payload = json!({
        "repo": "o/r", "number": 42, "author": "writer", "head": head,
        "note": note, "text": words, "confirmed_by": "keeper",
        "co_authors": ["writer <writer@example.test>"],
        "url": "https://github.test/o/r/pull/42"
    });
    let new = NewUnit {
        title: "Finish pull request #42",
        body: note,
        kind: crate::KIND,
        needs: &[],
        starts_from: Some(&head),
        payload: Some(&payload),
        labels: &[],
        priority: 0,
    };
    Tracker::new(&mut harness.store())
        .ensure_outside("pull:o/r#42", &new, harness.clock.now())
        .unwrap();
    let readings = Readings::default();
    for plan in [wrote(), passes()] {
        factory.session(SessionPlan {
            reads_what_its_prompt_names: Some(readings.clone()),
            ..plan
        });
    }
    factory.work_until_it_opens();
    let branch = harness.branch(1);
    support::git(
        &harness.origin,
        &["merge-base", "--is-ancestor", &head, &branch],
    );
    let read = readings.lock().unwrap();
    let assignments: Vec<_> = read
        .iter()
        .filter(|one| one.path.ends_with(crate::issue_work::ASSIGNMENT))
        .map(|one| crate::intake::Assignment::from_gathered(&one.content).unwrap())
        .collect();
    assert_eq!(
        assignments.len(),
        2,
        "Give the same assignment to work and review"
    );
    for assignment in assignments {
        assert_eq!(assignment.number, 42);
        assert!(assignment.body.contains(note));
        assert!(assignment.body.contains(&head));
        assert_eq!(crate::acceptance::command(&assignment.body), Ok(None));
        assert_eq!(assignment.comments[0].body, words);
    }
}

#[test]
fn a_fix_the_reviewer_refuses_is_neither_posted_as_passed_nor_landed_and_the_next_session_hears_why()
 {
    let factory = Factory::new(&[], codex_never_reviews(0));
    let checks = factory.gh_state.join("checks");
    std::fs::write(&checks, FAILED).unwrap();
    let greeting =
        |spec: &os::JobSpec| std::fs::read_to_string(spec.dir.join(support::GREETING)).unwrap();
    factory.harness.check_does(GATE, move |spec| {
        if greeting(spec) != "hello, world" {
            std::fs::write(&checks, PASSED).unwrap();
        }
        vec![exited(0)]
    });
    let posted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let posts = posted.clone();
    let status = crate::post_status("o/r", crate::GATE_PASSED)
        .command
        .join(" ");
    factory.harness.check_does(&status, move |spec| {
        posts.lock().unwrap().push(greeting(spec));
        vec![exited(0)]
    });
    factory
        .session(wrote())
        .session(passes())
        .session(SessionPlan::done("refused"))
        .session(finds())
        .session(stops());
    let settled = factory.work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Cant { .. })),
        "{settled:?}"
    );
    assert_eq!(*posted.lock().unwrap(), ["hello, world"]);
    assert_eq!(
        support::remote_file(&factory.harness, support::GREETING),
        "hello"
    );
    let starts = support::starts_of(&factory.harness, "claude");
    let next = support::prompt_of(&starts[4 + ASKED_WHAT_ELSE]);
    assert!(next.contains("say it louder"), "{next}");
    assert_eq!(
        factory.asked(),
        ["claude"; 5 + ASKED_WHAT_ELSE],
        "with its reviews off, Codex reviews nothing Claude wrote"
    );
    assert!(!factory.body().contains("was held"), "{}", factory.body());
}

#[test]
fn a_first_post_of_the_gate_status_that_fails_once_costs_no_second_session_or_review() {
    let factory = Factory::new(&[], None);
    let posts = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counted = posts.clone();
    factory
        .harness
        .check_does(&self::posts(crate::GATE_PASSED), move |spec| {
            if counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                std::fs::write(&spec.output, "gh: Bad Gateway (HTTP 502)\n").unwrap();
                return vec![exited(1)];
            }
            vec![exited(0)]
        });
    let settled = factory
        .session(wrote())
        .session(passes())
        .work_until_it_opens();
    assert!(settled.iter().all(|one| one.attempt == 1), "{settled:?}");
    assert_eq!(posts.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(factory.asked(), ["claude", "claude"]);
    told::the_body_says_that_nothing_was_told(&factory);
}

#[test]
fn the_pull_request_shows_each_round_the_harness_observed_beneath_the_workers_report() {
    let factory = Factory::new(&[], None);
    let heads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = heads.clone();
    factory.harness.check_does(GATE, move |spec| {
        let mut seen = seen.lock().unwrap();
        seen.push(support::git(&spec.dir, &["rev-parse", "HEAD"]));
        if seen.len() > 1 {
            return vec![exited(0)];
        }
        std::fs::write(&spec.output, "Error: too quiet\n").unwrap();
        vec![exited(1)]
    });
    factory
        .session(SessionPlan::done("hi"))
        .session(SessionPlan::done("hello, world"))
        .session(finds())
        .session(SessionPlan::done("hello, world!"))
        .session(passes());
    let (settled, logged) = support::captured(|| factory.work_until_it_opens());
    assert!(
        logged
            .named("observe.failed")
            .iter()
            .any(|event| event["observed"] == crate::unit_usage::OBSERVED),
        "Log the missing usage log and open with the original report and observations"
    );
    let heads = heads.lock().unwrap();
    let [first, second, third] = &heads[..] else {
        panic!("three rounds each run the gate once: {heads:?}");
    };
    let told = crate::tell_owner::below("wrote hello, world!", None);
    let heading = crate::observed::HEADING;
    let from = crate::observed::FROM;
    let gate = format!("**The gate, `{GATE}`,** on");
    let judge = |commit: &str| {
        format!(
            "**Changes to checks and session behavior** on `{commit}`: listed to inform, and nothing is refused over it\n\n```text\n{}\n```",
            judge_changes_reading(&factory, commit, "none", "none", "none")
        )
    };
    let (judged_second, judged_third) = (judge(second), judge(third));
    assert_eq!(
        factory.body().trim_end(),
        crate::intake::marked(
            &format!(
                "{told}\n\n{heading}\n\n`{GATE}` passed on `{third}`.\n\n{from}\n\n\
             ### Round 1\n\n{gate} `{first}`: failed\n\n```text\nexit 1\nError: too quiet\n```\n\n\
             ### Round 2\n\n{gate} `{second}`: passed\n\n{judged_second}\n\n\
             **The review** on `{second}`: failed\n\n```text\nsay it louder\n```\n\n\
             ### Round 3\n\n{gate} `{third}`: passed\n\n{judged_third}\n\n\
             **The review** on `{third}`: passed\n\n```text\nread it all\n```"
            ),
            settled[0].unit
        )
    );
}

fn judge_changes_reading(
    factory: &Factory,
    commit: &str,
    files: &str,
    sessions: &str,
    lints: &str,
) -> String {
    let first = support::git(&factory.harness.root, &["rev-list", "--reverse", commit]);
    let base = first.lines().next().unwrap();
    format!(
        "Changes in commit {commit} since {base}, where it meets the branch it lands on. It covers no later commit.\n\nFiles that judge it:\n{files}\n\nFiles that steer or start sessions:\n{sessions}\n\nAdded lines that allow or expect a lint:\n{lints}\n\nTest files removed:\nnone\n\nTests removed:\nnone\n\nTests newly marked #[ignore]:\nnone\n\nTests moved or renamed:\nnone"
    )
}

#[test]
fn the_reviewer_and_the_pull_request_see_checks_and_hooks_changed_before_the_last_commit() {
    let factory = Factory::new(&[], None);
    let heads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = heads.clone();
    factory.harness.check_does(GATE, move |spec| {
        let mut seen = seen.lock().unwrap();
        seen.push(support::git(&spec.dir, &["rev-parse", "HEAD"]));
        vec![exited(i32::from(seen.len() == 1))]
    });
    let readings = Readings::default();
    let written = [
        (".claude/hooks/start.sh", "echo hello\n"),
        ("xtask/src/main.rs", "fn main() {}\n"),
        (
            "crates/lane/src/lib.rs",
            "#[allow(dead_code)]\nfn unused() {}\n",
        ),
    ];
    factory
        .session(SessionPlan {
            writes: written
                .map(|(file, content)| (file.to_owned(), content.to_owned()))
                .to_vec(),
            ..wrote()
        })
        .session(SessionPlan::done("hello, world!"))
        .session(SessionPlan {
            reads_what_its_prompt_names: Some(readings.clone()),
            ..passes()
        });
    factory.work_until_it_opens();
    let heads = heads.lock().unwrap();
    let changes = judge_changes_reading(
        &factory,
        &heads[1],
        "- xtask/src/main.rs",
        "- .claude/hooks/start.sh — can set Claude Code hooks and instructions",
        "- crates/lane/src/lib.rs:1: #[allow(dead_code)]",
    );
    let read = readings.lock().unwrap();
    let given = read
        .iter()
        .find(|one| one.path.ends_with(crate::judge_changes::GATHERED))
        .expect("the review ask names the list");
    assert_eq!(given.content.trim_end(), changes);
    let body = factory.body();
    assert!(body.contains(&changes), "{body}");
}

#[test]
fn a_requeued_issues_first_session_reads_the_last_findings_and_the_owners_note() {
    const NOTE: &str = "the choir wants capitals";
    let factory = Factory::new(&[], None);
    let readings = Readings::default();
    let writes = |greeting: &str| SessionPlan {
        reads_what_its_prompt_names: Some(readings.clone()),
        ..SessionPlan::done(greeting)
    };
    factory.harness.check_does(GATE, |spec| {
        let greeting = std::fs::read_to_string(spec.dir.join(support::GREETING)).unwrap();
        vec![exited(i32::from(greeting != "hello!"))]
    });
    for greeting in ["hello?", "hello.", "hello!"] {
        factory.session(writes(greeting));
    }
    factory.session(finds());
    let settled = factory.work();
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Cant { .. })),
        "{settled:?}"
    );
    Tracker::new(&mut factory.harness.store())
        .requeue(settled[0].unit, NOTE, factory.harness.clock.now())
        .unwrap();
    factory.session(writes("HELLO")).session(SessionPlan {
        reads_what_its_prompt_names: Some(readings.clone()),
        ..stops()
    });
    factory.work();

    let read = readings.lock().unwrap().clone();
    let named = |attempt: u32, name: &str| -> Vec<&Reading> {
        read.iter()
            .filter(|one| one.attempt == attempt && one.path.ends_with(name))
            .collect()
    };
    assert_eq!(named(1, crate::PREVIOUS).len(), 0);
    assert_eq!(named(1, crate::ASSIGNMENT).len(), 3);
    assert_eq!(named(2, crate::ASSIGNMENT).len(), 2);
    let [previous] = named(2, crate::PREVIOUS)[..] else {
        panic!("only the first session of attempt 2 reads it: {read:?}");
    };
    let told: serde_json::Value = serde_json::from_str(&previous.content).unwrap();
    assert_eq!(told["owner_said"][0]["note"], NOTE, "{told:#}");
    let why = told["ended"][0]["why"].as_str().unwrap();
    assert!(why.contains("say it louder"), "{told:#}");
    assert_eq!(previous.content.matches(NOTE).count(), 1, "{told:#}");
    assert!(
        read.iter()
            .all(|one| one.path == previous.path || !one.content.contains(NOTE)),
        "the owner's words are not in the GitHub text"
    );

    let prompts: Vec<String> = factory
        .harness
        .os
        .starts()
        .iter()
        .filter(|spec| spec.command[0] == "claude")
        .map(support::prompt_of)
        .collect();
    let says_so: Vec<bool> = prompts
        .iter()
        .map(|prompt| prompt.contains("This is attempt 2. Read previous.json"))
        .collect();
    assert_eq!(says_so.iter().filter(|says| **says).count(), 1);
    assert!(says_so[4 + ASKED_WHAT_ELSE], "{says_so:?}");
    let gathered: i64 = factory
        .harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect WHERE kind = 'gather' AND json_extract(input, '$.name') = ?1",
            [crate::PREVIOUS],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(gathered, 1);
}

#[test]
fn the_picked_provider_writes_repairs_and_fixes_and_the_other_reviews() {
    assert_eq!(
        wrote_repaired_and_fixed(&Factory::new(&["worker-codex"], codex_writes(0))),
        [
            "codex", "claude", "claude", "codex", "claude", "codex", "claude"
        ]
    );
}

#[test]
fn a_label_picks_the_writer_whatever_the_share_and_the_share_picks_without_one() {
    for (label, percent, provider) in [
        (None, 100, Provider::Codex),
        (None, 0, Provider::Claude),
        (Some("worker-claude"), 100, Provider::Claude),
        (Some("worker-codex"), 0, Provider::Codex),
    ] {
        let labels: Vec<String> = ["wf-ready"]
            .into_iter()
            .chain(label)
            .map(String::from)
            .collect();
        for share in [codex_writes(percent), codex_never_reviews(percent)] {
            let share = share.unwrap();
            let pick = Pick::of(&labels, "github:o/r#42", &share).unwrap();
            assert_eq!(
                (
                    pick.provider,
                    pick.labelled,
                    pick.never_codex,
                    pick.codex_reviews
                ),
                (
                    provider,
                    label.is_some(),
                    label.is_none() && percent == 0 && !share.reviews,
                    share.reviews
                ),
                "{label:?} {share:?}"
            );
        }
    }
}

#[test]
fn with_reviews_off_claude_reviews_what_codex_wrote() {
    let factory = Factory::new(&[], codex_never_reviews(100));
    factory.session(wrote()).session(finds()).session(stops());
    factory.work();
    assert_eq!(factory.asked(), ["codex", "claude", "claude", "codex"]);
}

#[test]
fn an_attempt_keeps_the_reviewer_it_began_with_when_reviews_are_turned_off_under_it() {
    let factory = Factory::new(&[], codex_writes(0));
    std::fs::write(factory.gh_state.join("checks"), FAILED).unwrap();
    let status = posts(crate::GATE_PASSED);
    factory.harness.check_does(&status, |_| {
        GIVEN.with_borrow_mut(|given| given.as_mut().unwrap().1 = codex_never_reviews(0));
        vec![exited(0)]
    });
    factory
        .session(wrote())
        .session(passes())
        .session(SessionPlan::done("hello, world!"))
        .session(finds())
        .session(stops());
    let settled = factory.work();
    assert_eq!(
        factory.asked(),
        ["claude", "codex", "claude", "codex", "claude"],
        "the lane replays the attempt after its wait, so a reviewer read afresh diverges from the journal: {settled:?}"
    );
}

#[test]
fn a_pick_journaled_before_reviews_were_a_choice_reads_as_it_was_meant() {
    let pick: Pick =
        serde_json::from_value(json!({"provider": "claude", "labelled": false})).unwrap();
    assert!(pick.codex_reviews);
    assert!(!pick.never_codex);
}

#[test]
fn with_reviews_off_and_no_share_an_issue_waits_for_claude_and_never_moves_to_codex() {
    let factory = Factory::new(&[], codex_never_reviews(0));
    let reset = factory.hold(Plan::Claude);
    factory.session(stops()).work();
    assert_eq!(factory.asked(), ["claude"]);
    assert!(factory.harness.clock.now() >= reset, "the issue waits");
}

#[test]
fn a_share_of_fifty_gives_codex_about_half_and_one_issue_always_picks_the_same_way() {
    let picks = |percent| -> Vec<Provider> {
        let share = codex_writes(percent).unwrap();
        (1..=100)
            .map(|number| share.picks(&format!("github:made/up#{number}")))
            .collect()
    };
    let half = picks(50);
    let codex = half.iter().filter(|p| **p == Provider::Codex).count();
    assert!((34..=66).contains(&codex), "{codex} of 100 went to codex");
    assert_eq!(half, picks(50));
    assert_eq!(picks(0), [Provider::Claude; 100]);
    assert_eq!(picks(100), [Provider::Codex; 100]);
}

#[test]
fn an_attempt_keeps_its_writer_when_that_plan_is_held_before_the_repair() {
    let factory = Factory::new(&[], codex_writes(100));
    let (clock, usage) = (factory.harness.clock.clone(), factory.usage.clone());
    let held_until = Arc::new(std::sync::Mutex::new(None));
    let noted = held_until.clone();
    factory.harness.check_does(GATE, move |_| {
        let mut noted = noted.lock().unwrap();
        if noted.is_some() {
            return vec![exited(0)];
        }
        *noted = Some(hold(&usage, Plan::Codex, clock.now()));
        vec![exited(1)]
    });
    factory.session(wrote()).session(stops()).work();
    assert_eq!(factory.asked(), ["codex", "codex"]);
    assert!(
        factory.harness.clock.now() >= held_until.lock().unwrap().unwrap(),
        "the repair waits for the plan of the provider that began the attempt"
    );
}

#[test]
fn an_unlabelled_issue_moves_off_a_held_plan_and_a_labelled_one_waits_for_it() {
    for (picked, plan, percent, other) in [
        ("codex", Plan::Codex, 100, "claude"),
        ("claude", Plan::Claude, 0, "codex"),
    ] {
        let unlabelled = Factory::new(&[], codex_writes(percent));
        let reset = unlabelled.hold(plan);
        unlabelled.session(stops()).work();
        assert_eq!(unlabelled.asked(), [other]);
        assert!(unlabelled.harness.clock.now() < reset, "nothing waits");

        let label = format!("worker-{picked}");
        let labelled = Factory::new(&[&label], codex_writes(percent));
        let reset = labelled.hold(plan);
        labelled.session(stops()).work();
        assert_eq!(labelled.asked(), [picked]);
        assert!(labelled.harness.clock.now() >= reset, "the label waits");
    }
}

#[test]
fn an_unlabelled_issue_keeps_its_pick_while_both_plans_are_held() {
    let factory = Factory::new(&[], codex_writes(100));
    factory.hold(Plan::Claude);
    let reset = factory.hold(Plan::Codex);
    factory.session(stops()).work();
    assert_eq!(factory.asked(), ["codex"]);
    assert!(factory.harness.clock.now() >= reset);
}

#[test]
fn the_writers_provider_reviews_while_the_other_is_held_and_the_pull_request_says_so() {
    for (percent, held, writer, other, turns_of_the_writer) in [
        (100, Plan::Claude, "codex", "claude", 3),
        (0, Plan::Codex, "claude", "codex", 3 + ASKED_WHAT_ELSE),
    ] {
        let factory = Factory::new(&[], codex_writes(percent));
        let reset = factory.hold(held);
        let clock = factory.harness.clock.clone();
        let gates = std::sync::atomic::AtomicU32::new(0);
        factory.harness.check_does(GATE, move |_| {
            if gates.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                assert!(clock.now() < reset, "the first review waits for nothing");
                clock.advance(HELD_FOR);
            }
            vec![exited(0)]
        });
        factory
            .session(wrote())
            .session(finds())
            .session(SessionPlan::done("hello, world!"))
            .session(passes())
            .work_until_it_opens();
        let expected = [vec![writer; turns_of_the_writer], vec![other]].concat();
        assert_eq!(factory.asked(), expected);
        let body = factory.body();
        assert!(
            body.contains(&format!(
                "Review 1 was by {writer}, which also wrote the change, because the plan of {other} was held ({other}: "
            )),
            "{body}"
        );
        assert!(!body.contains("Review 2"), "{body}");
        assert!(
            crate::intake::marked_by(&body).is_some(),
            "Mark what the factory posts: {body}"
        );
    }
}

#[test]
fn a_fix_codex_asked_for_goes_to_the_gate_and_never_back_to_codex() {
    for (percent, held, asked) in [
        (100, Some(Plan::Claude), ["codex", "codex", "codex"]),
        (0, None, ["claude", "codex", "claude"]),
    ] {
        let factory = Factory::new(&[], codex_writes(percent));
        if let Some(held) = held {
            factory.hold(held);
        }
        factory
            .session(wrote())
            .session(finds())
            .session(SessionPlan::done("hello, world!"))
            .work_until_it_opens();
        assert_eq!(
            factory.asked(),
            asked,
            "Ask Codex for one review an attempt: it refuses nearly every fix it asked for, and the change grows each round"
        );
        let body = factory.body();
        assert!(
            body.contains("The gate alone judged that fix, because codex reviews an attempt once."),
            "Say in the pull request that no reviewer read the fix: {body}"
        );
    }
}

const FAILING: &str = "failing.txt";

fn compare() -> RedBase {
    RedBase::read(Some("compare")).unwrap()
}

fn sessions_to_open_over_a_base_failing_a(
    red_base: RedBase,
    planned: Vec<SessionPlan>,
) -> (usize, Vec<&'static str>) {
    let factory = over_a_base_failing_a(red_base.clone(), red_base, planned);
    factory.work_until_it_opens();
    sessions_and_posts(&factory)
}

fn sessions_to_land_when_the_mode_becomes(
    later: RedBase,
    red_base: RedBase,
    planned: Vec<SessionPlan>,
) -> (usize, Vec<&'static str>) {
    let factory = over_a_base_failing_a(later, red_base, planned);
    let settled = factory.work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    sessions_and_posts(&factory)
}

fn over_a_base_failing_a(later: RedBase, red_base: RedBase, planned: Vec<SessionPlan>) -> Factory {
    RED_BASE.set(red_base);
    let factory = Factory::new(&[], None);
    for description in STATUSES {
        let later = later.clone();
        factory.harness.check_does(&posts(description), move |_| {
            RED_BASE.set(later.clone());
            vec![exited(0)]
        });
    }
    factory.harness.check_does(GATE, |spec| {
        let failing = std::fs::read_to_string(spec.dir.join(FAILING)).unwrap_or_default();
        let output: String = failing
            .lines()
            .map(|name| format!("failed test: tests/t.rs: {name}\n"))
            .collect();
        std::fs::write(&spec.output, output).unwrap();
        vec![exited(i32::from(!failing.is_empty()))]
    });
    support::push_elsewhere(&factory.harness.origin, FAILING, "a\n");
    for session in planned {
        factory.session(session);
    }
    factory
}

fn sessions_and_posts(factory: &Factory) -> (usize, Vec<&'static str>) {
    let starts = factory.harness.os.starts();
    let posted = starts
        .iter()
        .filter_map(|spec| {
            let command = spec.command.join(" ");
            STATUSES
                .into_iter()
                .find(|description| command == posts(description))
        })
        .collect::<Vec<_>>();
    let body = factory.body();
    assert_eq!(
        body.contains("The gate passed that commit because the base fails too")
            && body.contains("fails at the base"),
        posted.first() == Some(&crate::NO_NEW_FAILURES),
        "the pull request must not say the check passed on a red commit: {body}"
    );
    (factory.asked().len(), posted)
}

#[test]
fn a_factory_started_to_compare_sends_back_only_a_failure_the_unit_adds() {
    assert_eq!(
        sessions_to_open_over_a_base_failing_a(
            compare(),
            vec![SessionPlan::writes(FAILING, ""), passes()]
        ),
        (2, vec![crate::GATE_PASSED]),
        "a green commit gets the strict status in both modes, so changing the mode keeps its journaled step"
    );
    let breaks_b = SessionPlan::writes(FAILING, "a\nb\n");
    let mends_b = SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(FAILING, "a\n")
    };
    assert_eq!(
        sessions_to_open_over_a_base_failing_a(compare(), vec![breaks_b, mends_b, passes()]),
        (3, vec![crate::NO_NEW_FAILURES]),
        "the status of a red commit must not say the check passed"
    );
}

#[test]
fn an_attempt_begun_strict_replays_strict_once_the_factory_compares() {
    assert_eq!(
        sessions_to_land_when_the_mode_becomes(
            compare(),
            RedBase::Strict,
            vec![wrote(), SessionPlan::writes(FAILING, ""), passes()]
        ),
        (3, vec![crate::GATE_PASSED]),
        "its journal holds the repair of a failed gate, where compare would ask for the merge base"
    );
}

#[test]
fn an_attempt_begun_to_compare_still_compares_once_the_factory_is_strict() {
    assert_eq!(
        sessions_to_land_when_the_mode_becomes(RedBase::Strict, compare(), vec![wrote(), passes()]),
        (2, vec![crate::NO_NEW_FAILURES]),
        "its journal holds the gate at the merge base, where strict would ask for a repair"
    );
}

#[test]
fn an_issue_labelled_for_both_providers_goes_to_the_owner_with_the_fix() {
    let factory = Factory::new(&["worker-claude", "worker-codex"], codex_writes(50));
    let settled = factory.work();
    let why = settled[0].ended.as_ref().unwrap_err().to_string();
    assert!(why.contains("remove one"), "{why}");
    assert!(factory.asked().is_empty());
}

#[test]
fn a_share_needs_a_model_and_a_whole_percentage() {
    let read = |model: Option<&str>, share: Option<&str>| {
        CodexShare::read(|name| {
            match name {
                MODEL => model,
                SHARE => share,
                _ => None,
            }
            .map(str::to_owned)
        })
    };
    assert_eq!(read(None, None), Ok(None));
    assert_eq!(
        read(Some("m"), None).unwrap().unwrap().percent,
        DEFAULT_SHARE
    );
    for (text, percent) in [("0", 0), ("70", 70), ("100", 100)] {
        assert_eq!(
            read(Some("m"), Some(text)).unwrap().unwrap().percent,
            percent
        );
    }
    for wrong in ["101", "300", "-1", "70%", "0.7", ""] {
        let why = read(Some("m"), Some(wrong)).unwrap_err();
        assert!(
            why.contains(SHARE) && why.contains("from 0 to 100"),
            "{why}"
        );
    }
    let why = read(None, Some("70")).unwrap_err();
    assert!(why.contains(&format!("set {MODEL}")), "{why}");
    assert!(read(Some(" "), None).unwrap_err().contains(MODEL));
}
