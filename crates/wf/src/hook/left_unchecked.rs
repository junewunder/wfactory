mod own_calls;
mod own_commits;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use anyhow::Context;
use lane::{
    ALL_NEEDED, FilesOfRun, NeededCheck, OnTheseFiles, OwnerScope, PackagesUnread, RUN_CHECK_TOOL,
};
use machines::unit::State;
use store::Store;
use tracker::Tracker;

use super::hearing::{Ask, Asking, Failure, Surroundings, WaitForTheStore};
use super::kept::KeptForSession;
use super::still_held::served_as;
use super::{Answer, Event, Handler, Moment, StateDir};
use crate::commands::open_store_reporting_moves;
use crate::first_look::{ChangedBefore, WorkTree, changed_before_each, look_first};
use crate::hand::Hand;
use crate::session_server::ServedAs;
use own_calls::{OwnCalls, may_write};
use own_commits::{OwnCommits, commits_checked_out, differing};

pub const NAME: &str = "what the session left unchecked";
pub const HANDLER: Handler = Handler::WithoutStore(tell_the_agent);
const DIR: &str = "own-calls";
const LOOKS_FOR_AT_MOST: Duration = Duration::from_secs(2);
const FILES_NAMED: usize = 3;
const NOT_RUN: &str = "not run: no pass or failure is on record for these files";

pub fn concerns(event: &Event, state_dir: &StateDir) -> bool {
    if event.step.is_some() || event.session.is_empty() {
        return false;
    }
    let noted = |asked: &dyn Fn(&OwnCalls) -> bool| {
        state_dir
            .find()
            .and_then(|state_dir| kept(&state_dir, event).read())
            .map_or(true, |own| asked(&own))
    };
    match &event.moment {
        Moment::SessionStarts(_) => true,
        Moment::BeforeTool(call) => may_write(event, call),
        Moment::AfterTool { call, .. } => {
            may_write(event, call)
                || (!event.app.tasks_told_ended(&event.moment).is_empty()
                    && noted(&|own| own.hear_of_an_end_in(event)))
        }
        Moment::Stops {
            held_before: false, ..
        } => noted(&|own| !own.are_none()),
        Moment::PromptSent { .. } | Moment::Stops { .. } | Moment::SessionEnds => {
            noted(&|own| own.hear_of_an_end_in(event))
        }
    }
}

fn kept(state_dir: &Path, event: &Event) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, &event.session)
}

fn tell_the_agent(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    if hand.operator_checks().is_empty() {
        return Ok(Answer::Nothing);
    }
    let kept = kept(hand.state_dir(), event);
    match &event.moment {
        Moment::Stops { held_before, .. } => {
            let mut own: OwnCalls = kept.read()?;
            if own.hear_of_an_end_in(event) {
                own = note(event, &kept, hand)?;
            }
            if *held_before {
                return Ok(Answer::Nothing);
            }
            return answer_in_time(event, own, hand);
        }
        Moment::SessionStarts(_) | Moment::SessionEnds => {
            let own: OwnCalls = kept.read().unwrap_or_default();
            if own.hear_of_an_end_in(event) {
                note(event, &kept, hand)?;
            }
        }
        Moment::PromptSent { .. } | Moment::BeforeTool(_) | Moment::AfterTool { .. } => {
            note(event, &kept, hand)?;
        }
    }
    look_first(event, hand)
}

fn note(event: &Event, kept: &KeptForSession, hand: &Hand<'_, ()>) -> anyhow::Result<OwnCalls> {
    let _locked = kept.lock()?;
    let mut own: OwnCalls = kept.read().unwrap_or_default();
    own.note(event, hand.now());
    kept.write(&own, hand.now())?;
    Ok(own)
}

