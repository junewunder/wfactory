use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;

use crate::change::local::Local;
use crate::change::{AddedCommit, Check, Finding, Found, counted, short};

const MOST_COMMITS: usize = 200;
const MOST_MERGES: usize = 1000;
const MERGES_AT_ONCE: usize = 25;

struct Place {
    commit: String,
    tree: String,
    subject: String,
    paths: BTreeSet<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Put {
    Cleanly { tree: String },
    WithConflicts,
}

impl Put {
    fn leaves(&self, before: &str) -> bool {
        matches!(self, Put::Cleanly { tree } if tree == before)
    }
}

struct Asked {
    tree: String,
    parents: Vec<String>,
}

fn puts(said: &[u8]) -> Option<Vec<Put>> {
    let said = String::from_utf8_lossy(said);
    let mut fields = said.split('\0');
    let mut puts = Vec::new();
    while let Some(clean) = fields.next().filter(|field| !field.is_empty()) {
        let tree = fields.next()?.to_owned();
        puts.push(match clean {
            "1" => Put::Cleanly { tree },
            _ => Put::WithConflicts,
        });
        while !fields.next()?.is_empty() {}
    }
    Some(puts)
}

impl Local {
    fn put(&self, from: &str, to: &str, onto: &[&str]) -> anyhow::Result<Vec<Put>> {
        let asked: String = onto
            .iter()
            .map(|onto| format!("{from} -- {onto} {to}\n"))
            .collect();
        let said = self.given(&["merge-tree", "--stdin", "--no-messages"], &asked)?;
        puts(&said)
            .filter(|puts| puts.len() == onto.len())
            .context("git merge-tree gave an answer that cannot be read")
    }

    fn about(&self, commits: &[&str]) -> anyhow::Result<BTreeMap<String, Asked>> {
        let asked: String = commits.iter().map(|commit| format!("{commit}\n")).collect();
        let args = [
            "rev-list",
            "--stdin",
            "--no-walk=unsorted",
            "--no-commit-header",
            "--format=%H %T %P",
        ];
        let said = self.given(&args, &asked)?;
        Ok(String::from_utf8_lossy(&said)
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace().map(str::to_owned);
                let commit = fields.next()?;
                let tree = fields.next()?;
                let parents = fields.collect();
                Some((commit, Asked { tree, parents }))
            })
            .collect())
    }

    fn places_since(&self, fork_point: &str, paths: &str) -> anyhow::Result<Vec<Place>> {
        let asked = format!("{}\n^{fork_point}\n--\n{paths}", self.base_commit);
        let args = [
            "--literal-pathspecs",
            "rev-list",
            "--topo-order",
            "--reverse",
            "--no-merges",
            "--no-commit-header",
            "--format=%H %T %s",
            "--stdin",
        ];
        let said = self.given(&args, &asked)?;
        let said = String::from_utf8_lossy(&said);
        let mut places = Vec::new();
        let mut commits = Vec::new();
        for line in said.lines() {
            let mut fields = line.splitn(3, ' ');
            let (Some(commit), Some(tree)) = (fields.next(), fields.next()) else {
                continue;
            };
            let subject = fields.next().unwrap_or_default();
            commits.push(AddedCommit {
                id: commit.to_owned(),
                subject: String::new(),
            });
            places.push(Place {
                commit: commit.to_owned(),
                tree: tree.to_owned(),
                subject: subject.to_owned(),
                paths: BTreeSet::new(),
            });
        }
        let mut touched: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (commit, entry) in self.by_commit(&commits)? {
            touched.entry(commit).or_default().insert(entry.path);
        }
        for place in &mut places {
            place.paths = touched.remove(&place.commit).unwrap_or_default();
        }
        Ok(places)
    }
}

struct Search<'l> {
    local: &'l Local,
    about: BTreeMap<String, Asked>,
    places: BTreeMap<String, Vec<Place>>,
    landed: BTreeMap<String, String>,
    merges_left: usize,
    unfinished: usize,
}

