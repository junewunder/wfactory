#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod arms;
mod corrections;
mod guides;
#[path = "../../../lane/tests/support/mod.rs"]
pub(crate) mod support;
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

use super::{CodexShare, DEFAULT_SHARE, MODEL, Provider, SHARE};
use crate::arm::Arm;
use crate::chosen_tests::CheckedBy;
use crate::intake::tests::{WHY_IT_WAS_ASKED, parent_answer, raw_answer};
use crate::red_base::RedBase;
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
}

fn maintain(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let (gh, share) = GIVEN.with_borrow(|given| given.clone().unwrap());
    let red_base = RED_BASE.with_borrow(RedBase::clone);
    let by = CHECKED_BY.get();
    match ARM.with_borrow(Clone::clone) {
        Some(arm) => crate::maintain_under(cx, unit, &arm, &gh, share.as_ref(), &red_base, by),
        None => crate::maintain_with(cx, unit, &gh, share.as_ref(), &red_base, by),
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
        let harness = Harness::new();
        let root = harness.dir.path();
        let gh_state = root.join("gh");
        std::fs::create_dir_all(gh_state.join("pr")).unwrap();
        std::fs::write(gh_state.join("checks"), PASSED).unwrap();
        std::fs::write(gh_state.join("notices-pushed-merges"), "").unwrap();
        let program = root.join("fake-gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\nFAKE_GH_STATE='{}' FAKE_GH_ORIGIN='{}' exec bash '{}' \"$@\"\n",
                gh_state.display(),
                harness.origin.display(),
                concat!(env!("CARGO_MANIFEST_DIR"), "/../lane/tests/support/gh.sh")
            ),
        )
        .unwrap();
        let gh = Gh {
            program,
            backoff: lane::Backoff {
                file: Some(gh_state.join("github.json")),
                first_wait: Duration::from_millis(20),
                longest_wait: Duration::from_millis(40),
                patience: Duration::from_secs(5),
                spread: Duration::ZERO,
            },
            ..Gh::default()
        };
        let issue = root.join("issue.json");
        std::fs::write(&issue, raw_answer(labels).to_string()).unwrap();
        let parent = root.join("parent.json");
        std::fs::write(&parent, parent_answer().to_string()).unwrap();
        let issue_gh = root.join("issue-gh");
        os::write_program(
            &issue_gh,
            format!(
                "#!/bin/sh\ncase \"$1\" in api) exec '{}' \"$@\" ;; esac\ncase \"$3\" in */issues/40) cat '{}' ;; *) cat '{}' ;; esac\n",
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
        Tracker::new(&mut harness.store())
            .ensure(
                "issue-42",
                &NewUnit {
                    title: "Say hello",
                    body: "",
                    kind: crate::KIND,
                    needs: &[],
                    starts_from: None,
                    payload: Some(payload),
                    labels: &[],
                    priority: 0,
                },
                harness.clock.now(),
            )
            .unwrap();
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
        lane::work(
            &mut setup,
            &Programs::new().with(crate::KIND, maintain),
            mode,
        )
        .unwrap()
    }

    fn stack_lander_round(&self) {
        lane::StackLander::new(
            self.gh.clone(),
            lane::Repo::new(&self.harness.root),
            &self.harness.state_dir,
            crate::GATE_STATUS,
        )
        .round(&mut |_: &lane::ToGate<'_>| Ok::<_, lane::Error>(lane::Gated::Passed))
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
fn a_fix_the_reviewer_refuses_is_neither_posted_as_passed_nor_landed_and_the_next_session_hears_why()
 {
    let factory = Factory::new(&[], None);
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
        .session(SessionPlan::done("corrected"))
        .session(passes());
    let settled = factory.work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(*posted.lock().unwrap(), ["hello, world", "corrected"]);
    assert_eq!(
        support::remote_file(&factory.harness, support::GREETING),
        "corrected"
    );
    let starts = support::starts_of(&factory.harness, "claude");
    let next = support::prompt_of(&starts[4 + ASKED_WHAT_ELSE]);
    assert!(next.contains("say it louder"), "{next}");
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
    let settled = factory.session(wrote()).session(passes()).work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_)))
            && settled.iter().all(|one| one.attempt == 1),
        "{settled:?}"
    );
    assert_eq!(posts.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(factory.asked(), ["claude", "claude"]);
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
    let (settled, logged) = support::captured(|| factory.work());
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
            "**What the candidate changed in its judge** on `{commit}`: listed to inform, and nothing is refused over it\n\n```text\n{}\n```",
            judge_changes_reading(&factory, commit, "none", "none")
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

fn judge_changes_reading(factory: &Factory, commit: &str, files: &str, lints: &str) -> String {
    let first = support::git(&factory.harness.root, &["rev-list", "--reverse", commit]);
    let base = first.lines().next().unwrap();
    format!(
        "What commit {commit} changed in what judges it since {base}, where it meets the branch it lands on. It covers no later commit.\n\nFiles that judge it:\n{files}\n\nAdded lines that allow or expect a lint:\n{lints}\n\nTest files removed:\nnone\n\nTests removed:\nnone\n\nTests newly marked #[ignore]:\nnone\n\nTests moved, matched by name:\nnone"
    )
}

#[test]
fn the_reviewer_and_the_pull_request_hear_of_a_judge_changed_before_the_last_commit() {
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
    let settled = factory.work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let heads = heads.lock().unwrap();
    let changes = judge_changes_reading(
        &factory,
        &heads[1],
        "- xtask/src/main.rs",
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
fn the_worker_the_reviewer_and_the_repair_session_read_one_record_with_the_parents_reason() {
    let readings = Readings::default();
    let asked = wrote_repaired_and_fixed_reading(&Factory::new(&[], None), Some(&readings));
    let read = readings.lock().unwrap().clone();
    let records: Vec<&str> = read
        .iter()
        .filter(|one| one.path.ends_with(crate::ASSIGNMENT))
        .map(|one| one.content.as_str())
        .collect();
    assert_eq!(records.len() + ASKED_WHAT_ELSE, asked.len(), "{read:?}");
    assert!(records[0].contains(WHY_IT_WAS_ASKED), "{}", records[0]);
    assert!(
        records.iter().all(|record| *record == records[0]),
        "{records:?}"
    );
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
    for greeting in ["hello?", "hello.", "hello!"] {
        factory.session(writes(greeting)).session(finds());
    }
    let settled = factory.work();
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Cant { .. })),
        "{settled:?}"
    );
    Tracker::new(&mut factory.harness.store())
        .requeue(settled[0].unit, NOTE, factory.harness.clock.now())
        .unwrap();
    factory
        .session(writes("HELLO"))
        .session(SessionPlan::says(Submitted::Fix, "add the world"))
        .session(writes("HELLO, WORLD"))
        .session(passes());
    let settled = factory.work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );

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
    assert!(says_so[6 + 3 * ASKED_WHAT_ELSE], "{says_so:?}");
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
    let asked = |labels: &[&str], percent| {
        wrote_repaired_and_fixed(&Factory::new(labels, codex_writes(percent)))
    };
    let codex_wrote = [
        "codex", "claude", "claude", "codex", "claude", "codex", "claude",
    ];
    let claude_wrote = ["claude", "codex", "claude", "codex", "claude", "codex"];
    assert_eq!(asked(&[], 100), codex_wrote);
    assert_eq!(asked(&[], 0), claude_wrote);
    assert_eq!(asked(&["worker-claude"], 100), claude_wrote);
    assert_eq!(asked(&["worker-codex"], 0), codex_wrote);
}

