mod held;
mod replaced;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use wf::first_look::WorkTree;

use self::held::Holding;
use self::replaced::replaced_in;
use crate::calls::NotedCall;
use crate::git::{CommitsRead, kept_when_rewritten};
use crate::kept::Locked;
use crate::logs::{Act, Line, Logs, NewLine, Rebase, is_of_a_head, rebases_in, work_tree_of};
use crate::note::{self, MadeCommit, Session, Whose, WorkOf};
use crate::on_disk::NANOS_IN_A_SECOND;
use crate::path_text::AnyPath;
use crate::whose::{makers, makers_among};

const NOTES_AT_MOST_FILES: usize = 1_000;

struct New {
    line: Line,
    work_tree: Option<PathBuf>,
    may_be_from_before: bool,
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
    calls: &[NotedCall],
) -> anyhow::Result<()> {
    let new = NewCommits::since_the_last_look(locked, tree, calls)?;
    let read = CommitsRead::of(tree, &new.ids().collect())?;
    new.note(locked, tree, &read, calls)
}

impl NotedCall {
    fn may_have_committed(&self, repository: &str, new: &New) -> bool {
        let second = new.line.at.as_second();
        let of = |at: i64| at.div_euclid(NANOS_IN_A_SECOND);
        self.only_files.is_none()
            && self.repositories.iter().any(|known| known == repository)
            && self.ended.is_none_or(|ended| of(ended) >= second)
            && (!new.may_be_from_before || of(self.began) <= second)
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
        for NewLine {
            line,
            log,
            may_be_from_before,
        } in &lines
        {
            let is_known = commits.iter().any(|known| known.line.to == line.to);
            if is_known || !line.act.makes_a_commit() || line.from == line.to {
                continue;
            }
            let new = New {
                line: line.clone(),
                work_tree: work_tree_of(log),
                may_be_from_before: *may_be_from_before,
            };
            if calls
                .iter()
                .any(|call| call.may_have_committed(&repository, &new))
            {
                if line.act.replays() && is_of_a_head(log) {
                    rebased.insert(log);
                }
                commits.push(new);
            }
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
        calls: &[NotedCall],
    ) -> anyhow::Result<()> {
        if !self.commits.is_empty() {
            let found = self.found(locked, tree, read, calls)?;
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
        calls: &[NotedCall],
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
            let could: Vec<&NotedCall> = calls
                .iter()
                .filter(|call| call.may_have_committed(&self.repository, new))
                .collect();
            let files: BTreeSet<&PathBuf> =
                commit.files.iter().map(|listed| &listed.path).collect();
            let only_replays = line.act.replays();
            let holds = match &new.work_tree {
                Some(work_tree) if !only_replays => {
                    let sessions = could.iter().map(|call| &call.session).collect();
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
            };
            for (session, whose) in who_made(&could, &made.holds) {
                let its = MadeCommit {
                    whose,
                    ..made.clone()
                };
                found.entry(session).or_default().push(its);
            }
        }
        Ok(found)
    }
}

fn who_made(could: &[&NotedCall], holds: &[WorkOf]) -> Vec<(Session, Whose)> {
    let asks = |call: &NotedCall| call.asks_for_a_commit;
    let ran = |work: &&WorkOf| could.iter().any(|call| call.session == work.session);
    let whose_work = |surely: bool| -> BTreeSet<&Session> {
        let work = holds.iter().filter(ran);
        work.filter(|work| work.surely || !surely)
            .map(|work| &work.session)
            .collect()
    };
    let mut chosen = whose_work(true);
    if chosen.is_empty() {
        chosen = whose_work(false);
    }
    if chosen.is_empty() {
        return makers(could, asks);
    }
    let askers: BTreeSet<&Session> = could
        .iter()
        .filter(|call| asks(call))
        .map(|call| &call.session)
        .collect();
    if chosen.is_disjoint(&askers) {
        chosen.extend(askers);
    }
    makers_among(could, &chosen, asks)
}
