use lane::{GithubRead, IssueRef};
use serde::Deserialize;
use wf::report::shell::Simple;
use wf::report::{READ_TOOL, read_path};

use crate::calls::{Call, Calls};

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AssignmentFiles {
    #[default]
    EveryGathered,
    Named(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Whole,
    File(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Fetched {
    unit: i64,
    part: Part,
}

impl AssignmentFiles {
    pub fn named(names: &[String]) -> AssignmentFiles {
        if names.is_empty() {
            return AssignmentFiles::EveryGathered;
        }
        AssignmentFiles::Named(names.to_vec())
    }

    fn part(&self, name: &str) -> Option<Part> {
        match self {
            AssignmentFiles::EveryGathered => {
                (!name.is_empty()).then(|| Part::File(name.to_owned()))
            }
            AssignmentFiles::Named(names) => names
                .iter()
                .any(|named| named == name)
                .then_some(Part::Whole),
        }
    }

    fn part_at(&self, path: &str) -> Option<Part> {
        let name = path.strip_prefix(lane::GATHERED_DIR)?.strip_prefix('/')?;
        self.part(name)
    }

    fn parts_in_code(&self, code: &str) -> Vec<Part> {
        let gathered = format!("{}/", lane::GATHERED_DIR);
        let after = || code.split(gathered.as_str()).skip(1);
        match self {
            AssignmentFiles::EveryGathered => after()
                .filter_map(|rest| rest.split(ends_a_path).next())
                .filter_map(|name| self.part(name))
                .collect(),
            AssignmentFiles::Named(names) => after()
                .any(|rest| names.iter().any(|name| rest.starts_with(name.as_str())))
                .then_some(Part::Whole)
                .into_iter()
                .collect(),
        }
    }
}

fn ends_a_path(letter: char) -> bool {
    letter.is_whitespace() || "'\"`()[]{},;:|&<>\\".contains(letter)
}

impl Fetched {
    fn again(&self, earlier: &Fetched) -> bool {
        self.unit == earlier.unit
            && (self.part == earlier.part
                || self.part == Part::Whole
                || earlier.part == Part::Whole)
    }
}

pub(crate) fn rereads<'a>(calls: &Calls, before_first_edit: &[&'a Call]) -> Vec<&'a Call> {
    let mut read: Vec<Fetched> = Vec::new();
    before_first_edit
        .iter()
        .copied()
        .filter(|call| {
            let fetched = assignments_fetched(calls, call);
            let read_before = fetched
                .iter()
                .any(|fetched| read.iter().any(|earlier| fetched.again(earlier)));
            read.extend(fetched);
            read_before
        })
        .collect()
}

fn assignments_fetched(calls: &Calls, call: &Call) -> Vec<Fetched> {
    let whole = |unit| Fetched {
        unit,
        part: Part::Whole,
    };
    let of_the_unit_held = |part| call.unit_held.map(|unit| Fetched { unit, part });
    let tool = call.logged.tool.as_str();
    if tool == lane::served_name(lane::READ_INPUTS_TOOL) {
        return call.unit_held.map(whole).into_iter().collect();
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
            .map(whole)
            .into_iter()
            .collect();
    }
    if tool == READ_TOOL {
        return read_path(&call.logged.input)
            .and_then(|path| gathered_part(calls, call, &path))
            .and_then(of_the_unit_held)
            .into_iter()
            .collect();
    }
    call.pipelines_besides_submit
        .iter()
        .flat_map(|pipeline| &pipeline.commands)
        .flat_map(|simple| {
            let viewed = || {
                let viewed = issue_viewed(&simple.program_and_arguments())?;
                unit_of(&|issue| viewed.is(issue)).map(whole)
            };
            let parts = gathered_parts_read(calls, call, simple);
            if parts.is_empty() {
                return viewed().into_iter().collect();
            }
            parts
                .into_iter()
                .filter_map(of_the_unit_held)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn gathered_part(calls: &Calls, call: &Call, path: &str) -> Option<Part> {
    calls
        .assignment_files
        .part_at(&calls.in_work_tree(call, path))
}

fn gathered_parts_read(calls: &Calls, call: &Call, simple: &Simple) -> Vec<Part> {
    if let Some(script) = simple.inline_script() {
        return calls.assignment_files.parts_in_code(&script.code);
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
        .filter_map(|path| gathered_part(calls, call, path))
        .collect()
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
