use std::collections::BTreeSet;
use std::path::PathBuf;

use jiff::Timestamp;
use machines::Machine;
use machines::agent_call::{Event as Change, State};
use os::Process;
use serde::{Deserialize, Serialize};
use wf::first_look::WorkTree;
use wf::hook::{App, Call, Ended, Event};

use crate::command::{CommitsIn, Edits, asks_for_commits_in, place_of, puts_a_stash};
use crate::commits_made::note_new_commits;
use crate::git::{Heads, baseline_of};
use crate::index;
use crate::kept::{Folder, Locked};
use crate::note::Session;
use crate::on_disk::NANOS_IN_A_SECOND;
use crate::path_text::AnyPath;
use crate::stashes::StashesBefore;
use crate::state_text;

const CALLS: &str = "calls.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotedCall {
    pub id: Option<String>,
    pub session: Session,
    pub subagent: Option<String>,
    process: Option<(u32, i64)>,
    pub work_tree: String,
    pub only_files: Option<Vec<AnyPath>>,
    #[serde(default)]
    pub removes: Vec<AnyPath>,
    #[serde(with = "state_text")]
    pub state: State,
    pub began: i64,
    pub ended: Option<i64>,
    pub gone_before: Option<Vec<AnyPath>>,
    pub heads_before: Heads,
    #[serde(default)]
    pub stashes_before: Option<StashesBefore>,
    #[serde(default)]
    pub puts_a_stash: bool,
    #[serde(default)]
    pub asks_for_commits_in: BTreeSet<CommitsIn>,
    #[serde(default)]
    pub repositories: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Calls(pub Vec<NotedCall>);

#[derive(Debug, Clone, Copy)]
pub enum Which {
    Unfinished,
    AwaitedByTheSessionItself,
}

impl Which {
    fn has(self, call: &NotedCall, session: &Session) -> bool {
        call.session == *session
            && !call.state.is_final()
            && match self {
                Which::Unfinished => true,
                Which::AwaitedByTheSessionItself => {
                    call.subagent.is_none() && call.state.awaits_its_answer()
                }
            }
    }
}

impl NotedCall {
    fn moves(&mut self, on: Change, at: i64) -> anyhow::Result<()> {
        let from = self.state;
        self.state = machines::step(from, on)?;
        if self.state.is_final() {
            self.ended = Some(at);
        }
        tracing::info!(
            name: "together.call",
            machine = State::NAME,
            session = self.session.id,
            subagent = self.subagent,
            call = self.id,
            from = %from,
            event = %on,
            to = %self.state,
            "together.call"
        );
        Ok(())
    }

    pub fn without_what_was_there_before(&self) -> NotedCall {
        NotedCall {
            gone_before: None,
            stashes_before: None,
            ..self.clone()
        }
    }

    fn is_of(&self, event: &Event) -> bool {
        self.session == Session::of(event) && self.subagent == event.subagent
    }

    pub fn ran_in_the_second_of(&self, at: Timestamp) -> bool {
        let second = at.as_second();
        self.began.div_euclid(NANOS_IN_A_SECOND) <= second
            && self
                .ended
                .is_none_or(|ended| ended.div_euclid(NANOS_IN_A_SECOND) >= second)
    }

    pub fn beginning_was_missed(&self) -> bool {
        self.ended == Some(self.began)
    }

    fn lost_its_process(&self) -> bool {
        self.process
            .is_some_and(|(pid, started)| !Process { pid, started }.still_runs())
    }
}

fn process_of(app: App) -> Option<(u32, i64)> {
    app.session_process()
        .map(|process| (process.pid, process.started))
}

pub fn trees_to_watch(event: &Event, tree: &WorkTree) -> Vec<WorkTree> {
    let around_the_session =
        WorkTree::around(&event.folder).filter(|own| own.repository != tree.repository);
    [Some(tree.clone()), around_the_session]
        .into_iter()
        .flatten()
        .collect()
}

fn as_kept(only: Option<Edits>) -> (Option<Vec<AnyPath>>, Vec<AnyPath>) {
    let kept = |files: Vec<PathBuf>| files.into_iter().map(AnyPath).collect();
    match only {
        Some(edits) => (Some(kept(edits.files)), kept(edits.removed)),
        None => (None, Vec::new()),
    }
}

impl Calls {
    pub fn read(locked: &Locked<'_>) -> anyhow::Result<Calls> {
        Ok(locked.read(CALLS)?.unwrap_or_default())
    }

    pub fn under_way(folder: &Folder) -> anyhow::Result<Vec<NotedCall>> {
        Ok(folder.read::<Calls>(CALLS)?.unwrap_or_default().0)
    }

    pub fn write(&self, locked: &Locked<'_>) -> anyhow::Result<()> {
        locked.write(CALLS, self)
    }

