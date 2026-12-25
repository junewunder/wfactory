use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use store::Store;
use wf::{Cx, Gathered, Said, SignedDuration, Stop, UnitId, WorkerChoice, Workspace, json};

use crate::approach::Approach;
use crate::arm::{self, Arm, Session, Task, fill};
use crate::guide::CalledFor;
use crate::intake::Assignment;
use crate::issue_work::Given;

const PLANNERS: u32 = 3;
const REFUSALS_BEFORE_ANOTHER_LOOK: u32 = 2;

const SO_FAR: &str = "plans_so_far";
const TREE_AFTER: &str = "tree_after_planner";
const MADE: &str = "plans_made";
const BUILT_FROM: &str = "built_from_plans";

const PLAN: &str = "Plan how to resolve {issue}. Change nothing: another session builds it, from your plan or from one of the plans other agents make apart from you. Read the assignment and the code it touches. Do not ask the owner: where the issue leaves something open, say what you would pick and why. Submit done with the whole plan as the report, since nothing else you write is kept. Say how you would do it, naming the files, types and functions; what you would leave alone, and why; and how you would know that it works, naming the tests.";
const BUILD: &str = "Agents planned this issue apart from each other, and none saw another's plan: {plans}. Read every plan before you edit and check it against the code, then build the best one or join them. If this branch already holds work built from a plan, stay with that plan unless you are told below to look at the others. Begin your report with the line `Built from plan N.`, or `Built from plans N and M.` if you joined them, with the numbers in the files' names, and then say why.";
const LOOK_AGAIN: &str = "Reviews sent this work back {times}, so the plan it was built from may be what is wrong. Before you repair it, {look}. You may start over with one of them: `{start_over}` puts the work tree back as the base branch has it, and you build that plan from there. Otherwise repair what is here. Say in your report which you did and why.";
const FIX: &str = "If a review's findings are among what the pull request needs, the plan this work was built from may be what is wrong: before you repair it, {look}. A fix made since the pull request was opened may already have been built from another of them. You may start over with one: `{start_over}` puts the work tree back as the base branch has it, and you build that plan from there. Otherwise repair what is here. Say in your report which you did and why.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreePlans {
    pub planners: u32,
    pub time_limit: SignedDuration,
    plan: &'static str,
    build: &'static str,
    look_again: &'static str,
    fix: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Plan {
    planner: u32,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Made {
    issue_sha256: String,
    plans: Vec<Plan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Carried {
    plans: Vec<Plan>,
    built_from: Vec<u32>,
    refused: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "so_far", rename_all = "snake_case")]
enum SoFar {
    None,
    Carried(Carried),
    HeldByAnOwnersSession,
}

impl SoFar {
    fn with_no_more_refusals_than(self, fixes_asked: u32) -> SoFar {
        match self {
            SoFar::Carried(carried) => SoFar::Carried(Carried {
                refused: carried.refused.min(fixes_asked),
                ..carried
            }),
            SoFar::None | SoFar::HeldByAnOwnersSession => self,
        }
    }
}

#[derive(Debug, Clone)]
struct PlanFile {
    planner: u32,
    file: Gathered,
}

#[derive(Debug, Clone)]
pub struct Plans {
    words: ThreePlans,
    files: Vec<PlanFile>,
    built_from: Vec<u32>,
    refused: u32,
    looks_again: bool,
    start_over: String,
}

pub struct Asked<'a> {
    pub arm: &'a Arm,
    pub issue: &'a str,
    pub given: &'a Given,
    pub assignment: &'a Assignment,
    pub guides_called_for: &'a [CalledFor],
    pub worker: Option<WorkerChoice>,
    pub approach: &'a Approach,
}

pub enum Planned {
    Plans(Plans),
    TheOwnersSessionPlansItself,
    EveryPlannerDied { why: String },
}