fn answer_in_time(event: &Event, own: OwnCalls, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let (event, surroundings) = (event.clone(), Surroundings::of(hand));
    let looks_for = hand
        .time_left_to_answer()
        .map_or(LOOKS_FOR_AT_MOST, |left| left.min(LOOKS_FOR_AT_MOST));
    let waits = WaitForTheStore::within(looks_for);
    let ask: Ask<Answer> =
        Box::new(move || waits.bounds(|| left_unchecked(&event, &own, &surroundings.hand())));
    let asked = Asking::all_at_once([(NAME.to_owned(), ask)], looks_for).said();
    let said = asked.into_iter().next().context("nothing was asked")?;
    said.answer.map_err(|failure| match failure {
        Failure::Error(why) | Failure::StateNotOpened(why) => anyhow::anyhow!(why),
        Failure::Panicked { at } => anyhow::anyhow!("the lookup panicked at {at}"),
        Failure::OverTime => {
            anyhow::anyhow!("the lookup took over {looks_for:?}, so the stop goes through")
        }
    })
}

fn left_unchecked(event: &Event, own: &OwnCalls, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let mut store = open_store_reporting_moves(hand.state_dir(), hand.now())?;
    let here = WorkTree::around(hand.root()?).context("cannot find the session's work tree")?;
    let ServedAs {
        servers, holder, ..
    } = served_as(event, hand.state_dir(), &store)?;
    if let Some(holder) = &holder {
        let held = Tracker::new(&mut store).held_by(holder)?;
        if held.iter().any(|claim| claim.unit.state == State::Claimed) {
            return Ok(Answer::Nothing);
        }
    }
    let scope = OwnerScope::new(here.folder().to_path_buf(), hand.owner_jobs.clone(), holder)
        .with_checks(hand.operator_checks().to_vec())
        .taking_over_from(servers);
    let mut told = Vec::new();
    let trees = trees_worked_in(event, &here, hand, &store)?;
    let commits = OwnCommits::made_in(&trees, event, own, &store)?;
    for tree in trees {
        let scope = OwnerScope {
            checkout: tree.folder().to_path_buf(),
            ..scope.clone()
        };
        let left = left_in(&tree, &scope, (event, own, &commits), hand, &mut store)?;
        told.extend(left.in_words((tree != here).then(|| tree.folder())));
    }
    if told.is_empty() {
        return Ok(Answer::Nothing);
    }
    told.push(String::from(
        "If a check cannot be run or cannot pass now, tell the person which and why. You are told this once: the next stop goes through.",
    ));
    Ok(Answer::ForAgent(told.join("\n")))
}

fn trees_worked_in(
    event: &Event,
    here: &WorkTree,
    hand: &Hand<'_, ()>,
    store: &Store,
) -> anyhow::Result<Vec<WorkTree>> {
    let of_lanes = hand.state_dir().canonicalize()?;
    let looked_at = tracker::trees_looked_at(store.sql()?, &event.app.to_string(), &event.session)?;
    let others = looked_at.into_iter().filter_map(|top| {
        let tree = WorkTree::around(Path::new(&top))?;
        let is_another_of_the_repository =
            tree.top == top && tree != *here && tree.repository == here.repository;
        (is_another_of_the_repository && !tree.folder().starts_with(&of_lanes)).then_some(tree)
    });
    Ok(std::iter::once(here.clone()).chain(others).collect())
}

struct Left {
    checks: Vec<NeededCheck>,
    are_all_that_is_needed: bool,
    packages_unread: Vec<PackagesUnread>,
}

