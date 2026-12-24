use std::path::Path;

use super::{Served, Server};

const GITHUB_READ_RULE: &str = "Read GitHub issues, pull requests and failed job logs with `github_read`. Running `gh` in the shell bypasses the wait every factory shares when GitHub limits calls.";
const MESSAGE_RULE: &str = "The person who runs this factory may write to you while you work: their text then comes in front of the answer of one of these tools, headed \"Message from\". It is theirs, so follow it.";
const HAND_OVER_RULE: &str = "Never merge a pull request yourself, with `gh pr merge`, a push or on GitHub: call hand_over with its number once it is ready. The stack lander checks it with the others and lands it, so it needs no full check first, while a merge by hand throws away the check the stack lander is running.";

pub fn unheard(instructions: &str) -> String {
    format!(
        "This session began before its harness was built, so it has not heard what the harness tells a session at its start:\n{instructions}"
    )
}

impl Server<'_> {
    pub(super) fn instructions(&self) -> String {
        match &self.session {
            Served::Lane(scope) => format!(
                "The harness's tools for unit {} ({}) at attempt {}. End the {} with submit.\n{MESSAGE_RULE}\n{GITHUB_READ_RULE}",
                scope.unit.id,
                scope.unit.title,
                scope.attempt,
                scope.submitter.kind()
            ),
            Served::Owner(owner) => owner.instructions.clone(),
        }
    }
}

pub struct OwnerRules<'a> {
    pub factory: &'a str,
    pub state_dir: &'a Path,
    pub command: &'a str,
    pub jobs: &'a [lane::Run],
    pub checks: &'a [lane::OwnerCheck],
    pub ground_rules: &'a [String],
    pub takes: Takes,
    pub other_code: Option<String>,
    pub hands_over: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    NoPrograms,
    NoSessionId,
    Units,
}

pub fn holds_line(claim: &tracker::Claim) -> String {
    format!(
        "This session holds unit {} ({}) at attempt {}: call take with no unit to see what its program asks.",
        claim.unit.id, claim.unit.title, claim.attempt
    )
}

