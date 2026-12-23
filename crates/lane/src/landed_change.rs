use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use rusqlite::{Connection, params};
use serde_json::Value;
use tracker::{LandingStep, On, PULL_REQUEST_STEP, UnitId, WAIT_STEP, WaitInput};

use crate::git::{AUTHOR, Git, ToolError, failed};
use crate::made_by::{Below, Brought};
use crate::pull_request::{
    MERGED_ALREADY_STEP, OWNER_PR_PROBE, PR_PROBE, PULL_REQUEST_MERGE_STEP, PULL_REQUEST_PUSH_STEP,
    STACK_LANDER_PR_PROBE, is_ancestor, parse_pr_arg,
};
use crate::undo::NotUndone;

const SQUASH: &str = "squash";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) before: String,
    pub(crate) after: String,
    pub(crate) left_beside: Vec<String>,
    pub(crate) of_others: Vec<(UnitId, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Found {
    Change(Change),
    CannotBeToldApart(Mixed),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mixed {
    pub(crate) change: Change,
    pub(crate) files: Vec<String>,
    pub(crate) with: BTreeSet<UnitId>,
}

#[derive(Clone, Copy)]
pub(crate) struct Landings<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) git: Git<'a>,
    pub(crate) root: &'a Path,
    pub(crate) remote: Option<&'a str>,
}

struct Head {
    commit: String,
    squashed: bool,
}

enum Recorded {
    Head(Head),
    Missing { head: Option<String> },
}