impl ThreePlans {
    pub fn offered() -> ThreePlans {
        ThreePlans {
            planners: PLANNERS,
            time_limit: SignedDuration::from_mins(30),
            plan: PLAN,
            build: BUILD,
            look_again: LOOK_AGAIN,
            fix: FIX,
        }
    }

    pub fn asks(&self, issue: &str) -> String {
        fill(self.plan, &[("issue", issue)])
    }

    pub fn planned(
        &self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
        asked: &Asked<'_>,
    ) -> Result<Planned, Stop> {
        let issue_sha256 = issue_sha256(asked.assignment, asked.approach.last_refused());
        let refused_in_this_try = asked.approach.fixes_asked();
        let (state_dir, unit, attempt) = (cx.state_dir(), cx.unit(), cx.attempt());
        let so_far = cx.observe(workspace, SO_FAR, |_| {
            so_far(state_dir, unit, attempt, &issue_sha256)
                .map(|so_far| so_far.with_no_more_refusals_than(refused_in_this_try))
        })?;
        let carried = match so_far {
            SoFar::HeldByAnOwnersSession => return Ok(Planned::TheOwnersSessionPlansItself),
            SoFar::Carried(carried) => carried,
            SoFar::None => match self.made(cx, workspace, asked, issue_sha256)? {
                Ok(plans) => Carried {
                    plans,
                    built_from: Vec::new(),
                    refused: 0,
                },
                Err(why) => return Ok(Planned::EveryPlannerDied { why }),
            },
        };
        let mut files = Vec::new();
        for Plan { planner, text } in carried.plans {
            let file = cx.gather(workspace, &file_name(planner), |_| Ok::<_, String>(text))?;
            files.push(PlanFile { planner, file });
        }
        Ok(Planned::Plans(Plans {
            built_from: carried.built_from,
            refused: carried.refused,
            looks_again: carried.refused >= REFUSALS_BEFORE_ANOTHER_LOOK,
            ..self.handed(files, &cx.repo().remote, &cx.repo().branch)
        }))
    }

    fn handed(&self, files: Vec<PlanFile>, remote: &str, branch: &str) -> Plans {
        Plans {
            words: self.clone(),
            files,
            built_from: Vec::new(),
            refused: 0,
            looks_again: false,
            start_over: format!(
                "git restore --source=\"$(git merge-base HEAD {remote}/{branch})\" --staged --worktree :/"
            ),
        }
    }

    pub fn handed_with<E>(
        &self,
        placeholder: impl Fn(&str) -> Result<Gathered, E>,
    ) -> Result<Plans, E> {
        let files = (1..=self.planners)
            .map(|planner| {
                let file = placeholder(&file_name(planner))?;
                Ok(PlanFile { planner, file })
            })
            .collect::<Result<_, E>>()?;
        Ok(self.handed(files, "origin", "main"))
    }