impl Search<'_> {
    fn tree(&self, commit: &str) -> Option<&str> {
        self.about.get(commit).map(|asked| &*asked.tree)
    }

    fn brought(
        &mut self,
        fork_point: &str,
        from: &str,
        to: &str,
    ) -> anyhow::Result<Option<String>> {
        let local = self.local;
        let paths: BTreeSet<String> = local
            .between(from, to)?
            .into_iter()
            .map(|entry| entry.path)
            .collect();
        let places: Vec<&Place> = self
            .places
            .get(fork_point)
            .into_iter()
            .flatten()
            .filter(|place| !paths.is_empty() && paths.is_subset(&place.paths))
            .collect();
        if places.is_empty() {
            return Ok(None);
        }
        let ends = [&*local.base_commit, fork_point];
        let leaves =
            |put: &Put, commit: &str| self.tree(commit).is_some_and(|tree| put.leaves(tree));
        let puts = local.put(from, to, &ends)?;
        let [now, before] = puts.as_slice() else {
            return Ok(None);
        };
        let is_still_there = match now {
            Put::WithConflicts => true,
            Put::Cleanly { tree } => {
                let brought_again: BTreeSet<String> = local
                    .between(&local.base_commit, tree)?
                    .into_iter()
                    .map(|entry| entry.path)
                    .collect();
                !paths.is_subset(&brought_again)
            }
        };
        if !is_still_there || leaves(before, fork_point) {
            return Ok(None);
        }
        for some in places.chunks(MERGES_AT_ONCE) {
            if self.merges_left < some.len() {
                self.unfinished += 1;
                return Ok(None);
            }
            self.merges_left -= some.len();
            let onto: Vec<&str> = some.iter().map(|place| &*place.commit).collect();
            let puts = local.put(from, to, &onto)?;
            if let Some((place, _)) = some
                .iter()
                .zip(&puts)
                .find(|(place, put)| put.leaves(&place.tree))
            {
                return Ok(Some(format!(
                    "its change is already on {} as {} \"{}\"",
                    local.base,
                    short(&place.commit),
                    place.subject
                )));
            }
        }
        Ok(None)
    }

    fn takes(&mut self, commits: &str, reason: &str) {
        for commit in commits.lines() {
            self.landed
                .entry(commit.to_owned())
                .or_insert_with(|| reason.to_owned());
        }
    }

    fn together(&mut self, forks: &[(&str, String)]) -> anyhow::Result<()> {
        let mut last_landed: BTreeMap<&str, &str> = BTreeMap::new();
        for (commit, fork_point) in forks {
            let from = match last_landed.get(&**fork_point) {
                Some(last) if self.local.is_below(last, commit)? => *last,
                _ => fork_point,
            };
            if let Some(reason) = self.brought(fork_point, from, commit)? {
                let without_the_base = format!("^{}", self.local.base_commit);
                let covered = self.local.run(&["rev-list", commit, &without_the_base])?;
                self.takes(&covered, &reason);
                last_landed.insert(fork_point, commit);
            }
        }
        Ok(())
    }

    fn alone(&mut self, forks: &[(&str, String)]) -> anyhow::Result<()> {
        for (commit, fork_point) in forks {
            if self.landed.contains_key(*commit) {
                continue;
            }
            let parents = self.about.get(*commit).map(|asked| asked.parents.clone());
            let Some([parent]) = parents.as_deref() else {
                continue;
            };
            if parent != fork_point
                && let Some(reason) = self.brought(fork_point, parent, commit)?
            {
                self.takes(commit, &reason);
            }
        }
        Ok(())
    }
}

impl Local {
    fn is_below(&self, below: &str, commit: &str) -> anyhow::Result<bool> {
        let ran = self
            .git
            .ran(&self.root, &["merge-base", "--is-ancestor", below, commit])?;
        Ok(ran.code == Some(0))
    }

    fn landed(&self, commits: &[AddedCommit]) -> anyhow::Result<Search<'_>> {
        let mut forks = Vec::new();
        for commit in commits {
            let shared = self
                .git
                .ran(&self.root, &["merge-base", &self.base_commit, &commit.id])?;
            let fork_point = shared.stdout.trim().to_owned();
            if !fork_point.is_empty() {
                forks.push((&*commit.id, fork_point));
            }
        }
        let touched: BTreeSet<String> = self
            .by_commit(commits)?
            .into_iter()
            .map(|(_, entry)| format!("{}\n", entry.path))
            .collect();
        let touched: String = touched.into_iter().collect();
        let fork_points: BTreeSet<&String> =
            forks.iter().map(|(_, fork_point)| fork_point).collect();
        let mut places = BTreeMap::new();
        for fork_point in &fork_points {
            places.insert(
                (*fork_point).clone(),
                self.places_since(fork_point, &touched)?,
            );
        }
        let named: Vec<&str> = commits
            .iter()
            .map(|commit| &*commit.id)
            .chain(fork_points.iter().map(|fork_point| &***fork_point))
            .chain([&*self.base_commit])
            .collect();
        let mut search = Search {
            local: self,
            about: self.about(&named)?,
            places,
            landed: BTreeMap::new(),
            merges_left: MOST_MERGES,
            unfinished: 0,
        };
        search.together(&forks)?;
        search.alone(&forks)?;
        Ok(search)
    }
}

pub fn already_on_the_base(local: &Local, commits: &[AddedCommit], found: &mut Found) {
    const ABOUT: &str = "whether a change is already on the base";
    let compared = commits.get(..MOST_COMMITS).unwrap_or(commits);
    if compared.len() < commits.len() {
        found.leaves_out(format!(
            "{ABOUT}: only the oldest {} of {} commits were compared",
            compared.len(),
            commits.len()
        ));
    }
    let searched = local.landed(compared).map(|search| {
        if search.unfinished > 0 {
            found.leaves_out(format!(
                "{ABOUT}: the search stopped after {MOST_MERGES} merges, with {} not compared to the end",
                counted(search.unfinished, "change")
            ));
        }
        compared
            .iter()
            .filter_map(|commit| {
                let reason = search.landed.get(&commit.id)?;
                Some(Finding::of(
                    Check::AlreadyOnTheBase,
                    commit.human(),
                    reason.clone(),
                ))
            })
            .collect()
    });
    found.takes(ABOUT, searched);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_answer_of_merge_tree_is_read_whatever_files_conflict() {
        let said = b"0\x00aa\x00100644 bb 2\x091\x00100644 cc 3\x091\x00\x001\x00dd\x00\x001\x00ee\x00\x00";
        let clean = |tree: &str| Put::Cleanly {
            tree: tree.to_owned(),
        };
        assert_eq!(
            puts(said),
            Some(vec![Put::WithConflicts, clean("dd"), clean("ee")])
        );
        assert_eq!(puts(b""), Some(Vec::new()));
        assert_eq!(puts(b"1\x00dd"), None);
    }
}