pub fn owner_instructions(rules: &OwnerRules<'_>) -> String {
    let heavy = match rules.jobs {
        [] => String::from(
            "A heavy command run here takes memory and slots the lanes count on, and this factory names none to start as a job: ask the owner before one.",
        ),
        jobs => format!(
            "Start a heavy command with start_job rather than in Bash, so the machine's memory and slots hold for everyone: {}.",
            jobs.iter()
                .map(|run| run.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let mut lines = vec![
        format!(
            "This is the repo of the wfactory factory {}, in a session its owner started.",
            rules.factory
        ),
        format!(
            "Lanes may be working right now, each in a work tree of its own: leave those, the state directory {} and the git refs under refs/wf/ alone.",
            rules.state_dir.display()
        ),
        heavy,
        GITHUB_READ_RULE.to_owned(),
        format!(
            "Jobs fill memory, not cores: once a fan-out is past its settle time, idle cores with nothing waiting in `{0} job room` mean wider or more jobs are yours to start, and a job refused or waiting while memory is available is a fault to fix then, not a status to report. `{0} job start --wait 8h` waits for room itself: never write a loop around start.",
            rules.command
        ),
        format!(
            "A slow command whose result depends only on its inputs, run again and again, belongs in the cache: the factory's code keeps it under a key wf hashes, and `{} cache --help` says how.",
            rules.command
        ),
        format!(
            "The factory's own commands: run `{} --help`.",
            rules.command
        ),
    ];
    if let Some(other_code) = &rules.other_code {
        lines.insert(1, other_code.clone());
    }
    if !rules.checks.is_empty() {
        lines.push(format!(
            "To judge a change made outside any unit, call run_check: it runs a check on this checkout as it stands and answers pass or fail. Call needed_checks to see which the change calls for, and verified for what did and did not pass on these files before you say the work is checked. The checks: {}.",
            rules
                .checks
                .iter()
                .map(|check| check.run.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if rules.hands_over {
        lines.push(String::from(HAND_OVER_RULE));
    }
    match rules.takes {
        Takes::NoPrograms => {}
        Takes::NoSessionId => lines.push(String::from(
            "This session cannot take one of the factory's units: neither T3CODE_THREAD_ID nor CLAUDE_CODE_SESSION_ID is set where its server runs.",
        )),
        Takes::Units => lines.push(String::from(
            "To work one of the factory's units in this session, call take with its id or key: the factory claims it for this session and runs its program here, and the program asks for the work through take and submit, then checks and lands it as it would a lane's.",
        )),
    }
    if !rules.ground_rules.is_empty() {
        lines.push(String::new());
        lines.extend(rules.ground_rules.iter().cloned());
    }
    lines.join("\n")
}

pub fn some_variables_missing(unit: bool, attempt: bool, effect: bool) -> String {
    let named = [
        (lane::WF_UNIT, unit),
        (lane::WF_ATTEMPT, attempt),
        (lane::WF_EFFECT, effect),
    ];
    let list = |set: bool| {
        named
            .iter()
            .filter(|(_, is_set)| *is_set == set)
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(" and ")
    };
    format!(
        "mcp has {} set but not {}: a lane's session sets all three and an owner's session none, so this one lost some",
        list(true),
        list(false)
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{OwnerRules, owner_instructions, some_variables_missing};

    #[test]
    fn a_factory_with_no_jobs_and_no_text_of_its_own_gets_wfs_lines_alone() {
        let said = owner_instructions(&OwnerRules {
            factory: "plain",
            state_dir: Path::new("/repo/.wf"),
            command: "plain",
            jobs: &[],
            checks: &[],
            ground_rules: &[],
            takes: super::Takes::NoPrograms,
            other_code: None,
            hands_over: false,
        });
        assert_eq!(
            said.lines().collect::<Vec<_>>(),
            [
                "This is the repo of the wfactory factory plain, in a session its owner started.",
                "Lanes may be working right now, each in a work tree of its own: leave those, the state directory /repo/.wf and the git refs under refs/wf/ alone.",
                "A heavy command run here takes memory and slots the lanes count on, and this factory names none to start as a job: ask the owner before one.",
                "Read GitHub issues, pull requests and failed job logs with `github_read`. Running `gh` in the shell bypasses the wait every factory shares when GitHub limits calls.",
                "Jobs fill memory, not cores: once a fan-out is past its settle time, idle cores with nothing waiting in `plain job room` mean wider or more jobs are yours to start, and a job refused or waiting while memory is available is a fault to fix then, not a status to report. `plain job start --wait 8h` waits for room itself: never write a loop around start.",
                "A slow command whose result depends only on its inputs, run again and again, belongs in the cache: the factory's code keeps it under a key wf hashes, and `plain cache --help` says how.",
                "The factory's own commands: run `plain --help`.",
            ]
        );
    }

    #[test]
    fn an_owners_session_reads_second_that_its_server_is_of_other_code() {
        let said = owner_instructions(&OwnerRules {
            factory: "plain",
            state_dir: Path::new("/repo/.wf"),
            command: "plain",
            jobs: &[],
            checks: &[],
            ground_rules: &[],
            takes: super::Takes::NoPrograms,
            other_code: Some(String::from("This server is of other code.")),
            hands_over: false,
        });
        assert_eq!(said.lines().nth(1), Some("This server is of other code."));
    }

    #[test]
    fn an_owners_session_hands_over_instead_of_merging_only_where_a_stack_lander_lands() {
        for hands_over in [true, false] {
            let said = owner_instructions(&OwnerRules {
                factory: "plain",
                state_dir: Path::new("/repo/.wf"),
                command: "plain",
                jobs: &[],
                checks: &[],
                ground_rules: &[],
                takes: super::Takes::NoPrograms,
                other_code: None,
                hands_over,
            });
            let told = said.contains("Never merge a pull request yourself")
                && said.contains("call hand_over");
            assert_eq!(told, hands_over, "{said}");
        }
    }

    #[test]
    fn a_start_with_some_variables_names_the_ones_missing() {
        assert_eq!(
            some_variables_missing(true, true, false),
            "mcp has WF_UNIT and WF_ATTEMPT set but not WF_EFFECT: a lane's session sets all three and an owner's session none, so this one lost some"
        );
        assert!(
            some_variables_missing(false, false, true)
                .starts_with("mcp has WF_EFFECT set but not WF_UNIT and WF_ATTEMPT")
        );
    }
}
