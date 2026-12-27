mod acceptance;
mod active;
mod approach;
mod arm;
mod carried;
mod chosen_tests;
mod compiled_dependencies;
mod corrections;
mod culprit;
mod defect_reports;
mod earlier_findings;
mod effort;
mod experiment;
mod failed_there;
mod flaky_tests;
mod friction_log;
#[cfg(test)]
mod full_check_slot;
mod further_findings;
mod gate_shown;
mod gate_time;
mod goal_commands;
mod guarded;
mod guide;
mod handed_over;
mod harness_parts;
mod intake;
mod issue_work;
mod judge_changes;
mod landings;
mod left_out;
mod left_to_wf;
mod lists;
mod lock;
mod migration;
mod model_changes;
mod no_change;
mod observed;
mod offered;
mod over_budget;
mod overlap;
mod owner_checks;
mod passing_faults;
mod plan_first;
mod propose;
mod providers;
mod readiness_command;
mod readings;
mod red_base;
mod red_tip;
mod request;
mod retired;
mod review_guides;
mod rules;
mod second_arm;
mod settle_conflict;
mod splitting;
mod tell_owner;
mod test_proofs;
mod test_target;
mod three_plans;
mod trial;
mod trial_run;
mod unit_usage;
mod wish;
mod worker;

use std::collections::BTreeMap;
use std::process::ExitCode;

use wf::hook::Limits;
use wf::start::{BRANCH, DISTANCE, StartLine, UNCOMMITTED, WORK};
use wf::{
    Factory, Gh, IssueHold, IssueQueue, ListedIssues, MustRunTests, Run, RunCheck, SignedDuration,
    WordsFrom,
};

use crate::chosen_tests::ChosenTests;
use crate::intake::readiness;
#[cfg(test)]
use crate::issue_work::rounds::work_of;
#[cfg(test)]
use crate::issue_work::{
    ASSIGNMENT, GATE_PASSED, Given, Reported, UPDATES, WorkedWith, assignment, gate,
    maintain_under, maintain_with, post_status, pull_request, review,
};
use crate::issue_work::{NO_NEW_FAILURES, read_issue, resolvers};
use crate::providers::CodexShare;
use crate::red_base::RedBase;
use crate::second_arm::SecondArm;
use crate::trial::Trial;
#[cfg(test)]
use issue_reading::RAW_FIELDS;

const MANIFEST: &str = "crates/harness/Cargo.toml";
const BUILT: &str = "target";
const BINARY: &str = env!("CARGO_BIN_NAME");
const READY: &str = "wf-ready";
const DEFECT: &str = "bug";
const READINESS: &[&[readiness::Question]] = &[
    readiness::GENERAL,
    &readiness::of_defects(DEFECT),
    readiness::HOUSE,
];
const WORDS_FROM: WordsFrom = WordsFrom::SignedInAccount;
const KIND: &str = "issue";
const PREVIOUS: &str = "previous.json";
const GATE_TIME_LIMIT: SignedDuration = SignedDuration::from_mins(30);
const GATE_STATUS: &str = "wfactory/xtask";
const STACK_QUICK_CHECK: &str = "xtask_quick";
const FULL_CHECK_SLOT: &str = "full-check";
const STACK_GATE_MEMORY: u64 = 10 << 30;
const MAX_SESSIONS: u32 = 40;
const LONGEST_LOOK_FOR_GUIDES: SignedDuration = SignedDuration::from_secs(10);
const PROOF_NO_VERDICT: u8 = 75;
const START_LINES: &[StartLine] = &[BRANCH, WORK, UNCOMMITTED, DISTANCE];
const CLAUDE_MODEL: &str = "claude-opus-5-6";

fn settings() -> Result<(Option<CodexShare>, RedBase), String> {
    Ok((CodexShare::from_env()?, RedBase::from_env()?))
}

fn main() -> ExitCode {
    match factory_asked_for() {
        Ok(factory) => factory.main(wf::revision!()),
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::FAILURE
        }
    }
}

fn factory_asked_for() -> Result<Factory, String> {
    let share = CodexShare::from_env()?;
    let red_base = red_base::Mode::from_env()?;
    let chosen_tests = ChosenTests::from_env()?;
    let second_arm = SecondArm::from_env()?;
    let mut factory = match Trial::from_env()? {
        Some(trial) => trial.factory(),
        None => usual_factory()?,
    };
    factory = factory
        .personal(unit_usage::SHOW_PR_USAGE)
        .command_with_exit_code(proof::command(), PROOF_NO_VERDICT, prove)
        .keeps_the_choice_of_worker(&providers::how_to_choose_one());
    if let Some(share) = share {
        factory = share.register(factory);
    }
    if let Some(second_arm) = second_arm {
        factory = second_arm.register(factory);
    }
    factory = effort::register(factory);
    factory = red_base.register(factory);
    factory = chosen_tests.register(factory);
    factory = guides::register_for::<guide::ByArm>(factory);
    factory = factory.hook_limits(Limits {
        before_tool: offered::LONGEST_LOOK,
        after_tool: LONGEST_LOOK_FOR_GUIDES,
        ..Limits::default()
    });
    factory = guarded::register(factory);
    Ok(factory)
}

