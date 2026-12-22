mod active;
mod arm;
mod experiment;
mod flaky_tests;
mod goal_commands;
mod intake;
mod issue_work;
mod judge_changes;
mod lists;
mod lock;
mod observed;
mod offered;
mod overlap;
mod passing_faults;
mod propose;
mod providers;
mod red_base;
mod red_tip;
mod rules;
mod tell_owner;
mod test_target;
mod trial;
mod trial_run;
mod worker;

use std::process::{Command, ExitCode};

use wf::{Factory, Gh, IssueQueue, Run, RunCheck, SignedDuration, WordsFrom};

use crate::intake::readiness;
use crate::issue_work::NO_NEW_FAILURES;
#[cfg(test)]
use crate::issue_work::rounds::work_of;
#[cfg(test)]
use crate::issue_work::{
    ASSIGNMENT, GATE_PASSED, assignment, gate, maintain_with, post_status, resolvers,
};
use crate::providers::CodexShare;
use crate::red_base::RedBase;
use crate::trial::Trial;

const READY: &str = "wf-ready";
const READINESS: &[&[readiness::Question]] = &[readiness::GENERAL, readiness::HOUSE];
const WORDS_FROM: WordsFrom = WordsFrom::SignedInAccount;
const KIND: &str = "issue";
const PREVIOUS: &str = "previous.json";
const GATE_STATUS: &str = "wfactory/xtask";
const STACK_GATE_MEMORY: u64 = 8 << 30;
const MAX_SESSIONS: u32 = 40;
const PROOF_NO_VERDICT: u8 = 75;
const CLAUDE_MODEL: &str = "claude-opus-5-6";

fn settings() -> Result<(Option<CodexShare>, RedBase), String> {
    Ok((CodexShare::from_env()?, RedBase::from_env()?))
}

fn main() -> ExitCode {
    match factory_asked_for() {
        Ok(factory) => offered::exit_code(factory.main()),
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::FAILURE
        }
    }
}

fn factory_asked_for() -> Result<Factory, String> {
    let (share, red_base) = settings()?;
    let factory = match Trial::from_env()? {
        Some(trial) => trial.factory(),
        None => usual_factory()?,
    };
    let factory = match share {
        Some(share) => share.register(factory),
        None => factory,
    };
    Ok(offered::register(red_base.register(factory)))
}

