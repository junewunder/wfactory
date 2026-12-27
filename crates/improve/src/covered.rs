use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use guides::Guide;
use lane::{Gh, Issues as OnGithub};
use machines::Machine;
use mining::{Call, Calls, Kind, NamedCommand, OfferKind, Offered, Pattern};
use wf::guard::{Example, Guard};
use wf::report::{BASH_TOOL, EDIT_TOOLS, read_path};
use wf::{Hand, Unit};

const MOST_SESSIONS_LOOKED_AT: usize = 50;

pub trait Issues {
    fn open_one_that_names(&self, name: &str) -> Option<String>;
    fn not_read(&self) -> Option<String>;
}

pub struct GithubIssues {
    issues: Option<OnGithub>,
    not_read: RefCell<Option<String>>,
}

pub struct Here<'a> {
    pub guards: &'a [Guard],
    pub offered: Offered,
    pub guides: Vec<Guide>,
    pub root: PathBuf,
    pub units: Vec<Unit>,
    pub issues: &'a dyn Issues,
}

impl GithubIssues {
    pub fn of(gh: &Gh, root: &Path) -> GithubIssues {
        match wf::github_repository(root) {
            Ok(repo) => GithubIssues {
                issues: Some(OnGithub::new(gh, root, &repo)),
                not_read: RefCell::default(),
            },
            Err(why) => GithubIssues {
                issues: None,
                not_read: RefCell::new(Some(why.to_string())),
            },
        }
    }
}

impl Issues for GithubIssues {
    fn open_one_that_names(&self, name: &str) -> Option<String> {
        if self.not_read.borrow().is_some() {
            return None;
        }
        look_for(name, self.issues.as_ref()?).unwrap_or_else(|error| {
            self.not_read.replace(Some(error.to_string()));
            None
        })
    }

    fn not_read(&self) -> Option<String> {
        self.not_read.borrow().clone()
    }
}

