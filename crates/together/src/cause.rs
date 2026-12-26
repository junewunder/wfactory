use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use machines::agent_call::State as CallState;
use wf::first_look::{WorkTree, work_tree_holding};

use crate::calls::NotedCall;
use crate::git::path_from;
use crate::known::Differs;
use crate::moves::{Brings, FilesMoved, Move};
use crate::note::{Changed, Content, Note, Session, Whose};
use crate::on_disk::{changed_at, look_at};
use crate::whose::{When, whose};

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
}

pub struct Judge<'a> {
    pub session: &'a Session,
    pub call_began: Option<i64>,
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
        (session, call_began): (&'a Session, Option<i64>),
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
                };
                Ok((top, tree))
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Judge {
            session,
            call_began,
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
                *session != self.session && !matches!(changed.whose, Whose::OneOf(_))
            })
            .max_by_key(|(_, changed)| changed.at)
            .map(|(session, changed)| Judged::Elsewhere(by_a_session(session, &changed.whose)));
        let left_it_so = since
            .iter()
            .filter(|(_, changed)| leaves(changed, &differs.content, when))
            .max_by_key(|(_, changed)| changed.at);
        if let Some((session, changed)) = left_it_so {
            if *session != self.session || matches!(changed.whose, Whose::OneOf(_)) {
                return Ok(Judged::Elsewhere(by_a_session(session, &changed.whose)));
            }
            return Ok(last_of_another.unwrap_or_else(|| {
                if changed.whose == Whose::PerhapsIts {
                    self.own_unless_only_a_command_left_running_could(when)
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
        let moved = held.as_ref().and_then(|(tree, place)| {
            let tree = self.trees.get(&tree.top)?;
            tree.moved.last_of(place, differs.known.log_bytes)
        });
        let in_this_call = self.is_in_this_call(when);
        match moved {
            Some(Move::ToAnotherBranch) => return Ok(Judged::ToldAsASwitch),
            Some(Move::By(Brings::Reset)) if in_this_call => return Ok(Judged::ItsOwn),
            Some(Move::By(brings)) => return Ok(Judged::Elsewhere(Cause::Git(brings))),
            None => {}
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
        let could = whose(&could_reach, place, when);
        let own_command_could =
            in_this_call || could.iter().any(|(session, _)| session == self.session);
        let mut others: Vec<(Session, Whose)> = could
            .into_iter()
            .filter(|(session, _)| session != self.session)
            .collect();
        if !others.is_empty() {
            if own_command_could {
                others.push((self.session.clone(), Whose::Its));
            }
            return Ok(Judged::Elsewhere(match others.as_slice() {
                [(session, whose)] => by_a_session(session, whose),
                several => {
                    Cause::OneOf(several.iter().map(|(session, _)| session.clone()).collect())
                }
            }));
        }
        let is_listed = match &held {
            Some((tree, place)) => self.git_lists(&tree.top, place)?,
            None => false,
        };
        if own_command_could {
            return Ok(if is_listed {
                self.own_unless_only_a_command_left_running_could(when)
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

    fn is_in_this_call(&self, when: When) -> bool {
        self.call_began.is_some_and(|began| when.time() >= began)
    }

    fn own_unless_only_a_command_left_running_could(&self, when: When) -> Judged {
        let runs_since = |state: fn(CallState) -> bool| {
            self.calls.iter().any(|call| {
                call.session == *self.session && state(call.state) && call.began <= when.time()
            })
        };
        let another_call_could =
            self.is_in_this_call(when) || runs_since(CallState::awaits_its_answer);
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