impl Landings<'_> {
    pub(crate) fn change_of(
        &self,
        landing: &LandingStep,
        brought: &Brought,
    ) -> Result<Found, NotUndone> {
        match self.with_what_came_along(landing)? {
            Found::Change(change) => self.without(change, landing.unit, brought),
            unclear @ Found::CannotBeToldApart(_) => Ok(unclear),
        }
    }

    pub(crate) fn with_what_came_along(&self, landing: &LandingStep) -> Result<Found, NotUndone> {
        Ok(match (&landing.onto, landing.pull_request) {
            (Some(onto), None) => Found::Change(Change {
                before: onto.clone(),
                after: landing.commit.clone(),
                left_beside: Vec::new(),
                of_others: Vec::new(),
            }),
            (_, Some(number)) => self.merged_by_pull_request(landing, number)?,
            (None, None) => Found::Change(self.whole(&landing.commit)?),
        })
    }

    pub(crate) fn whole(&self, commit: &str) -> Result<Change, ToolError> {
        Ok(Change {
            before: self.first_parent(commit)?,
            after: commit.to_owned(),
            left_beside: Vec::new(),
            of_others: Vec::new(),
        })
    }

    pub(crate) fn commits_landed_by_each(
        &self,
        landings: &[LandingStep],
    ) -> Result<Vec<(UnitId, String)>, NotUndone> {
        let mut brought = Vec::new();
        for landing in landings.iter().filter(|landing| !landing.added_nothing()) {
            brought.push((landing.unit, landing.commit.clone()));
            if let Some(number) = landing.pull_request
                && let Some(head) = self.recorded_head(landing, number)?
            {
                brought.push((landing.unit, head));
            }
        }
        Ok(brought)
    }

    pub(crate) fn has(&self, commit: &str) -> Result<bool, ToolError> {
        let ran = self.git.ran(
            self.root,
            &["cat-file", "-e", &format!("{commit}^{{commit}}")],
        )?;
        Ok(ran.code == Some(0))
    }

    pub(crate) fn between(&self, before: &str, after: &str) -> Result<HashSet<String>, ToolError> {
        let listed = self
            .git
            .run(self.root, &["rev-list", after, &format!("^{before}")])?;
        Ok(listed.lines().map(str::to_owned).collect())
    }

    pub(crate) fn newest_first(&self, before: &str, after: &str) -> Result<Vec<String>, ToolError> {
        let asked = ["rev-list", "--topo-order", after, &format!("^{before}")];
        let listed = self.git.run(self.root, &asked)?;
        Ok(listed.lines().map(str::to_owned).collect())
    }

    pub(crate) fn own_commits(&self, change: &Change) -> Result<Vec<String>, ToolError> {
        let listed = self.git.run(
            self.root,
            &[
                "log",
                "--no-show-signature",
                "--no-merges",
                "--format=%H %h %s",
                &change.after,
                &format!("^{}", change.before),
            ],
        )?;
        Ok(listed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(commit, _)| !change.of_others.iter().any(|(_, other)| other == commit))
            .map(|(_, told)| told.to_owned())
            .collect())
    }

    pub(crate) fn files(&self, change: &Change) -> Result<BTreeSet<String>, ToolError> {
        let listed = self.git.run(
            self.root,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                &change.before,
                &change.after,
            ],
        )?;
        Ok(listed
            .split('\0')
            .filter(|file| !file.is_empty())
            .map(str::to_owned)
            .collect())
    }

    pub(crate) fn merged(
        &self,
        base: Option<&str>,
        ours: &str,
        theirs: &str,
    ) -> Result<Result<String, Vec<String>>, ToolError> {
        let base = base.map(|base| format!("--merge-base={base}"));
        let mut args = vec![
            "merge-tree",
            "--write-tree",
            "-z",
            "--name-only",
            "--no-messages",
        ];
        args.extend(base.as_deref());
        args.extend([ours, theirs]);
        let ran = self.git.ran(self.root, &args)?;
        let mut said = ran.stdout.split('\0').filter(|part| !part.is_empty());
        match (ran.code, said.next()) {
            (Some(0), Some(tree)) => Ok(Ok(tree.trim().to_owned())),
            (Some(1), Some(_)) => {
                let files: BTreeSet<&str> = said.collect();
                Ok(Err(files.into_iter().map(str::to_owned).collect()))
            }
            _ => Err(failed(self.root, &args, &ran)),
        }
    }

    pub(crate) fn commit(
        &self,
        tree: &str,
        parents: &[&str],
        message: &str,
    ) -> Result<String, ToolError> {
        let mut args = AUTHOR.to_vec();
        args.extend(["commit-tree", tree]);
        for parent in parents {
            args.extend(["-p", parent]);
        }
        args.extend(["-m", message]);
        self.git.run(self.root, &args)
    }

    fn parents(&self, commit: &str) -> Result<Vec<String>, ToolError> {
        let listed = self
            .git
            .run(self.root, &["rev-list", "--parents", "-n", "1", commit])?;
        Ok(listed
            .split_whitespace()
            .skip(1)
            .map(str::to_owned)
            .collect())
    }

    fn first_parent(&self, commit: &str) -> Result<String, ToolError> {
        self.git.run(
            self.root,
            &["rev-parse", "--verify", &format!("{commit}^1")],
        )
    }

    pub(crate) fn holds(&self, commit: &str, ancestor: &str) -> Result<bool, ToolError> {
        is_ancestor(&self.git, self.root, ancestor, commit)
    }

    fn merged_by_pull_request(
        &self,
        landing: &LandingStep,
        number: u64,
    ) -> Result<Found, NotUndone> {
        let landed = &landing.commit;
        let parents = self.parents(landed)?;
        let head = match self.head_of(landing, number)? {
            Recorded::Head(head) => head,
            Recorded::Missing { .. } if parents.len() > 1 => {
                return Ok(Found::Change(self.whole(landed)?));
            }
            Recorded::Missing { .. } if self.names_the_pull_request(landed, number)? => {
                return Ok(Found::Change(self.whole(landed)?));
            }
            Recorded::Missing { head } => {
                return Err(NotUndone::HeadMissing {
                    unit: landing.unit,
                    number,
                    head,
                    commit: landed.clone(),
                    remote: self.remote.unwrap_or("origin").to_owned(),
                });
            }
        };
        if self.holds(landed, &head.commit)? {
            return self.where_it_was_merged(landing, &head.commit);
        }
        let mut before = self.first_parent(landed)?;
        if !head.squashed {
            let own = self.authored_since(landed, &head.commit)?;
            if own.contains(&self.authored(landed)?) {
                while own.contains(&self.authored(&before)?) {
                    before = self.first_parent(&before)?;
                }
            }
        }
        Ok(Found::Change(Change {
            before,
            after: landed.clone(),
            left_beside: Vec::new(),
            of_others: Vec::new(),
        }))
    }

    fn where_it_was_merged(&self, landing: &LandingStep, head: &str) -> Result<Found, NotUndone> {
        let mut at = landing.commit.clone();
        let mut merged_onto: Option<(String, String)> = None;
        loop {
            while at != head {
                let below = self.parents(&at)?.into_iter().next();
                match below {
                    Some(below) if self.holds(&below, head)? => at = below,
                    _ => break,
                }
            }
            if at == head {
                break;
            }
            let parents = self.parents(&at)?;
            let mut brings = None;
            for parent in parents.iter().skip(1) {
                if self.holds(parent, head)? {
                    brings = Some(parent.clone());
                    break;
                }
            }
            let (Some(onto), Some(brings)) = (parents.first().cloned(), brings) else {
                return Ok(Found::Change(self.whole(&at)?));
            };
            if brings == head {
                let beside = parents.iter().skip(1).filter(|parent| **parent != brings);
                return Ok(match self.with_all(onto, beside)? {
                    Ok(before) => Found::Change(Change {
                        before,
                        after: at,
                        left_beside: Vec::new(),
                        of_others: Vec::new(),
                    }),
                    Err(files) => Found::CannotBeToldApart(Mixed {
                        change: self.whole(&at)?,
                        files,
                        with: BTreeSet::new(),
                    }),
                });
            }
            merged_onto = Some((onto, brings.clone()));
            at = brings;
        }
        let (before, left_beside) = match merged_onto {
            Some((onto, brings)) => (
                self.git.run(self.root, &["merge-base", head, &onto])?,
                self.git
                    .run(
                        self.root,
                        &[
                            "log",
                            "--no-show-signature",
                            "--no-merges",
                            "--format=%h %s",
                            &brings,
                            &format!("^{head}"),
                            &format!("^{onto}"),
                        ],
                    )?
                    .lines()
                    .map(str::to_owned)
                    .collect(),
            ),
            None => (self.where_it_parted(landing.unit, head)?, Vec::new()),
        };
        Ok(Found::Change(Change {
            before,
            after: head.to_owned(),
            left_beside,
            of_others: Vec::new(),
        }))
    }

    fn where_it_parted(&self, unit: UnitId, head: &str) -> Result<String, NotUndone> {
        let bases: Vec<String> = self
            .conn
            .prepare(
                "SELECT DISTINCT json_extract(result, '$.base') FROM effect WHERE unit = ?1
                 AND kind IN ('workspace', 'workspace_at_tip') AND result IS NOT NULL",
            )?
            .query_map([unit.0], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        let mut nearest: Option<(usize, String)> = None;
        for base in bases {
            if !self.has(&base)? {
                continue;
            }
            let met = self.git.run(self.root, &["merge-base", head, &base])?;
            let away = self.between(&met, head)?.len();
            if away > 0 && nearest.as_ref().is_none_or(|(least, _)| away < *least) {
                nearest = Some((away, met));
            }
        }
        match nearest {
            Some((_, met)) => Ok(met),
            None => Ok(self.first_parent(head)?),
        }
    }

    fn without(&self, change: Change, unit: UnitId, brought: &Brought) -> Result<Found, NotUndone> {
        let held = self.between(&change.before, &change.after)?;
        if held.is_empty() {
            return Ok(Found::Change(change));
        }
        if let Some(other) = self.lost_in(&change, &held, unit, brought)? {
            return Ok(Found::CannotBeToldApart(Mixed {
                files: self.files(&change)?.into_iter().collect(),
                change,
                with: BTreeSet::from([other]),
            }));
        }
        let others = self.of_others(&change, &held, unit, brought)?;
        let change = Change {
            of_others: others.newest_first,
            ..change
        };
        let theirs = change.of_others.iter().map(|(_, commit)| commit);
        let before = match others.below {
            Below::OnlyOthers => self.with_all(change.before.clone(), theirs)?,
            Below::WorkOfTheUnit => self.with_each_alone(&change, theirs.rev())?,
            Below::WorkOfNobodyKnown => Err(self.files(&change)?.into_iter().collect()),
        };
        Ok(match before {
            Ok(before) => Found::Change(Change { before, ..change }),
            Err(files) => Found::CannotBeToldApart(Mixed {
                files,
                with: change.of_others.iter().map(|(other, _)| *other).collect(),
                change,
            }),
        })
    }

    fn with_each_alone<'c>(
        &self,
        change: &Change,
        oldest_first: impl Iterator<Item = &'c String>,
    ) -> Result<Result<String, Vec<String>>, ToolError> {
        let mut onto = change.before.clone();
        for commit in oldest_first {
            let parents = self.parents(commit)?;
            let [parent] = parents.as_slice() else {
                return Ok(Err(self.files(change)?.into_iter().collect()));
            };
            match self.merged(Some(parent), &onto, commit)? {
                Ok(tree) => onto = self.commit(&tree, &[&onto], "what landed beside it")?,
                Err(files) => return Ok(Err(files)),
            }
        }
        Ok(Ok(onto))
    }

    fn with_all<'c>(
        &self,
        mut onto: String,
        commits: impl Iterator<Item = &'c String>,
    ) -> Result<Result<String, Vec<String>>, ToolError> {
        for commit in commits {
            if self.holds(&onto, commit)? {
                continue;
            }
            match self.merged(None, &onto, commit)? {
                Ok(tree) => {
                    onto = self.commit(&tree, &[&onto, commit], "what landed beside it")?;
                }
                Err(files) => return Ok(Err(files)),
            }
        }
        Ok(Ok(onto))
    }

    fn head_of(&self, landing: &LandingStep, number: u64) -> Result<Recorded, NotUndone> {
        let recorded = self.recorded_head(landing, number)?;
        if let Some(head) = &recorded
            && self.has(head)?
        {
            return Ok(Recorded::Head(Head {
                commit: head.clone(),
                squashed: self.squashed(landing)?,
            }));
        }
        if let Some(remote) = self.remote {
            let asked = ["fetch", "-q", remote, &format!("refs/pull/{number}/head")];
            let fetched = self.git.ran(self.root, &asked)?;
            if fetched.code == Some(0) {
                let commit = self.git.run(self.root, &["rev-parse", "FETCH_HEAD"])?;
                return Ok(Recorded::Head(Head {
                    commit,
                    squashed: self.squashed(landing)?,
                }));
            }
        }
        Ok(Recorded::Missing { head: recorded })
    }

    fn squashed(&self, landing: &LandingStep) -> Result<bool, NotUndone> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM effect WHERE unit = ?1 AND id < ?2 AND kind = ?3
               AND json_extract(result, '$.commit') = ?4 AND json_extract(input, '$.method') = ?5)",
            params![
                landing.unit.0,
                landing.effect,
                PULL_REQUEST_MERGE_STEP,
                landing.commit,
                SQUASH
            ],
            |row| row.get(0),
        )?)
    }

    fn recorded_head(
        &self,
        landing: &LandingStep,
        number: u64,
    ) -> Result<Option<String>, NotUndone> {
        let steps: Vec<(String, String, Option<String>)> = self
            .conn
            .prepare(
                "SELECT kind, input, result FROM effect WHERE unit = ?1 AND id < ?2
                 AND kind IN (?3, ?4, ?5, ?6, ?7) ORDER BY id DESC",
            )?
            .query_map(
                params![
                    landing.unit.0,
                    landing.effect,
                    WAIT_STEP,
                    PULL_REQUEST_MERGE_STEP,
                    MERGED_ALREADY_STEP,
                    PULL_REQUEST_PUSH_STEP,
                    PULL_REQUEST_STEP
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?
            .collect::<Result<_, _>>()?;
        Ok(steps
            .iter()
            .find_map(|(kind, input, result)| head_in(kind, input, result.as_deref(), number)))
    }

    fn names_the_pull_request(&self, commit: &str, number: u64) -> Result<bool, ToolError> {
        let subject = self.git.run(
            self.root,
            &["log", "-1", "--no-show-signature", "--format=%s", commit],
        )?;
        Ok(subject.trim_end().ends_with(&format!("(#{number})")))
    }

    fn authored(&self, commit: &str) -> Result<String, ToolError> {
        self.git.run(
            self.root,
            &[
                "log",
                "-1",
                "--no-show-signature",
                "--format=%ae %at %s",
                commit,
            ],
        )
    }

    fn authored_since(&self, landed: &str, head: &str) -> Result<HashSet<String>, ToolError> {
        let listed = self.git.run(
            self.root,
            &[
                "log",
                "--no-show-signature",
                "--no-merges",
                "--format=%ae %at %s",
                head,
                &format!("^{landed}"),
            ],
        )?;
        Ok(listed.lines().map(str::to_owned).collect())
    }
}

fn head_in(kind: &str, input: &str, result: Option<&str>, number: u64) -> Option<String> {
    if kind == WAIT_STEP {
        let input: WaitInput = serde_json::from_str(input).ok()?;
        return input.on.iter().find_map(|on| match on {
            On::Probe { name, arg }
                if [PR_PROBE, OWNER_PR_PROBE, STACK_LANDER_PR_PROBE].contains(&name.as_str()) =>
            {
                let (asked, head) = parse_pr_arg(arg).ok()?;
                (asked == number).then(|| head.to_owned())
            }
            _ => None,
        });
    }
    let input: Value = serde_json::from_str(input).ok()?;
    let result: Value = serde_json::from_str(result.unwrap_or("null")).ok()?;
    let (numbered, headed) = match kind {
        PULL_REQUEST_STEP => (&result, &result),
        PULL_REQUEST_PUSH_STEP => (&input, &result),
        _ => (&input, &input),
    };
    (numbered["number"].as_u64() == Some(number))
        .then(|| headed["head"].as_str().map(str::to_owned))
        .flatten()
}
