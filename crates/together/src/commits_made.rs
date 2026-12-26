mod held;
mod replaced;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use wf::first_look::WorkTree;

use self::held::Holding;
use self::replaced::replaced_in;
use crate::calls::{Calls, NotedCall};
use crate::command::CommitsIn;
use crate::git::{CommitsRead, kept_when_rewritten};
use crate::kept::Locked;
use crate::logs::{Act, Line, Logs, NewLine, Rebase, is_of_a_head, rebases_in, work_tree_of};
use crate::look::Looker;
use crate::note::{self, MadeCommit, Session, Whose, WorkOf};
use crate::on_disk::NANOS_IN_A_SECOND;
use crate::path_text::AnyPath;
use crate::whose::{makers, makers_among};

const NOTES_AT_MOST_FILES: usize = 1_000;

struct New {
    line: Line,
    work_tree: Option<PathBuf>,
    could: Vec<NotedCall>,
}

pub struct NewCommits {
    repository: String,
    logs: Option<Logs>,
    commits: Vec<New>,
    rebases: Vec<Rebase>,
}

pub fn note_new_commits(
    locked: &Locked<'_>,
    tree: &WorkTree,
    calls: &mut Calls,
) -> anyhow::Result<()> {
    let new = NewCommits::since_the_last_look(locked, tree, &calls.0)?;
    for top in new.work_trees() {
        Looker::at_what_ran_in(locked, top, calls)?;
    }
    let read = CommitsRead::of(tree, &new.ids().collect())?;
    new.note(locked, tree, &read)
}

impl NotedCall {
    fn may_have_committed(&self, repository: &str, new: &NewLine) -> bool {
        let second = new.line.at.as_second();
        let of = |at: i64| at.div_euclid(NANOS_IN_A_SECOND);
        self.only_files.is_none()
            && self.repositories.iter().any(|known| known == repository)
            && self.ended.is_none_or(|ended| of(ended) >= second)
            && (!new.may_be_from_before || of(self.began) <= second)
    }

    fn was_in(&self, work_tree: Option<&Path>) -> bool {
        work_tree.is_some_and(|top| {
            let asks_there = |asked: &CommitsIn| match asked {
                CommitsIn::Tree(tree) => Path::new(tree) == top,
                CommitsIn::SomewhereNotKnown => false,
            };
            Path::new(&self.work_tree) == top || self.asks_for_commits_in.iter().any(asks_there)
        })
    }

    fn asks_for_a_commit_in(&self, work_tree: Option<&Path>) -> bool {
        self.asks_for_commits_in
            .iter()
            .any(|asked| match (asked, work_tree) {
                (CommitsIn::Tree(tree), Some(top)) => Path::new(tree) == top,
                (CommitsIn::SomewhereNotKnown, _) | (_, None) => true,
            })
    }

    fn asks_only_elsewhere(&self, work_tree: Option<&Path>) -> bool {
        !self.asks_for_commits_in.is_empty()
            && !self.asks_for_a_commit_in(work_tree)
            && !self.was_in(work_tree)
    }
}

impl NewCommits {
    pub fn since_the_last_look(
        locked: &Locked<'_>,
        tree: &WorkTree,
        calls: &[NotedCall],
    ) -> anyhow::Result<NewCommits> {
        let repository = tree.repository.clone();
        let now = Logs::now(&repository)?;
        let known = Logs::at_the_last_look(locked, &repository)?;
        let has_moved = known.as_ref() != Some(&now);
        let lines = match known {
            Some(known) if has_moved => now.new_lines_since(&known)?,
            _ => Vec::new(),
        };
        let mut commits: Vec<New> = Vec::new();
        let mut rebased = BTreeSet::new();
        let mut met: BTreeSet<&str> = BTreeSet::new();
        for new in &lines {
            let NewLine { line, log, .. } = new;
            if !line.act.makes_a_commit() || line.from == line.to || !met.insert(&line.to) {
                continue;
            }
            let mut could: Vec<&NotedCall> = calls
                .iter()
                .filter(|call| call.may_have_committed(&repository, new))
                .collect();
            if could.is_empty() {
                continue;
            }
            let work_tree = work_tree_of(log);
            let top = work_tree.as_deref();
            if top.is_some_and(|top| locked.is_a_units_tree(top)) {
                could.retain(|call| call.was_in(top));
            }
            if could.is_empty() {
                continue;
            }
            if line.act.replays() && is_of_a_head(log) {
                rebased.insert(log);
            }
            let could = could.into_iter();
            commits.push(New {
                line: line.clone(),
                could: could
                    .map(NotedCall::without_what_was_there_before)
                    .collect(),
                work_tree,
            });
        }
        let mut rebases = Vec::new();
        for log in rebased {
            rebases.extend(rebases_in(log, &lines)?);
        }
        Ok(NewCommits {
            repository,
            logs: has_moved.then_some(now),
            commits,
            rebases,
        })
    }

    pub fn work_trees(&self) -> BTreeSet<&Path> {
        let commits = self.commits.iter();
        commits.filter_map(|new| new.work_tree.as_deref()).collect()
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        let rebased = self.rebases.iter().flat_map(|rebase| &rebase.lines);
        self.commits
            .iter()
            .map(|new| &new.line)
            .chain(rebased.filter(|line| line.act.makes_a_commit()))
            .map(|line| line.to.as_str())
    }