    pub fn begin(folder: &Folder, event: &Event, call: &Call) -> anyhow::Result<()> {
        let Some(place) = place_of(event, call) else {
            return Ok(());
        };
        let locked = folder.lock()?;
        let mut calls = Calls::read(&locked)?;
        let began = locked.time_files_get_now()?;
        for other in &mut calls.0 {
            if other.state == State::Running && other.is_of(event) {
                other.moves(Change::BeginAnother, began)?;
            }
        }
        let trees = trees_to_watch(event, &place.tree);
        if place.only.is_none() {
            for tree in &trees {
                note_new_commits(&locked, tree, &mut calls)?;
            }
        }
        let gone_before = match &place.only {
            Some(_) => Some(Vec::new()),
            None => index::gone(&place.tree, baseline_of(&locked, &place.tree)?.as_ref())?,
        };
        let stashes_before = match &place.only {
            Some(_) => None,
            None => Some(StashesBefore::now(&place.tree)?),
        };
        let repositories = trees.into_iter().map(|tree| tree.repository).collect();
        let (only_files, removes) = as_kept(place.only);
        calls.0.push(NotedCall {
            id: call.id.clone(),
            session: Session::of(event),
            subagent: event.subagent.clone(),
            process: process_of(event.app),
            heads_before: Heads::of(&place.tree)?,
            work_tree: place.tree.top,
            only_files,
            removes,
            state: State::INITIAL,
            began,
            ended: None,
            gone_before,
            stashes_before,
            puts_a_stash: puts_a_stash(event, call),
            asks_for_commits_in: asks_for_commits_in(event, call),
            repositories,
        });
        calls.write(&locked)
    }

    pub fn answer(
        &mut self,
        event: &Event,
        (call, ended): (&Call, &Ended),
        at: i64,
    ) -> anyhow::Result<Option<usize>> {
        let found = self.0.iter().rposition(|noted| {
            noted.is_of(event) && noted.id == call.id && noted.state.awaits_its_answer()
        });
        if let Some(noted) = found.and_then(|nth| self.0.get_mut(nth)) {
            let answered = if event.app.leaves_its_command_running(call, ended) {
                Change::LeaveRunning
            } else {
                Change::Answer
            };
            noted.moves(answered, at)?;
        }
        Ok(found)
    }

    pub fn add_one_whose_beginning_was_missed(
        &mut self,
        event: &Event,
        (call, ended): (&Call, &Ended),
        (work_tree, only): (&WorkTree, Option<Edits>),
        (after, heads_before, stashes_before): (i64, Heads, Option<StashesBefore>),
        at: i64,
    ) -> anyhow::Result<()> {
        let trees = trees_to_watch(event, work_tree);
        let repositories = trees.into_iter().map(|tree| tree.repository).collect();
        let (only_files, removes) = as_kept(only);
        let mut noted = NotedCall {
            id: call.id.clone(),
            session: Session::of(event),
            subagent: event.subagent.clone(),
            process: process_of(event.app),
            work_tree: work_tree.top.clone(),
            only_files,
            removes,
            state: State::INITIAL,
            began: after,
            ended: None,
            gone_before: None,
            heads_before,
            stashes_before,
            puts_a_stash: puts_a_stash(event, call),
            asks_for_commits_in: asks_for_commits_in(event, call),
            repositories,
        };
        let in_doubt = if event.app.leaves_its_command_running(call, ended) {
            Change::LeaveRunning
        } else {
            Change::GiveUp
        };
        noted.moves(in_doubt, at)?;
        self.0.push(noted);
        Ok(())
    }

    pub fn give_up_the_dead(&mut self, at: i64) -> anyhow::Result<()> {
        for call in &mut self.0 {
            if !call.state.is_final() && call.lost_its_process() {
                call.moves(Change::GiveUp, at)?;
            }
        }
        Ok(())
    }

    pub fn has_some_to_give_up(
        folder: &Folder,
        session: &Session,
        which: Which,
    ) -> anyhow::Result<bool> {
        let seen = Calls::under_way(folder)?;
        Ok(seen.iter().any(|call| which.has(call, session)))
    }

    pub fn give_up_those_of(
        folder: &Folder,
        session: &Session,
        which: Which,
    ) -> anyhow::Result<()> {
        if !Calls::has_some_to_give_up(folder, session, which)? {
            return Ok(());
        }
        let locked = folder.lock()?;
        let mut calls = Calls::read(&locked)?;
        let at = locked.time_files_get_now()?;
        for call in &mut calls.0 {
            if which.has(call, session) {
                call.moves(Change::GiveUp, at)?;
            }
        }
        calls.write(&locked)
    }

    pub fn give_up_one(folder: &Folder, event: &Event, call: &Call) -> anyhow::Result<()> {
        let is_it = |noted: &NotedCall| {
            noted.is_of(event) && noted.id == call.id && noted.state.awaits_its_answer()
        };
        if !Calls::under_way(folder)?.iter().any(is_it) {
            return Ok(());
        }
        let locked = folder.lock()?;
        let mut calls = Calls::read(&locked)?;
        let at = locked.time_files_get_now()?;
        if let Some(noted) = calls.0.iter_mut().rfind(|noted| is_it(noted)) {
            noted.moves(Change::GiveUp, at)?;
        }
        calls.write(&locked)
    }

    pub fn forget_those_of(locked: &Locked<'_>, session: &Session) -> anyhow::Result<()> {
        let mut calls = Calls::read(locked)?;
        let known = calls.0.len();
        calls.0.retain(|call| call.session != *session);
        if calls.0.len() < known {
            calls.write(locked)?;
        }
        Ok(())
    }
}