fn usual_factory() -> Result<Factory, String> {
    let factory = worker::register(Factory::new("wfactory"))
        .gh(github())
        .built_from(MANIFEST, BINARY)
        .requires("claude")
        .max_sessions(MAX_SESSIONS)
        .ground_rules(rules::text())
        .deciding_files(judge_changes::deciding_files()?)
        .builds_make_again(wf::MadeAgain::new([BUILT]).map_err(|error| error.to_string())?)
        .issue_lane("issues", QUEUE)
        .takes_wishes(wish::WISHES)
        .every("issue-needs", SignedDuration::from_mins(1), |hand| {
            hand.issue_needs(QUEUE)
        })
        .every(
            "look-past-a-red-tip",
            SignedDuration::from_mins(1),
            red_tip::look_for_a_new_tip,
        )
        .every(
            "model-changes",
            SignedDuration::from_mins(5),
            model_changes::ask_owner,
        )
        .every(
            "requeue-passing-faults",
            SignedDuration::from_mins(5),
            |hand| {
                let now = hand.now();
                passing_faults::requeue(&mut hand.tracker(), now)
            },
        )
        .program(KIND, issue_work::maintain)
        .pull_requests(SignedDuration::from_mins(2))
        .stack_lander(stack_gate(), GATE_STATUS)
        .stack_lander_takes_passes_of(check())
        .stack_lander_quick_check(stack_quick_check())
        .stack_lander_sorts_by_tests(red_base::to_run_again()?, stack_named_tests())
        .stack_lander_toolchain(&["rustc", "-vV"])
        .stack_lander_waits_for_company(SignedDuration::from_mins(10))
        .stack_lander_resolves_with(resolvers().map_err(|why| why.to_string())?);
    owner_checks::register(parts(compiled_dependencies::register(factory)))
}

struct Keeping;

impl facts::Keeping for Keeping {
    const HARNESS: &'static [facts::Part] = harness_parts::PARTS;
    const ADDED: &'static [facts::Place] = &[
        follow_ups::FOLLOW_UPS,
        readings::READINGS,
        recaps::RECAPS,
        recaps::WORDS,
        together::CHANGED_FILES,
    ];
    const FIGURES: &'static [facts::Figures] = &[mining::FIGURES];
}

fn parts(mut factory: Factory) -> Factory {
    factory = offered_to_sessions(factory, cargo_jobs());
    factory = active::register(factory);
    factory = arm::show::register(factory);
    factory = cases::register(factory);
    factory = facts::register_with::<Keeping>(
        factory,
        &[recaps::CHECKS, mining::before_after::<Keeping>()],
    );
    factory = follow_ups::register(factory);
    factory = goal_commands::register(factory);
    factory = request::register(factory);
    factory = friction_log::register(factory);
    factory = experiment::register(factory);
    factory = migration::register(factory);
    factory = trial_run::register(factory);
    factory = cost::register(factory);
    factory = carried::register(factory);
    factory = flaky_tests::register(factory);
    factory = over_budget::register(factory);
    factory = overlap::register(factory);
    factory = plans::register(factory);
    factory = propose::register(factory);
    factory = readiness_command::register(factory);
    factory = readings::register(factory);
    factory = recaps::register(factory);
    if std::env::var_os(lane::WF_UNIT).is_none() {
        factory = recaps::register_hook(together::tells_of_shared_files(factory));
        factory = recaps::register_pointed_at(factory);
        factory = recaps::register_after_compaction(factory);
        factory = together::register_same_issue(factory);
    }
    factory = settle_conflict::register(factory);
    factory = culprit::register(factory);
    factory = landings::register(factory);
    factory = left_out::register(factory);
    factory = gate_time::register(factory);
    factory = handed_over::register(factory);
    factory = START_LINES
        .iter()
        .copied()
        .fold(factory, Factory::start_line);
    factory = factory.tells_of_named_issues();
    factory = factory.tells_a_session_what_it_still_holds();
    factory = factory.tells_a_session_when_its_job_ended();
    factory = factory.tells_the_person_when_tools_are_missing();
    factory = guides::takes_corrections(factory);
    factory = guides::answers_questions::<guide::Docs>(factory);
    factory = factory.tool(defect_reports::tool());
    factory = factory.tool(splitting::tool());
    factory
}

fn prove(matches: &wf::clap::ArgMatches, _: &mut wf::Hand<'_>) -> wf::anyhow::Result<ExitCode> {
    proof::run(matches).map(ExitCode::from)
}