fn usual_factory() -> Result<Factory, String> {
    let factory = Factory::new("wfactory")
        .gh(github())
        .built_from("crates/harness/Cargo.toml", env!("CARGO_BIN_NAME"))
        .requires("claude")
        .worker(worker::claude())
        .max_sessions(MAX_SESSIONS)
        .ground_rules(rules::text())
        .owner_check(check())
        .issue_lane("issues", QUEUE)
        .every("issue-needs", SignedDuration::from_mins(1), |hand| {
            hand.issue_needs(QUEUE)
        })
        .every(
            "look-past-a-red-tip",
            SignedDuration::from_mins(1),
            red_tip::look_for_a_new_tip,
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
        .stack_lander_resolves_with(resolvers().map_err(|why| why.to_string())?);
    Ok(parts(factory))
}

fn parts(mut factory: Factory) -> Factory {
    factory = offered_to_sessions(factory);
    factory = active::register(factory);
    factory = cases::register(factory);
    factory = follow_ups::register(factory);
    factory = goal_commands::register(factory);
    factory = mining::register(factory, &owner_job_names());
    factory = experiment::register(factory);
    factory = trial_run::register(factory);
    factory = cost::register(factory);
    factory = factory.command_with_exit_code(proof::command(), PROOF_NO_VERDICT, prove);
    factory = flaky_tests::register(factory);
    factory = overlap::register(factory);
    factory = propose::register(factory);
    factory
}

fn prove(matches: &wf::clap::ArgMatches, _: &mut wf::Hand<'_>) -> wf::anyhow::Result<ExitCode> {
    proof::run(matches).map(ExitCode::from)
}

fn offered_to_sessions(factory: Factory) -> Factory {
    cargo_jobs()
        .into_iter()
        .fold(factory, Factory::owner_job)
        .job_target(test_target::job_target())
        .tool(tell_owner::tool())
}

fn owner_job_names() -> Vec<String> {
    cargo_jobs().into_iter().map(|job| job.name).collect()
}

fn cargo_jobs() -> Vec<Run> {
    [
        (test_target::TEST_JOB, "test"),
        ("build", "build --workspace --all-targets"),
        ("clippy", "clippy --workspace --all-targets -- -D warnings"),
        (
            "land_fifty",
            "test -p lane --test script_landing -- --ignored",
        ),
    ]
    .into_iter()
    .map(|(name, args)| Run {
        name: name.into(),
        command: std::iter::once("cargo")
            .chain(args.split_whitespace())
            .map(String::from)
            .collect(),
        ..Run::from(&check())
    })
    .collect()
}

fn github() -> Gh {
    Gh {
        words_from: WORDS_FROM,
        ..Gh::default()
    }
}

fn github_repo(origin: &str) -> Option<&str> {
    let path = [
        "git@github.com:",
        "https://github.com/",
        "ssh://git@github.com/",
    ]
    .into_iter()
    .find_map(|prefix| origin.trim().strip_prefix(prefix))?
    .trim_end_matches('/');
    let repo = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = repo.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/')).then_some(repo)
}

const QUEUE: IssueQueue = IssueQueue {
    label: READY,
    kind: KIND,
    repository: |root| {
        let origin = Command::new("git")
            .current_dir(root)
            .args(["remote", "get-url", "origin"])
            .output()
            .map_err(|e| e.to_string())?;
        github_repo(&String::from_utf8_lossy(&origin.stdout))
            .map(str::to_owned)
            .ok_or_else(|| "Set origin to this checkout's GitHub SSH or HTTPS URL".to_owned())
    },
    prerequisites: None,
    holds: Some(red_tip::holds),
};

fn stack_gate() -> RunCheck {
    RunCheck {
        command: ["cargo", "--locked", "xtask", "check"]
            .map(String::from)
            .into(),
        memory_max: Some(STACK_GATE_MEMORY),
        memory_needed: Some(STACK_GATE_MEMORY),
        ..check()
    }
}

fn check() -> RunCheck {
    RunCheck {
        name: String::from("xtask_check"),
        command: ["cargo", "xtask", "check"].map(String::from).into(),
        time_limit: SignedDuration::from_mins(30),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_follow_the_checkout_even_in_a_fork() {
        for origin in [
            "git@github.com:fork/repo.git\n",
            "https://github.com/fork/repo/",
            "ssh://git@github.com/fork/repo.git",
        ] {
            assert_eq!(github_repo(origin), Some("fork/repo"));
        }
        for origin in [
            "file:///fork/repo",
            "https://github.com/owner",
            "https://github.com/owner/repo/other",
        ] {
            assert_eq!(github_repo(origin), None);
        }
    }

    #[test]
    fn the_stack_lander_settles_conflicts_with_the_resolvers_a_lane_uses() -> wf::anyhow::Result<()>
    {
        let factory = usual_factory().map_err(wf::anyhow::Error::msg)?;
        assert_eq!(factory.stack_lander_resolvers(), resolvers()?);
        Ok(())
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
    fn focused_jobs_have_names_of_their_own_and_the_test_job_takes_a_target() {
        let mut names = std::collections::BTreeSet::from([check().name]);
        for job in cargo_jobs() {
            assert!(
                names.insert(job.name.clone()),
                "Give {} a unique job name distinct from the gate",
                job.name
            );
        }
        assert!(
            names.contains(&test_target::job_target().job),
            "Offer the job whose target test_target checks, or a session cannot run one test file"
        );
    }

    fn names_one_model(id: &str) -> bool {
        let parts: Vec<&str> = id.split('-').collect();
        matches!(parts[..], ["claude", family, .., version]
            if family.starts_with(|first: char| first.is_ascii_lowercase())
                && !version.is_empty()
                && version.chars().all(|digit| digit.is_ascii_digit()))
    }

    #[test]
    fn the_worker_is_pinned_to_one_model() {
        assert!(
            names_one_model(CLAUDE_MODEL),
            "CLAUDE_MODEL is {CLAUDE_MODEL:?}, an alias the provider can point at another model between two sessions of one unit: write a full model id, such as claude-opus-5-6"
        );
        for alias in [
            "opus",
            "sonnet",
            "default",
            "claude-opus",
            "claude-opus-latest",
        ] {
            assert!(!names_one_model(alias), "{alias} pins nothing");
        }
        assert!(names_one_model("claude-haiku-5-5-20260901"));
    }
}