fn left_in(
    tree: &WorkTree,
    scope: &OwnerScope,
    (event, own, commits): (&Event, &OwnCalls, &OwnCommits),
    hand: &Hand<'_, ()>,
    store: &mut Store,
) -> anyhow::Result<Left> {
    let app = event.app.to_string();
    let head_then = tracker::first_look(store.sql()?, &app, &event.session, &tree.top)?
        .and_then(|look| look.head);
    let (os, repo) = (jobs::job_runner()?, hand.default_branch.of(&scope.checkout));
    let (needed, files_now) = scope.needed_checks_and_tree(store, &*os, hand.now(), &repo)?;
    let since = needed.since;
    let changed = differing(tree, head_then.as_deref().unwrap_or(&since), &files_now)?;
    let mut left: Vec<NeededCheck> = needed
        .checks
        .into_iter()
        .filter(|check| !has_passed(check))
        .collect();
    let all_left = left.len();
    let mut written: BTreeSet<&String> = left
        .iter()
        .flat_map(|check| &check.called_for_by)
        .filter(|path| changed.contains(*path) && own.wrote(&tree.folder().join(path)))
        .collect();
    if !written.is_empty() {
        let checked_out = commits_checked_out(tree)?;
        let committed = commits.put_here(tree, &checked_out, &since)?;
        for commit in &checked_out {
            let uncommitted = differing(tree, commit, &files_now)?;
            written.retain(|path| uncommitted.contains(*path) || committed.contains(*path));
        }
    }
    let files: Vec<_> = written
        .iter()
        .map(|path| tree.folder().join(path))
        .collect();
    let before = changed_before_each(hand, event.app, &event.session, &files)?;
    let its_own: BTreeSet<String> = written
        .into_iter()
        .zip(before)
        .filter(|(_, before)| *before != ChangedBefore::AndUntouchedSince)
        .map(|(path, _)| path.clone())
        .collect();
    for check in &mut left {
        check.called_for_by.retain(|path| its_own.contains(path));
    }
    left.retain(|check| !check.called_for_by.is_empty());
    Ok(Left {
        are_all_that_is_needed: left.len() == all_left,
        checks: left,
        packages_unread: needed.packages_unread,
    })
}

pub fn has_passed(check: &NeededCheck) -> bool {
    matches!(
        check.on_these_files,
        OnTheseFiles::Passed(_) | OnTheseFiles::PassSetAside(_)
    )
}

impl Left {
    fn in_words(&self, elsewhere: Option<&Path>) -> Option<String> {
        if self.checks.is_empty() {
            return None;
        }
        let place = elsewhere.map_or_else(String::new, |tree| format!(" in {}", tree.display()));
        let mut lines = vec![format!(
            "Your changes{place} call for checks that have not passed on the files as they stand:"
        )];
        lines.extend(self.checks.iter().map(|check| line_on(check, NOT_RUN)));
        lines.extend(self.packages_unread.iter().map(PackagesUnread::in_words));
        lines.push(self.call(elsewhere));
        Some(lines.join("\n"))
    }

    fn call(&self, elsewhere: Option<&Path>) -> String {
        let mut stand = self.checks.iter().map(|check| &check.on_these_files);
        let begins = if stand
            .clone()
            .any(|on| matches!(on, OnTheseFiles::Failed(_)))
        {
            "Fix what failed, then call"
        } else if stand.all(|on| matches!(on, OnTheseFiles::NotHeardYet { .. })) {
            "To hear how it ends, call"
        } else {
            "Call"
        };
        let checks = match self.checks.as_slice() {
            [_, _, ..] if self.are_all_that_is_needed => format!("{ALL_NEEDED:?}"),
            checks => {
                let names: Vec<String> = checks
                    .iter()
                    .map(|check| format!("{:?}", check.check))
                    .collect();
                names.join(", then ")
            }
        };
        let directory = elsewhere.map_or_else(String::new, |tree| {
            format!(" and directory {:?}", tree.display().to_string())
        });
        format!("{begins} {RUN_CHECK_TOOL} with check {checks}{directory}.")
    }
}

pub fn line_on(check: &NeededCheck, no_verdict: &str) -> String {
    let stands = match &check.on_these_files {
        OnTheseFiles::Failed(run) => format!(
            "failed, as job {}. Its full output is in {}",
            run.job,
            run.output.display()
        ),
        OnTheseFiles::NotHeardYet { job, started_on } => {
            let files = match started_on {
                FilesOfRun::AsTheyStand => "on these files",
                FilesOfRun::ChangedSince => "but started before the files last changed",
                FilesOfRun::Unknown => "on files that are not on record",
            };
            format!("still running {files}, as job {job}")
        }
        OnTheseFiles::NeverRan | OnTheseFiles::Passed(_) | OnTheseFiles::PassSetAside(_) => {
            no_verdict.to_owned()
        }
    };
    let named = check.called_for_by.len().min(FILES_NAMED);
    let more = match check.called_for_by.len() - named {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!(
        "- {}, for {}{more}: {stands}.",
        check.check,
        check.called_for_by[..named].join(", ")
    )
}