    pub fn note(
        self,
        locked: &Locked<'_>,
        tree: &WorkTree,
        read: &CommitsRead,
    ) -> anyhow::Result<()> {
        if !self.commits.is_empty() {
            let found = self.found(locked, tree, read)?;
            tracing::info!(
                name: "together.commits_noted",
                repository = self.repository,
                new = self.commits.len(),
                rebases = self.rebases.len(),
                sessions = found.len(),
                "together.commits_noted"
            );
            for (session, made) in found {
                note::add_commits_made(locked, &session, made)?;
            }
        }
        match self.logs {
            Some(logs) => logs.keep(locked, &self.repository),
            None => Ok(()),
        }
    }

    fn found(
        &self,
        locked: &Locked<'_>,
        tree: &WorkTree,
        read: &CommitsRead,
    ) -> anyhow::Result<BTreeMap<Session, Vec<MadeCommit>>> {
        let notes = note::all(locked)?;
        let mut noted: HashMap<&str, Vec<(&Session, &MadeCommit)>> = HashMap::new();
        for note in &notes {
            for made in &note.commits {
                let of_commit = noted.entry(&made.id).or_default();
                of_commit.push((&note.session, made));
            }
        }
        let mut replaced: HashMap<String, Vec<String>> = HashMap::new();
        for rebase in &self.rebases {
            replaced.extend(replaced_in(tree, rebase, read)?);
        }
        let mut found: BTreeMap<Session, Vec<MadeCommit>> = BTreeMap::new();
        for (id, by) in &mut replaced {
            for (session, known) in noted.get(id.as_str()).into_iter().flatten() {
                let with_more = MadeCommit {
                    replaced: by.clone(),
                    ..(*known).clone()
                };
                found.entry((*session).clone()).or_default().push(with_more);
            }
        }
        let holding = Holding {
            tree,
            notes: &notes,
        };
        for new in &self.commits {
            let line = &new.line;
            let Some(commit) = read.get(&line.to) else {
                continue;
            };
            if noted.contains_key(line.to.as_str()) {
                continue;
            }
            let files: BTreeSet<&PathBuf> =
                commit.files.iter().map(|listed| &listed.path).collect();
            let only_replays = line.act.replays();
            let holds = match &new.work_tree {
                Some(work_tree) if !only_replays => {
                    let sessions = new.could.iter().map(|call| &call.session).collect();
                    holding.work_in(line, work_tree, &files, &sessions)?
                }
                _ => Vec::new(),
            };
            let made = MadeCommit {
                id: line.to.clone(),
                at: line.at,
                whose: Whose::PerhapsIts,
                written: Some(kept_when_rewritten(&commit.author_and_subject)),
                files_left_out: files.len().saturating_sub(NOTES_AT_MOST_FILES),
                files: files
                    .into_iter()
                    .take(NOTES_AT_MOST_FILES)
                    .cloned()
                    .map(AnyPath)
                    .collect(),
                replaced: match line.act {
                    Act::Amends => vec![line.from.clone()],
                    _ => replaced.get(&line.to).cloned().unwrap_or_default(),
                },
                only_replays,
                holds,
                its_call_was_in_that_tree: false,
            };
            let top = new.work_tree.as_deref();
            for (session, whose) in new.makers(&made.holds) {
                let mut its_calls = new.could.iter().filter(|call| call.session == session);
                let its = MadeCommit {
                    whose,
                    its_call_was_in_that_tree: its_calls.any(|call| call.was_in(top)),
                    ..made.clone()
                };
                found.entry(session).or_default().push(its);
            }
        }
        Ok(found)
    }
}

impl New {
    fn most_likely_calls(&self) -> Vec<&NotedCall> {
        let top = self.work_tree.as_deref();
        let that = |may: &dyn Fn(&NotedCall) -> bool| -> Vec<&NotedCall> {
            self.could.iter().filter(|call| may(call)).collect()
        };
        let ask_for_it = that(&|call| call.asks_for_a_commit_in(top));
        if !ask_for_it.is_empty() {
            return ask_for_it;
        }
        let ask_for_no_other = that(&|call| !call.asks_only_elsewhere(top));
        if !ask_for_no_other.is_empty() {
            return ask_for_no_other;
        }
        self.could.iter().collect()
    }

    fn makers(&self, holds: &[WorkOf]) -> Vec<(Session, Whose)> {
        let asks = |call: &NotedCall| call.asks_for_a_commit_in(self.work_tree.as_deref());
        let ran = |work: &&WorkOf| self.could.iter().any(|call| call.session == work.session);
        let whose_work = |surely: bool| -> BTreeSet<&Session> {
            let work = holds.iter().filter(ran);
            work.filter(|work| work.surely || !surely)
                .map(|work| &work.session)
                .collect()
        };
        let likely = self.most_likely_calls();
        let mut chosen = whose_work(true);
        if chosen.is_empty() {
            chosen = whose_work(false);
        }
        if chosen.is_empty() {
            return makers(&likely, asks);
        }
        let likely: BTreeSet<&Session> = likely.into_iter().map(|call| &call.session).collect();
        if chosen.is_disjoint(&likely) {
            chosen.extend(likely);
        }
        let could: Vec<&NotedCall> = self.could.iter().collect();
        makers_among(&could, &chosen, asks)
    }
}
