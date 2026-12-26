use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use machines::agent_call::State as CallState;
use wf::first_look::{WorkTree, work_tree_holding};

use crate::calls::NotedCall;
use crate::git::{path_from, status};
use crate::known::Differs;
use crate::moves::{Brings, FilesMoved, Move};
use crate::note::{Changed, Content, Note, Session, Whose};
use crate::on_disk::{changed_at, look_at};
use crate::own_call::OwnCall;
use crate::whose::{Could, How, When};

const LISTS_EVERY_FILE: [&str; 5] = [
    "ls-files",
    "-z",
    "--cached",
    "--others",
    "--exclude-standard",
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    Session(Session),
    PerhapsSession(Session),
    OneOf(Vec<Session>),
    Git(Brings),
    NoSession,
    NoSessionOrACommandLeftRunning,
    NoSessionOrTheCommandJustRun,
    CannotBeTold,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judged {
    ItsOwn,
    ToldAsASwitch,
    Elsewhere(Cause),
}

struct Tree {
    tree: WorkTree,
    moved: FilesMoved,
    listed: Option<BTreeSet<PathBuf>>,
    uncommitted: Option<BTreeSet<PathBuf>>,
}

pub struct Judge<'a> {
    pub session: &'a Session,
    pub own_call: Option<&'a OwnCall>,
    pub calls: &'a [NotedCall],
    changes: HashMap<PathBuf, Vec<(&'a Session, &'a Changed)>>,
    trees: HashMap<String, Tree>,
}

fn nanos(at: Timestamp) -> i64 {
    i64::try_from(at.as_nanosecond()).unwrap_or(i64::MAX)
}

fn when_changed(file: &Path, differs: &Differs) -> When {
    match look_at(file) {
        Ok(Some(there)) => When::At(changed_at(&there)),
        _ => {
            let folder = file
                .ancestors()
                .skip(1)
                .find_map(|folder| look_at(folder).ok().flatten());
            When::GoneBy(folder.map_or(differs.known.at, |folder| changed_at(&folder)))
        }
    }
}

fn leaves(changed: &Changed, content: &Content, when: When) -> bool {
    match (&changed.content, content) {
        (Content::NotRead, _) | (_, Content::NotRead) => nanos(changed.at) == when.time(),
        (then, now) => then == now,
    }
}

impl<'a> Judge<'a> {
    pub fn new(
        (session, own_call): (&'a Session, Option<&'a OwnCall>),
        calls: &'a [NotedCall],
        notes: &'a [Note],
        differ: &[Differs],
    ) -> anyhow::Result<Judge<'a>> {
        let mut changes: HashMap<PathBuf, Vec<(&Session, &Changed)>> = differ
            .iter()
            .map(|differs| (differs.known.file.clone(), Vec::new()))
            .collect();
        for note in notes {
            for changed in &note.changed {
                if let Some(of_the_file) = changes.get_mut(&changed.file()) {
                    of_the_file.push((&note.session, changed));
                }
            }
        }
        let mut read_from: HashMap<String, (WorkTree, usize)> = HashMap::new();
        for differs in differ {
            if let Some((tree, _)) = work_tree_holding(&differs.known.file) {
                let (_, first) = read_from
                    .entry(tree.top.clone())
                    .or_insert((tree, usize::MAX));
                *first = (*first).min(differs.known.log_bytes);
            }
        }
        let trees = read_from
            .into_iter()
            .map(|(top, (tree, first))| {
                let tree = Tree {
                    moved: FilesMoved::since(&tree, first)?,
                    tree,
                    listed: None,
                    uncommitted: None,
                };
                Ok((top, tree))
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Judge {
            session,
            own_call,
            calls,
            changes,
            trees,
        })
    }

    pub fn judge(&mut self, differs: &Differs) -> anyhow::Result<Judged> {
        let when = when_changed(&differs.known.file, differs);
        let since: Vec<(&Session, &Changed)> = self
            .changes
            .get(&differs.known.file)
            .into_iter()
            .flatten()
            .copied()
            .filter(|(_, changed)| nanos(changed.at) >= differs.known.at)
            .collect();
        let last_of_another = since
            .iter()
            .filter(|(session, changed)| {
                *session != self.session && changed.is_by(session, session)
            })
            .max_by_key(|(_, changed)| changed.at)
            .map(|(session, changed)| Judged::Elsewhere(by_a_session(session, &changed.whose)));
        let left_it_so = since
            .iter()
            .filter(|(_, changed)| leaves(changed, &differs.content, when))
            .max_by_key(|(_, changed)| changed.at);
        if let Some((session, changed)) = left_it_so {
            let edited_it = self.in_this_call(differs, when) == Some(How::ByEditingIt);
            if !edited_it && !changed.is_by(self.session, session) {
                return Ok(Judged::Elsewhere(by_a_session(session, &changed.whose)));
            }
            return Ok(last_of_another.unwrap_or_else(|| {
                if changed.whose == Whose::PerhapsIts && !edited_it {
                    self.own_unless_only_a_command_left_running_could(differs, when)
                } else {
                    Judged::ItsOwn
                }
            }));
        }
        self.without_a_note(differs, when, last_of_another)
    }