#[test]
fn with_reviews_off_claude_reviews_whoever_wrote() {
    let factory = Factory::new(&[], codex_never_reviews(0));
    assert_eq!(
        wrote_repaired_and_fixed(&factory),
        ["claude"; 6 + ASKED_WHAT_ELSE]
    );
    assert!(!factory.body().contains("was held"), "{}", factory.body());
    assert_eq!(
        wrote_repaired_and_fixed(&Factory::new(&[], codex_never_reviews(100))),
        [
            "codex", "claude", "claude", "codex", "claude", "codex", "claude"
        ]
    );
}

#[test]
fn an_attempt_keeps_the_reviewer_it_began_with_when_reviews_are_turned_off_under_it() {
    let factory = Factory::new(&[], codex_writes(0));
    let status = posts(crate::GATE_PASSED);
    factory.harness.check_does(&status, |_| {
        GIVEN.with_borrow_mut(|given| given.as_mut().unwrap().1 = codex_never_reviews(0));
        vec![exited(0)]
    });
    assert_eq!(
        wrote_repaired_and_fixed(&factory),
        ["claude", "codex", "claude", "codex", "claude", "codex"],
        "the lane replays the attempt after its wait, so a reviewer read afresh diverges from the journal"
    );
}

#[test]
fn a_pick_journaled_before_reviews_were_a_choice_reads_as_it_was_meant() {
    let pick: super::Pick =
        serde_json::from_value(json!({"provider": "claude", "labelled": false})).unwrap();
    assert!(pick.codex_reviews);
    assert!(!pick.never_codex);
}