fn look_for(name: &str, issues: &OnGithub) -> Result<Option<String>, lane::Error> {
    let listed = issues.list(&format!("\"{name}\" in:title,body"))?;
    for issue in listed
        .iter()
        .filter(|issue| issue.title.contains(name) || issue.body.contains(name))
    {
        match issues.view(issue.number) {
            Ok(issue) if issue.is_open() => {
                return Ok(Some(format!(
                    "the open issue {:?} (#{})",
                    issue.title, issue.number
                )));
            }
            Ok(_) | Err(lane::Error::IssueByOthers { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

pub fn offered_in(hand: &Hand<'_>) -> Offered {
    let named = |name: &str, command: &[String]| NamedCommand {
        name: name.to_owned(),
        command: command.to_vec(),
    };
    Offered {
        checks: hand
            .operator_checks()
            .iter()
            .map(|check| named(&check.run.name, &check.run.command))
            .collect(),
        jobs: hand
            .operator_jobs()
            .iter()
            .map(|job| named(&job.name, &job.command))
            .collect(),
        inputs: Vec::new(),
    }
}

impl Here<'_> {
    pub fn covers(
        &self,
        pattern: &Pattern<'_>,
        calls: &Calls,
        offered: &Offered,
    ) -> anyhow::Result<Option<String>> {
        let looked_at = pattern.one_call_of_each_session(MOST_SESSIONS_LOOKED_AT);
        if let Some(guard) = self.guard_that_stops(pattern, &looked_at) {
            return Ok(Some(format!("the guard {guard}")));
        }
        if let Some(offered) = check_or_job_that_runs(offered, pattern, calls, &looked_at) {
            return Ok(Some(offered));
        }
        if let Some(guide) = self.guide_that_is_given(pattern, calls, &looked_at)? {
            return Ok(Some(format!("the guide {guide}")));
        }
        let names = BTreeSet::from([pattern.id(), pattern.name.clone()]);
        let unit = names.iter().find_map(|name| self.unit_that_names(name));
        Ok(unit.or_else(|| {
            names
                .iter()
                .find_map(|name| self.issues.open_one_that_names(name))
        }))
    }

    fn guard_that_stops(&self, pattern: &Pattern<'_>, looked_at: &[&Call]) -> Option<&str> {
        let names = pattern.names_of_its_draft();
        let judges_the_call_alone =
            |guard: &&Guard| guard.looks_again.is_none() || pattern.kind == Kind::Detour;
        let stops = |guard: &Guard, call: &Call| {
            example_of(call).is_some_and(|example| guard.matches_example(&example).unwrap_or(false))
        };
        let of_its_name = self.guards.iter().find(|guard| names.contains(&guard.name));
        of_its_name
            .or_else(|| {
                self.guards
                    .iter()
                    .filter(judges_the_call_alone)
                    .find(|guard| in_most(looked_at, |call| stops(guard, call)))
            })
            .map(|guard| guard.name.as_str())
    }

    fn guide_that_is_given(
        &self,
        pattern: &Pattern<'_>,
        calls: &Calls,
        looked_at: &[&Call],
    ) -> anyhow::Result<Option<String>> {
        let names = pattern.names_of_its_draft();
        if let Some(guide) = self.guides.iter().find(|guide| names.contains(&guide.name)) {
            return Ok(Some(guide.name.clone()));
        }
        if let Some(failed) = &pattern.failed_check {
            let printed = failed.printed.join("\n");
            let given = guides::for_a_failure(&self.root, &failed.check, printed.as_bytes())?;
            return Ok(given
                .into_iter()
                .find(|guide| {
                    guide
                        .failed
                        .as_ref()
                        .is_some_and(|failed| failed.output.is_some())
                })
                .map(|guide| guide.name));
        }
        let is_given = |guide: &Guide, call: &Call| {
            let top = Path::new("/");
            let folder = calls.directory(call).unwrap_or(top);
            let top = calls
                .workspaces
                .get(&call.session.key)
                .map(PathBuf::as_path)
                .filter(|work_tree| folder.starts_with(work_tree))
                .unwrap_or(folder);
            if call.logged.tool == BASH_TOOL {
                return guide.is_called_for_by_running(&call.logged.input, folder, top);
            }
            read_path(&call.logged.input).is_some_and(|path| {
                guide.is_called_for_by_reading(Path::new(&calls.in_work_tree(call, &path)))
            })
        };
        let covers = |guide: &&Guide| match pattern.kind {
            Kind::Read => guide.is_called_for_by_reading(Path::new(&pattern.title)),
            _ => in_most(looked_at, |call| is_given(guide, call)),
        };
        Ok(self.guides.iter().find(covers).map(|it| it.name.clone()))
    }

    fn unit_that_names(&self, name: &str) -> Option<String> {
        self.units
            .iter()
            .filter(|unit| !unit.state.is_final())
            .find(|unit| unit.title.contains(name) || unit.body.contains(name))
            .map(|unit| format!("the open unit {:?} (unit {})", unit.title, unit.id))
    }
}

fn check_or_job_that_runs(
    offered: &Offered,
    pattern: &Pattern<'_>,
    calls: &Calls,
    looked_at: &[&Call],
) -> Option<String> {
    let names = pattern.names_of_its_draft();
    let declared = [("check", &offered.checks), ("job", &offered.jobs)]
        .into_iter()
        .flat_map(|(what, all)| all.iter().map(move |one| (what, &one.name)))
        .find(|(_, name)| names.contains(*name));
    if let Some((what, name)) = declared {
        return Some(format!("the {what} {name}"));
    }
    if !matches!(pattern.kind, Kind::Command | Kind::Request) {
        return None;
    }
    let mut counted: BTreeMap<(OfferKind, String), usize> = BTreeMap::new();
    for call in looked_at {
        for used in calls.offered_ones_used_by(offered, call) {
            *counted.entry(used).or_default() += 1;
        }
    }
    counted
        .into_iter()
        .filter(|((kind, _), _)| pattern.kind == Kind::Command || *kind == OfferKind::Check)
        .find(|(_, sessions)| 2 * sessions > looked_at.len())
        .map(|((kind, name), _)| format!("the {} {name}", kind.as_str()))
}

fn in_most(looked_at: &[&Call], is_covered: impl Fn(&Call) -> bool) -> bool {
    let covered = looked_at.iter().filter(|call| is_covered(call)).count();
    2 * covered > looked_at.len()
}

fn example_of(call: &Call) -> Option<Example> {
    let tool = call.logged.tool.as_str();
    if call.input_was_cut {
        return None;
    }
    if tool == BASH_TOOL {
        return Some(Example::runs(&call.logged.input));
    }
    EDIT_TOOLS
        .contains(&tool)
        .then(|| read_path(&call.logged.input))
        .flatten()
        .map(|path| Example::edits(&path))
}