fn offered_to_sessions(mut factory: Factory, jobs: Vec<Run>) -> Factory {
    factory = jobs.into_iter().fold(factory, Factory::operator_job);
    factory = factory.job_target(test_target::job_target());
    factory = factory.tool(tell_owner::tool());
    factory = factory.tool(experiment::tried());
    factory
}

fn cargo_jobs() -> Vec<Run> {
    let others = [
        ("build", "build --workspace --all-targets"),
        ("clippy", "clippy --workspace --all-targets -- -D warnings"),
        (
            "land_fifty",
            "test -p lane --test script_landing -- --ignored fifty_independent_changes",
        ),
        (
            "land_ten",
            "test -p lane --test script_landing -- --ignored a_chain_of_ten_changes",
        ),
        (
            "land_thirty",
            "test -p lane --test script_landing -- --ignored --nocapture thirty_changes_to_the_same_three_files",
        ),
        (
            "rehearse_discard",
            "test -p wfactory --test rehearsal -- --ignored a_change_that_leaves_the_friction_as_it_was a_change_that_ends_the_friction",
        ),
    ]
    .into_iter()
    .map(|(name, args)| Run {
        name: name.into(),
        command: std::iter::once("cargo")
            .chain(args.split_whitespace())
            .map(String::from)
            .collect(),
        slots: Vec::new(),
        ..Run::from(&check())
    });
    std::iter::once(runs_tests_and_keeps_what_passed())
        .chain(others)
        .collect()
}

fn runs_tests_and_keeps_what_passed() -> Run {
    Run {
        command: test_target::keeps_what_passed(),
        ..runs_new_tests()
    }
}

fn runs_new_tests() -> Run {
    Run {
        name: test_target::TEST_JOB.into(),
        command: ["cargo", "test"].map(String::from).into(),
        slots: Vec::new(),
        ..Run::from(&check())
    }
}

fn github() -> Gh {
    Gh {
        words_from: WORDS_FROM,
        ..Gh::on(wf::SystemClock)
    }
}

const QUEUE: IssueQueue = IssueQueue {
    label: READY,
    kind: KIND,
    repository: wf::github_repository,
    prerequisites: None,
    holds: Some(holds),
};

fn holds(listed: &ListedIssues<'_>) -> Result<BTreeMap<u64, IssueHold>, String> {
    let by_red_tip = red_tip::holds(listed)?;
    if by_red_tip.is_empty() {
        overlap::holds(listed)
    } else {
        Ok(by_red_tip)
    }
}

fn stack_gate() -> RunCheck {
    RunCheck {
        command: ["cargo", "--locked", "xtask", "check"]
            .map(String::from)
            .into(),
        memory_max: Some(STACK_GATE_MEMORY),
        memory_needed: Some(STACK_GATE_MEMORY),
        slots: Vec::new(),
        ..check()
    }
}

fn stack_quick_check() -> RunCheck {
    RunCheck {
        name: String::from(STACK_QUICK_CHECK),
        command: ["cargo", "--locked", "xtask", "quick"]
            .map(String::from)
            .into(),
        ..stack_gate()
    }
}

fn stack_named_tests() -> RunCheck {
    RunCheck {
        name: String::from("xtask_named_tests"),
        command: ["cargo", "--locked", "xtask", "named-tests"]
            .map(String::from)
            .into(),
        ..stack_gate()
    }
}