    fn without_a_note(
        &mut self,
        differs: &Differs,
        when: When,
        last_of_another: Option<Judged>,
    ) -> anyhow::Result<Judged> {
        let held = work_tree_holding(&differs.known.file)
            .filter(|(tree, _)| self.trees.contains_key(&tree.top));
        let in_this_call = self.in_this_call(differs, when);
        let moved = match &held {
            Some((tree, place)) => self.moved(&tree.top, place, differs.known.log_bytes)?,
            None => None,
        };
        match moved {
            Some(Move::ToAnotherBranch) => return Ok(Judged::ToldAsASwitch),
            Some(Move::By(Brings::Reset)) if in_this_call == Some(How::ByACallThatRan) => {
                return Ok(Judged::ItsOwn);
            }
            Some(Move::By(brings)) => return Ok(Judged::Elsewhere(Cause::Git(brings))),
            Some(Move::Commits) | None => {}
        }
        let place = held
            .as_ref()
            .map_or(differs.known.file.as_path(), |(_, place)| place);
        let could_reach: Vec<&NotedCall> = self
            .calls
            .iter()
            .filter(|call| {
                held.as_ref()
                    .is_none_or(|(tree, _)| tree.top == call.work_tree)
            })
            .collect();
        let mut could = Could::have_changed(&could_reach, place, when);
        if let Some(how) = in_this_call {
            could.add(self.session, how);
        }
        if could.most_likely() == Some(self.session) {
            return Ok(last_of_another.unwrap_or(Judged::ItsOwn));
        }
        let another = could
            .whose()
            .into_iter()
            .find(|(session, _)| session != self.session);
        if let Some((session, whose)) = another {
            return Ok(Judged::Elsewhere(by_a_session(&session, &whose)));
        }
        if in_this_call.is_some() {
            return Ok(
                last_of_another.unwrap_or(Judged::Elsewhere(Cause::NoSessionOrTheCommandJustRun))
            );
        }
        let is_listed = match &held {
            Some((tree, place)) => self.git_lists(&tree.top, place)?,
            None => false,
        };
        if could.has(self.session) {
            return Ok(if is_listed {
                self.own_unless_only_a_command_left_running_could(differs, when)
            } else {
                Judged::ItsOwn
            });
        }
        Ok(last_of_another.unwrap_or(Judged::Elsewhere(if is_listed {
            Cause::NoSession
        } else {
            Cause::CannotBeTold
        })))
    }

    fn in_this_call(&self, differs: &Differs, when: When) -> Option<How> {
        self.own_call?
            .could_have_changed(&differs.known.file, when.time())
    }

    fn moved(&mut self, top: &str, place: &Path, after: usize) -> anyhow::Result<Option<Move>> {
        let Some(tree) = self.trees.get_mut(top) else {
            return Ok(None);
        };
        let Some(moved) = tree.moved.last_of(place, after) else {
            return Ok(None);
        };
        let uncommitted = match tree.uncommitted.take() {
            Some(uncommitted) => uncommitted,
            None => status(&tree.tree)?
                .uncommitted
                .into_iter()
                .map(|listed| listed.path)
                .collect(),
        };
        let was_changed_since = tree.uncommitted.insert(uncommitted).contains(place);
        Ok((!was_changed_since).then_some(moved))
    }

    fn own_unless_only_a_command_left_running_could(
        &self,
        differs: &Differs,
        when: When,
    ) -> Judged {
        let runs_since = |state: fn(CallState) -> bool| {
            self.calls.iter().any(|call| {
                call.session == *self.session && state(call.state) && call.began <= when.time()
            })
        };
        let another_call_could = self.in_this_call(differs, when) >= Some(How::ByACallThatRan)
            || runs_since(CallState::awaits_its_answer);
        if !another_call_could && runs_since(|state| state == CallState::LeftRunning) {
            Judged::Elsewhere(Cause::NoSessionOrACommandLeftRunning)
        } else {
            Judged::ItsOwn
        }
    }

    fn git_lists(&mut self, top: &str, place: &Path) -> anyhow::Result<bool> {
        let Some(tree) = self.trees.get_mut(top) else {
            return Ok(false);
        };
        let listed = match tree.listed.take() {
            Some(listed) => listed,
            None => tree
                .tree
                .git(&LISTS_EVERY_FILE, None, None)?
                .split(|byte| *byte == 0)
                .map(path_from)
                .collect(),
        };
        Ok(tree.listed.insert(listed).contains(place))
    }
}

fn by_a_session(session: &Session, whose: &Whose) -> Cause {
    match whose {
        Whose::Its => Cause::Session(session.clone()),
        Whose::PerhapsIts => Cause::PerhapsSession(session.clone()),
        Whose::OneOf(all) => {
            let mut all = all.clone();
            all.sort();
            Cause::OneOf(all)
        }
    }
}