    fn made(
        &self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
        asked: &Asked<'_>,
        issue_sha256: String,
    ) -> Result<Result<Vec<Plan>, String>, Stop> {
        let mut plans = Vec::new();
        let mut died = Vec::new();
        for planner in 1..=self.planners {
            let effort_set = asked.arm.effort_set(cx, asked.worker.clone())?;
            let mut ask = asked.arm.ask(Session {
                unit: cx.unit(),
                attempt: cx.attempt(),
                task: Task::Plan {
                    three_plans: self,
                    issue: asked.issue,
                },
                picked_worker: asked.worker.clone(),
                effort_set,
                issue: asked.given.issue.clone(),
                pictures: &asked.given.pictures,
                corrections: asked.given.corrections.clone(),
                previous: None,
                guides_called_for: asked.guides_called_for,
                plans: None,
            });
            ask.read_first
                .extend(asked.approach.earlier_tries().cloned());
            let said = cx.session(workspace, &ask)?;
            let (unit, attempt) = (cx.unit(), cx.attempt());
            cx.observe(workspace, TREE_AFTER, |tree| {
                let undone = put_back(&tree.path, &tree.head)?;
                if undone {
                    tracing::warn!(
                        name: "planner.changes_undone",
                        unit = unit.0,
                        attempt,
                        planner,
                        "planner.changes_undone"
                    );
                }
                Ok::<_, String>(undone)
            })?;
            match plan_in(said) {
                Ok(text) => plans.push(Plan { planner, text }),
                Err(why) => died.push(format!("planner {planner}: {why}")),
            }
        }
        if plans.is_empty() {
            return Ok(Err(format!(
                "no planner handed in a plan, so there is none to build from: {}",
                died.join("; ")
            )));
        }
        let (unit, attempt) = (cx.unit(), cx.attempt());
        let made = Made {
            issue_sha256,
            plans,
        };
        let Made { plans, .. } = cx.observe(workspace, MADE, |_| {
            tracing::info!(
                name: "plans.made",
                unit = unit.0,
                attempt,
                plans = made.plans.len(),
                died = died.join("; "),
                "plans.made"
            );
            Ok::<_, String>(made)
        })?;
        Ok(Ok(plans))
    }
}

impl Plans {
    pub fn files(&self) -> impl Iterator<Item = &Gathered> {
        self.files.iter().map(|plan| &plan.file)
    }

    pub fn before_building(&self) -> String {
        fill(self.words.build, &[("plans", &self.listed(|_| true))])
    }

    pub fn before_a_fix(&self) -> String {
        self.told_of_the_others(self.words.fix)
    }

    pub fn sent_back(&mut self) {
        self.refused += 1;
        self.looks_again = self.refused >= REFUSALS_BEFORE_ANOTHER_LOOK;
    }

    pub fn before_a_repair(&mut self, feedback: &str) -> String {
        if !std::mem::take(&mut self.looks_again) {
            return feedback.to_owned();
        }
        format!(
            "{}\n\n{feedback}",
            self.told_of_the_others(self.words.look_again)
        )
    }

    pub fn hear_which_was_built(
        &mut self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
        report: &str,
    ) -> Result<(), Stop> {
        let mut named = built_from(report);
        named.retain(|planner| self.files.iter().any(|plan| plan.planner == *planner));
        if named.is_empty() {
            return Ok(());
        }
        self.built_from = cx.observe(workspace, BUILT_FROM, |_| Ok::<_, String>(named))?;
        Ok(())
    }

    fn told_of_the_others(&self, words: &str) -> String {
        let was_not_built = |planner: u32| !self.built_from.contains(&planner);
        let others = self.listed(was_not_built);
        let look = if self.built_from.is_empty() || others.is_empty() {
            format!("read every plan again: {}", self.listed(|_| true))
        } else {
            format!("read what it was not built from: {others}")
        };
        fill(
            words,
            &[
                ("times", &times(self.refused)),
                ("look", &look),
                ("start_over", &self.start_over),
            ],
        )
    }