fn check() -> RunCheck {
    RunCheck {
        name: String::from("xtask_check"),
        command: ["cargo", "xtask", "check"].map(String::from).into(),
        time_limit: GATE_TIME_LIMIT,
        memory_max: None,
        memory_needed: None,
        slots: vec![String::from(FULL_CHECK_SLOT)],
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_registered_guard_is_whole_and_right_about_its_own_examples() -> Result<(), String> {
        let factory = factory_asked_for()?;
        assert!(!factory.guards().is_empty());
        assert_eq!(wf::guard::faults(factory.guards()), [""; 0]);
        Ok(())
    }

    #[test]
    fn the_stack_lander_settles_conflicts_with_the_resolvers_a_lane_uses() -> wf::anyhow::Result<()>
    {
        let factory = usual_factory().map_err(wf::anyhow::Error::msg)?;
        assert_eq!(factory.stack_lander_resolvers(), resolvers()?);
        Ok(())
    }

    #[test]
    fn the_stack_lander_takes_a_pass_of_the_units_check_which_refuses_a_stale_lock_as_its_gate_does()
    -> wf::anyhow::Result<()> {
        let factory = usual_factory().map_err(wf::anyhow::Error::msg)?;
        assert_eq!(factory.stack_lander_same_check(), [check()]);
        assert!(
            include_str!("../../../.cargo/config.toml").contains("xtask = \"run --locked "),
            "Keep --locked in the xtask alias: without it a unit's check rewrites a stale Cargo.lock and passes, and the stack lander would land the stale one on that pass"
        );
        Ok(())
    }

    #[test]
    fn the_full_check_reads_the_quick_pass_where_the_stack_lander_names_it() {
        let read = format!("const PASSED_ON: &str = {:?};", lane::QUICK_CHECK_PASSED_ON);
        assert!(
            include_str!("../../../xtask/src/quick_pass.rs").contains(&read),
            "Write `{read}` in xtask/src/quick_pass.rs: under another name cargo xtask check never hears of a quick pass, and the stack lander's full check repeats every step of the quick one"
        );
    }

    #[test]
    fn only_open_issues_marked_ready_enter_the_queue() -> wf::anyhow::Result<()> {
        let mut issue = wf::parse_issue(
            "issue list",
            r#"{"number":1,"title":"test","state":"OPEN","labels":[{"name":"wf-ready"}]}"#,
        )?;
        assert!(QUEUE.admits(&issue));
        issue.state = "CLOSED".into();
        assert!(!QUEUE.admits(&issue));
        issue.state = "OPEN".into();
        issue.labels.clear();
        assert!(
            !QUEUE.admits(&issue),
            "Require wf-ready before claiming public issues"
        );
        Ok(())
    }

    #[test]
    fn each_job_that_runs_ignored_tests_names_a_real_target_and_every_test_that_names_the_job()
    -> Result<(), String> {
        let files = [
            (
                "-p lane --test script_landing",
                include_str!("../../lane/tests/script_landing.rs"),
            ),
            (
                "-p wfactory --test rehearsal",
                include_str!("../tests/rehearsal.rs"),
            ),
        ];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for job in cargo_jobs() {
            if !job.command.iter().any(|word| word == "--ignored") {
                continue;
            }
            let command = job.command.join(" ");
            let target = command
                .strip_prefix("cargo test ")
                .and_then(|rest| rest.split_once(" -- "))
                .map(|(target, _)| target)
                .ok_or_else(|| format!("Have the job {} run cargo test", job.name))?;
            (test_target::job_target().args)(root, target)
                .map_err(|why| format!("Point the job {} at a test target: {why}", job.name))?;
            let (_, tests) = files
                .iter()
                .find(|(file, _)| *file == target)
                .ok_or_else(|| format!("Add the file of {target} to this test's files"))?;
            let says_to_start_it = format!("start the job {}\"]", job.name);
            let filters: Vec<&String> = job
                .command
                .iter()
                .skip_while(|word| *word != "--ignored")
                .filter(|word| !word.starts_with("--"))
                .collect();
            assert!(
                !filters.is_empty(),
                "Name in the command of {} each ignored test it runs",
                job.name
            );
            let tests: Vec<&str> = tests.split("#[test]").collect();
            for filter in &filters {
                let named: Vec<&&str> = tests
                    .iter()
                    .filter(|test| test.contains(&format!("fn {filter}")))
                    .collect();
                assert!(
                    matches!(named[..], [test] if test.contains(&says_to_start_it)),
                    "End the command of {} with the start of the name of each ignored test that says to start it, or the job passes having run nothing: {filter}",
                    job.name
                );
            }
            let waiting = tests
                .iter()
                .filter(|test| test.contains(&says_to_start_it))
                .count();
            assert_eq!(
                waiting,
                filters.len(),
                "Name in the command of {} each ignored test that says to start it, or that test never runs",
                job.name
            );
        }
        Ok(())
    }

    #[test]
    fn focused_jobs_have_names_of_their_own_and_the_test_job_takes_a_target() {
        let mut names = std::collections::BTreeSet::from([
            check().name,
            owner_checks::lint().name,
            owner_checks::tests_of_a_package().name,
        ]);
        for job in cargo_jobs() {
            assert!(
                names.insert(job.name.clone()),
                "Give {} a unique job name distinct from every check",
                job.name
            );
        }
        assert!(
            names.contains(&test_target::job_target().job),
            "Offer the job whose target test_target checks, or a session cannot run one test file"
        );
    }

    #[test]
    fn the_worker_is_pinned_to_one_model() {
        assert!(
            arm::names_one_model(CLAUDE_MODEL),
            "CLAUDE_MODEL is {CLAUDE_MODEL:?}, an alias the provider can point at another model between two sessions of one unit: write a full model id, such as claude-opus-5-6"
        );
        for alias in [
            "opus",
            "sonnet",
            "default",
            "claude-opus",
            "claude-opus-latest",
            "claude-opus/../../elsewhere-5",
        ] {
            assert!(!arm::names_one_model(alias), "{alias} pins nothing");
        }
        assert!(arm::names_one_model("claude-haiku-5-5-20260901"));
    }
}
