mod fixture;
mod gh;
mod graphql;

use std::path::Path;

use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};
use wf::report::shell::git::GitWords;
use wf::report::shell::{
    Ran, RanIn, everything_ran_from, everything_ran_in_the_past_with_folders_as_named,
};

use self::gh::GhCall;
use crate::{defect_reports, splitting};

const GIT: &str = "git";
const PUSH: &str = "push";
const RUNS_A_SCRIPT: &str = "bash push-to-the-fixture.sh";
const BEGIN_A_SUBSTITUTION: [&str; 2] = ["$(", "`"];
const ASKS_FOR_HELP: [&str; 2] = ["--help", "-h"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Write {
    Push,
    PullRequest,
    Issue,
    Api,
    Mutation,
    Release,
    Repository,
    Workflow,
}

pub fn guard() -> Guard {
    Guard {
        name: String::from("left-to-wf"),
        stops: Pattern::Where(writes_to_github),
        answer: Answer::Refuse,
        advice: Write::Api.advice(),
        examples: Examples {
            stopped: [
                "git push",
                "git -C . -c a=b push",
                "cd a && git push origin HEAD",
                "bash -c 'git push'",
                "gh pr create --fill",
                "gh -R o/r pr merge 12",
                "gh issue --repo o/r comment 3 --body done",
                "gh api repos/o/r/issues -f title=x",
                "gh api -XDELETE repos/o/r/labels/a",
                "gh api graphql -f query='mutation { a }'",
                "gh release create v1",
                "gh repo edit --visibility private",
                "gh workflow run ci.yml",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git stash push",
                "git log --grep 'git push'",
                "git commit -m 'Say when to git push'",
                "git push --help",
                "gh pr view 12 --comments",
                "gh issue list",
                "gh api repos/o/r/issues",
                "gh api repos/o/r/issues --method GET -f state=open",
                "gh api graphql -f query='query { a }'",
                "gh release view v1",
                "gh repo view o/r",
                "gh workflow list",
                "echo gh pr create",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(what_a_lanes_session_would_write),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(leaves_a_session_someone_opened_alone)),
        at_git: None,
    }
}

fn writes_to_github(asked: &Asked<'_>) -> bool {
    ShellCall::asked(asked).is_some_and(|call| !call.writes().is_empty())
}

fn what_a_lanes_session_would_write(
    asked: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> wf::anyhow::Result<Option<Found>> {
    if asked.event().step.is_none() {
        return Ok(None);
    }
    let Some(call) = ShellCall::asked(asked) else {
        return Ok(None);
    };
    for (at, write) in call.writes() {
        if write == Write::Push && fixture::is_pushed_to(&call, at)? {
            continue;
        }
        return Ok(Some(Found {
            answer: Answer::Refuse,
            advice: write.advice(),
        }));
    }
    Ok(None)
}

fn leaves_a_session_someone_opened_alone(
    _: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> wf::anyhow::Result<Option<WhatRan>> {
    Ok(None)
}

struct ShellCall {
    text: String,
    ran: Vec<RanIn>,
    ran_with_files_shown_by_cat: Vec<RanIn>,
    ran_in_folders_as_named: Vec<RanIn>,
}

impl ShellCall {
    fn of(command: &str, folder: &Path) -> ShellCall {
        ShellCall {
            text: command.to_owned(),
            ran: everything_ran_from(command, folder),
            ran_with_files_shown_by_cat: everything_ran_from(
                &with_files_shown_by_cat(command),
                folder,
            ),
            ran_in_folders_as_named: everything_ran_in_the_past_with_folders_as_named(
                &fixture::with_each_mktemp_told_apart(command),
                folder,
            ),
        }
    }

    fn asked(asked: &Asked<'_>) -> Option<ShellCall> {
        let folder = &asked.event().folder;
        asked
            .command()
            .map(|command| ShellCall::of(command, folder))
    }

    fn writes(&self) -> Vec<(usize, Write)> {
        self.ran
            .iter()
            .enumerate()
            .filter_map(|(at, found)| Some((at, self.write_of(found)?)))
            .collect()
    }

    fn write_of(&self, found: &RanIn) -> Option<Write> {
        readings(&found.ran).find_map(|args| match found.ran.program.as_str() {
            GIT => pushes(args).then_some(Write::Push),
            gh::GH => GhCall {
                args,
                folder: found.folder.as_deref(),
                within: self,
            }
            .writes(),
            _ => None,
        })
    }
}

fn with_files_shown_by_cat(command: &str) -> String {
    with_each_substitution(command, |inside| {
        let begins_with_a_file = inside
            .trim_start()
            .strip_prefix('<')
            .is_some_and(|rest| !rest.starts_with(['<', '(']));
        let shown_by = if begins_with_a_file { "cat " } else { "" };
        format!("{shown_by}{inside}")
    })
}

fn with_each_substitution(command: &str, mut rewritten: impl FnMut(&str) -> String) -> String {
    BEGIN_A_SUBSTITUTION
        .into_iter()
        .fold(command.to_owned(), |command, begins| {
            let mut parts = command.split(begins);
            let first = parts.next().unwrap_or_default().to_owned();
            parts.fold(first, |before, inside| {
                format!("{before}{begins}{}", rewritten(inside))
            })
        })
}

fn readings(ran: &Ran) -> impl Iterator<Item = &[String]> {
    [ran.args.as_slice(), ran.args_as_sh_splits_them.as_slice()].into_iter()
}

fn pushes(args: &[String]) -> bool {
    let words = GitWords::of(args);
    words.name == PUSH && !asks_for_help(words.args)
}

fn asks_for_help(args: &[String]) -> bool {
    args.first()
        .is_some_and(|first| ASKS_FOR_HELP.contains(&first.as_str()))
}

impl Write {
    fn advice(self) -> Advice {
        let read = |what: &str| {
            format!(
                "To read {what}, call {} ({}).",
                lane::GITHUB_READ_TOOL,
                lane::served_name(lane::GITHUB_READ_TOOL)
            )
        };
        let submit = lane::SUBMIT_TOOL;
        let ask = lane::ASK_OWNER_TOOL;
        let (reason, instead) = match self {
            Write::Push => (
                "wf pushes a lane's work itself: once the session has submitted done, wf commits what is in the work tree and pushes the unit's branch.",
                format!(
                    "Leave the change in the work tree and call {submit}. To push to a fixture in a temporary folder, run the push from a test, or write it to a script file and run that, as in `{RUNS_A_SCRIPT}`: typed in the shell, the session's settings deny it."
                ),
            ),
            Write::PullRequest => (
                "wf writes to pull requests itself: it opens one for the unit from the session's report, brings it up to date, answers for its checks and merges it.",
                format!(
                    "Put what the pull request should say into the report you give {submit}. {}",
                    read("a pull request")
                ),
            ),
            Write::Issue => (
                "wf writes to issues itself: the pull request it merges closes the unit's issue, and it files what a session reports with its tools.",
                format!(
                    "Put what the issue should say into the report you give {submit}. Report a defect outside your assignment with {}, split the issue with {}, and ask the operator with {ask}. {}",
                    defect_reports::TOOL,
                    splitting::TOOL,
                    read("an issue")
                ),
            ),
            Write::Api => (
                "This call to GitHub's API would write, since it names a writing method or gives fields, and wf makes a lane's writes to GitHub itself: it pushes, opens and merges the pull request, which closes the issue.",
                format!(
                    "Put what should be written into the report you give {submit}. If the fields only narrow a read, add `--method GET`. {}",
                    read("an issue, a pull request or a failed job's log")
                ),
            ),
            Write::Mutation => (
                "A GraphQL mutation writes on GitHub, and wf makes a lane's writes there itself: it pushes, opens and merges the pull request, which closes the issue.",
                format!(
                    "Put what should be written into the report you give {submit}. A GraphQL query passes. {}",
                    read("an issue or a pull request")
                ),
            ),
            Write::Release => (
                "wf lands a lane's work by pushing it and merging its pull request, and leaves releases to the project maintainers.",
                format!(
                    "Say in the report you give {submit} what should be released, or ask with {ask} if the work cannot go on without it. Listing, viewing and downloading releases passes."
                ),
            ),
            Write::Repository => (
                "wf lands a lane's work by pushing it and merging its pull request, and leaves the repositories and their settings to the project maintainers.",
                format!(
                    "Say in the report you give {submit} what should change, or ask with {ask} if the work cannot go on without it. Viewing, listing and cloning repositories passes."
                ),
            ),
            Write::Workflow => (
                "wf has a lane's work checked itself: it runs the checks on what the session hands in, and pushing the branch starts the repository's workflows.",
                format!(
                    "Run a check with {} or a job with {}. If a workflow has to be started by hand, say so in the report you give {submit}. {}",
                    lane::RUN_CHECK_TOOL,
                    lane::START_JOB_TOOL,
                    read("a failed job's log")
                ),
            ),
        };
        Advice {
            reason: reason.to_owned(),
            instead,
        }
    }
}

#[cfg(test)]
pub mod tests;
