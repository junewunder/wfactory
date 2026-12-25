use std::collections::BTreeSet;

use lane::{GithubRead, IssueRef};
use serde::Deserialize;
use wf::report::shell::Simple;
use wf::report::{READ_TOOL, read_path};

use crate::calls::{Call, Calls};

pub const ASSIGNMENT_FILES: [&str; 2] = ["assignment.json", "issue.json"];

const SEARCHES_A_FILE: [&str; 4] = ["jq", "grep", "rg", "awk"];
const GH_FLAGS_WITH_A_VALUE: [&str; 5] = ["--json", "-q", "--jq", "-t", "--template"];
const GH_REPO_FLAGS: [&str; 2] = ["-R", "--repo"];

#[derive(Deserialize)]
struct GithubReadInput {
    kind: GithubRead,
    number: u64,
}

#[derive(Debug, PartialEq, Eq)]
struct ViewedIssue {
    repo: Option<String>,
    number: u64,
}

impl ViewedIssue {
    fn is(&self, issue: &IssueRef) -> bool {
        self.number == issue.number
            && self
                .repo
                .as_ref()
                .is_none_or(|repo| repo.eq_ignore_ascii_case(&issue.repo))
    }
}

pub(crate) fn rereads<'a>(calls: &Calls, before_first_edit: &[&'a Call]) -> Vec<&'a Call> {
    let mut read = BTreeSet::new();
    before_first_edit
        .iter()
        .copied()
        .filter(|call| {
            let mut units = units_whose_assignment_is_read(calls, call);
            let read_before = !units.is_disjoint(&read);
            read.append(&mut units);
            read_before
        })
        .collect()
}

fn units_whose_assignment_is_read(calls: &Calls, call: &Call) -> BTreeSet<i64> {
    let tool = call.logged.tool.as_str();
    if tool == lane::served_name(lane::READ_INPUTS_TOOL) {
        return call.unit_held.into_iter().collect();
    }
    let units = calls.units_of(call.session);
    let unit_of = |is_the_one: &dyn Fn(&IssueRef) -> bool| {
        call.unit_held
            .iter()
            .chain(&units)
            .find(|unit| calls.unit_issues.get(unit).is_some_and(is_the_one))
            .copied()
    };
    if tool == lane::served_name(lane::GITHUB_READ_TOOL) {
        return serde_json::from_str(&call.logged.input)
            .ok()
            .filter(|asked: &GithubReadInput| asked.kind == GithubRead::Issue)
            .and_then(|asked| unit_of(&|issue| issue.number == asked.number))
            .into_iter()
            .collect();
    }
    if tool == READ_TOOL {
        return read_path(&call.logged.input)
            .filter(|path| is_the_gathered_file(calls, call, path))
            .and(call.unit_held)
            .into_iter()
            .collect();
    }
    call.pipelines_besides_submit
        .iter()
        .flat_map(|pipeline| &pipeline.commands)
        .filter_map(|simple| {
            if reads_the_gathered_file(calls, call, simple) {
                return call.unit_held;
            }
            let viewed = issue_viewed(&simple.program_and_arguments())?;
            unit_of(&|issue| viewed.is(issue))
        })
        .collect()
}

fn is_the_gathered_file(calls: &Calls, call: &Call, path: &str) -> bool {
    let path = calls.in_work_tree(call, path);
    ASSIGNMENT_FILES
        .iter()
        .any(|name| path == format!("{}/{name}", lane::GATHERED_DIR))
}

fn reads_the_gathered_file(calls: &Calls, call: &Call, simple: &Simple) -> bool {
    if let Some(script) = simple.inline_script() {
        return ASSIGNMENT_FILES.iter().any(|name| {
            script
                .code
                .contains(&format!("{}/{name}", lane::GATHERED_DIR))
        });
    }
    let words = simple.program_and_arguments();
    let searched = match words.split_first() {
        Some((program, arguments)) if SEARCHES_A_FILE.contains(program) => arguments,
        _ => &[],
    };
    simple
        .reads()
        .iter()
        .map(String::as_str)
        .chain(searched.iter().copied())
        .any(|path| is_the_gathered_file(calls, call, path))
}

fn issue_viewed(words: &[&str]) -> Option<ViewedIssue> {
    let (&"gh", arguments) = words.split_first()? else {
        return None;
    };
    let mut repo = None;
    let mut operands = Vec::new();
    let mut arguments = arguments.iter().copied();
    while let Some(word) = arguments.next() {
        if GH_REPO_FLAGS.contains(&word) {
            repo = arguments.next();
        } else if let Some(named) = word
            .strip_prefix("--repo=")
            .or_else(|| word.strip_prefix("-R"))
        {
            repo = Some(named);
        } else if GH_FLAGS_WITH_A_VALUE.contains(&word) {
            arguments.next();
        } else if !word.starts_with('-') {
            operands.push(word);
        }
    }
    let ["issue", "view", asked] = operands[..] else {
        return None;
    };
    let without_host = |repo: &str| repo.trim_start_matches("github.com/").to_owned();
    match asked.split_once("://") {
        Some((_, address)) => {
            let (_, path) = address.split_once('/')?;
            let (repo, rest) = path.split_once("/issues/")?;
            let digits = rest.split(['#', '?', '/']).next()?;
            Some(ViewedIssue {
                repo: Some(repo.to_owned()),
                number: digits.parse().ok()?,
            })
        }
        None => Some(ViewedIssue {
            repo: repo.map(without_host),
            number: asked.trim_start_matches('#').parse().ok()?,
        }),
    }
}

#[cfg(test)]
mod tests {
    use lane::IssueRef;
    use wf::report::shell::pipelines;

    use super::issue_viewed;

    #[test]
    fn gh_issue_view_names_the_issue_by_number_or_address_and_its_repository_by_flag() {
        let own = IssueRef {
            repo: String::from("o/r"),
            number: 42,
        };
        let views = |command: &str| {
            pipelines(command)[0].commands.iter().any(|simple| {
                issue_viewed(&simple.program_and_arguments()).is_some_and(|viewed| viewed.is(&own))
            })
        };
        for own in [
            "gh issue view 42",
            "GH_PAGER=cat gh issue view '#42' --comments | head",
            "gh issue view --json title,body -q .body 42",
            "gh issue view 42 -R o/r",
            "gh issue -R O/r view 42",
            "gh issue view 42 --repo=github.com/o/r",
            "gh issue view https://github.com/o/r/issues/42#issuecomment-1",
        ] {
            assert!(views(own), "{own}");
        }
        for other in [
            "gh issue view 43",
            "gh issue view 42 --repo o/other",
            "gh issue view https://github.com/o/other/issues/42",
            "gh issue view 43 --json 42",
            "gh pr view 42",
            "gh issue list",
            "echo gh issue view 42",
        ] {
            assert!(!views(other), "{other}");
        }
    }
}