#[test]
fn with_reviews_off_and_no_share_an_issue_waits_for_claude_and_never_moves_to_codex() {
    let factory = Factory::new(&[], codex_never_reviews(0));
    let reset = factory.hold(Plan::Claude);
    factory.session(wrote()).session(passes());
    factory.work();
    assert_eq!(factory.asked(), ["claude", "claude"]);
    assert!(factory.harness.clock.now() >= reset, "the issue waits");
}

#[test]
fn with_no_codex_model_claude_does_every_step_and_no_plan_is_read() {
    let factory = Factory::new(&["worker-codex"], None);
    assert_eq!(
        wrote_repaired_and_fixed(&factory),
        ["claude"; 6 + ASKED_WHAT_ELSE]
    );
    assert_eq!(factory.body().matches("Review").count(), 0);
    let observed: i64 = factory
        .harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect WHERE kind = 'observe' AND json_extract(input, '$.name') NOT IN (?1, ?2, ?3, ?4)",
            [
                goals::TOLD_OWNER,
                crate::judge_changes::OBSERVED,
                crate::no_change::OBSERVED,
                crate::unit_usage::OBSERVED,
            ],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(observed, 0);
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
    factory.session(wrote()).session(wrote()).session(passes());
    factory.work();
    assert_eq!(factory.asked(), ["codex", "codex", "claude"]);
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
        unlabelled.session(wrote()).session(passes());
        unlabelled.work();
        assert_eq!(unlabelled.asked(), [other, other]);
        assert!(unlabelled.harness.clock.now() < reset, "nothing waits");

        let label = format!("worker-{picked}");
        let labelled = Factory::new(&[&label], codex_writes(percent));
        let reset = labelled.hold(plan);
        labelled.session(wrote()).session(passes());
        labelled.work();
        assert_eq!(labelled.asked(), [picked, other]);
        assert!(labelled.harness.clock.now() >= reset, "the label waits");
    }
}

#[test]
fn an_unlabelled_issue_keeps_its_pick_while_both_plans_are_held() {
    let factory = Factory::new(&[], codex_writes(100));
    factory.hold(Plan::Claude);
    let reset = factory.hold(Plan::Codex);
    factory.session(wrote()).session(passes());
    factory.work();
    assert_eq!(factory.asked(), ["codex", "claude"]);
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
            .session(passes());
        factory.work();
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

const FAILING: &str = "failing.txt";

fn compare() -> RedBase {
    RedBase::read(Some("compare")).unwrap()
}

fn sessions_to_land_over_a_base_failing_a(
    red_base: RedBase,
    planned: Vec<SessionPlan>,
) -> (usize, Vec<&'static str>) {
    sessions_to_land_when_the_mode_becomes(red_base.clone(), red_base, planned)
}

fn sessions_to_land_when_the_mode_becomes(
    later: RedBase,
    red_base: RedBase,
    planned: Vec<SessionPlan>,
) -> (usize, Vec<&'static str>) {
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
    let settled = factory.work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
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
fn only_a_factory_started_to_compare_spends_no_repair_on_a_test_the_base_fails_too() {
    assert_eq!(
        sessions_to_land_over_a_base_failing_a(compare(), vec![wrote(), passes()]),
        (2, vec![crate::NO_NEW_FAILURES]),
        "the status of a red commit must not say the check passed"
    );
    assert_eq!(
        sessions_to_land_over_a_base_failing_a(
            compare(),
            vec![SessionPlan::writes(FAILING, ""), passes()]
        ),
        (2, vec![crate::GATE_PASSED]),
        "a green commit gets the strict status in both modes, so changing the mode keeps its journaled step"
    );
    let mends_the_base = SessionPlan::writes(FAILING, "");
    assert_eq!(
        sessions_to_land_over_a_base_failing_a(
            RedBase::Strict,
            vec![wrote(), mends_the_base, passes()]
        ),
        (3, vec![crate::GATE_PASSED])
    );
    let breaks_b = SessionPlan::writes(FAILING, "a\nb\n");
    let mends_b = SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(FAILING, "a\n")
    };
    assert_eq!(
        sessions_to_land_over_a_base_failing_a(compare(), vec![breaks_b, mends_b, passes()]),
        (3, vec![crate::NO_NEW_FAILURES]),
        "a failure the unit adds is still sent back"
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