    fn listed(&self, wanted: impl Fn(u32) -> bool) -> String {
        self.files
            .iter()
            .filter(|plan| wanted(plan.planner))
            .map(|plan| format!("`{}`", plan.file.relative_path().display()))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn times(count: u32) -> String {
    match count {
        1 => String::from("once"),
        _ => format!("{count} times"),
    }
}

fn file_name(planner: u32) -> String {
    format!("plan-{planner}.md")
}

fn issue_sha256(assignment: &Assignment, last_refused: Option<&str>) -> String {
    let mut read = vec![assignment.title.as_str(), assignment.body.as_str()];
    read.extend(last_refused);
    arm::sha256(&json!(read).to_string())
}

fn plan_in(said: Said) -> Result<String, String> {
    let name = said.name();
    match said {
        Said::Done { report, .. } if report.trim().is_empty() => {
            Err(String::from("its plan is empty"))
        }
        Said::Done { report, .. } => Ok(report),
        Said::Lost { how } => Err(how),
        Said::Silent => Err(String::from("it ended without submitting")),
        Said::Cant { why, .. } | Said::HandsBack { why, .. } => Err(format!("{name}: {why}")),
        Said::Needs { question, .. } => Err(format!("{name}: {question}")),
        Said::Waits { report, .. } => Err(format!("{name}: {report}")),
    }
}

fn built_from(report: &str) -> Vec<u32> {
    let is_mark = |it: char| matches!(it, ' ' | '#' | '_' | '>' | '-');
    let named = report.lines().find_map(|line| {
        let line = line.replace(['*', '`'], "").to_ascii_lowercase();
        let after = line
            .trim_start_matches(is_mark)
            .strip_prefix("built from plan")?;
        Some(after.strip_prefix('s').unwrap_or(after).to_owned())
    });
    let mut numbers: Vec<u32> = named
        .unwrap_or_default()
        .split(['.', ':', ';', '('])
        .next()
        .unwrap_or_default()
        .split(|it: char| is_mark(it) || matches!(it, ',' | '&'))
        .filter(|word| !matches!(*word, "" | "and" | "plan"))
        .map_while(|word| word.parse().ok())
        .collect();
    numbers.sort_unstable();
    numbers.dedup();
    numbers
}

fn so_far(
    state_dir: &Path,
    unit: UnitId,
    attempt: u32,
    issue_sha256: &str,
) -> Result<SoFar, String> {
    let store = Store::open_to_read(&state_dir.join(wf::DATABASE_FILE))
        .map_err(|error| error.to_string())?;
    let conn = store.sql().map_err(|error| error.to_string())?;
    let holder: Option<String> = conn
        .query_row("SELECT holder FROM unit WHERE id = ?1", [unit.0], |row| {
            row.get(0)
        })
        .map_err(|error| error.to_string())?;
    if holder.is_some_and(|holder| lane::held_by_a_session(&holder)) {
        return Ok(SoFar::HeldByAnOwnersSession);
    }
    let mut built_from: Option<Vec<u32>> = None;
    for earlier in (1..attempt).rev() {
        if built_from.is_none() {
            built_from = lane::last_observed(conn, unit, earlier, BUILT_FROM)
                .map_err(|error| error.to_string())?;
        }
        let made: Option<Made> =
            lane::last_observed(conn, unit, earlier, MADE).map_err(|error| error.to_string())?;
        let Some(made) = made else {
            continue;
        };
        if made.issue_sha256 != issue_sha256 {
            return Ok(SoFar::None);
        }
        let refused = lane::fixes_asked(conn)
            .map_err(|error| error.to_string())?
            .iter()
            .filter(|asked| asked.unit == unit && asked.attempt >= i64::from(earlier))
            .count();
        return Ok(SoFar::Carried(Carried {
            plans: made.plans,
            built_from: built_from.unwrap_or_default(),
            refused: u32::try_from(refused).map_err(|error| error.to_string())?,
        }));
    }
    Ok(SoFar::None)
}

fn put_back(work_tree: &Path, start: &str) -> Result<bool, String> {
    let stands = git(work_tree, &["rev-parse", "HEAD"])?.trim() == start
        && git(work_tree, &["status", "--porcelain"])?.is_empty();
    if !stands {
        git(work_tree, &["reset", "-q", "--hard", start])?;
        git(work_tree, &["clean", "-q", "-f", "-d"])?;
    }
    Ok(!stands)
}

fn git(work_tree: &Path, args: &[&str]) -> Result<String, String> {
    let ran = Command::new("git")
        .current_dir(work_tree)
        .args(args)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !ran.status.success() {
        return Err(format!(
            "git {} failed in {}: {}",
            args.join(" "),
            work_tree.display(),
            String::from_utf8_lossy(&ran.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&ran.stdout).into_owned())
}

#[cfg(test)]
mod tests;
