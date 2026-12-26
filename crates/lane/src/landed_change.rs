use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use store::Store;
use tracker::{LandingStep, On, PULL_REQUEST_STEP, WAIT_STEP, WaitInput};

use crate::Error;
use crate::git::{AUTHOR, Git, ToolError, failed};
use crate::pull_request::{
    MERGED_ALREADY_STEP, OWNER_PR_PROBE, PR_PROBE, PULL_REQUEST_MERGE_STEP, PULL_REQUEST_PUSH_STEP,
    STACK_LANDER_PR_PROBE, is_ancestor, parse_pr_arg,
};
use crate::recorded::{NotSure, Records, WhyNotSure};
use crate::session::SESSION_STEP;
use crate::undo::NotUndone;

const SQUASH: &str = "squash";
const WITH_IT: &str = "The branch with a unit's earlier work merged in";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Commit {
    pub(crate) id: String,
    pub(crate) parents: Vec<String>,
    pub(crate) told: String,
    pub(crate) authored: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) sure: Vec<String>,
    pub(crate) not_sure: Vec<NotSure>,
    pub(crate) files: BTreeSet<String>,
    pub(crate) first: String,
    pub(crate) range: Option<Range>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Range {
    pub(crate) before: String,
    pub(crate) after: String,
}

pub(crate) struct Merge {
    pub(crate) tree: String,
    pub(crate) conflicts: Option<BTreeSet<String>>,
}

enum Brought {
    ItsWholeChange,
    ItsHeadAsItIs,
    NotAllOf(String),
    FromALostHead(String),
    FromNoRecordedHead,
}

#[derive(Clone, Copy)]
pub(crate) struct Landings<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) git: Git<'a>,
    pub(crate) root: &'a Path,
}

impl Landings<'_> {
    pub(crate) fn change_of(
        &self,
        landed: &[&LandingStep],
        records: &Records,
        tip: &str,
    ) -> Result<Option<Change>, NotUndone> {
        let mut befores = Vec::new();
        let mut brought = Vec::new();
        for step in landed {
            let before = self.before(step)?;
            brought.push(self.brought(step, &before)?);
            befores.push(before);
        }
        let (range, commits) = if befores.is_empty() {
            (None, Vec::new())
        } else {
            let before = self.where_they_all_part(&befores)?;
            let not_before = format!("^{before}");
            let mut asked = vec!["--topo-order", not_before.as_str()];
            asked.extend(landed.iter().map(|step| step.commit.as_str()));
            (Some(before), self.log(&asked)?)
        };
        let within: HashSet<&str> = commits.iter().map(|commit| commit.id.as_str()).collect();
        let mut lost: BTreeSet<String> = records.lost().map(str::to_owned).collect();
        let mut doubted = Vec::new();
        for ((step, before), brought) in landed.iter().zip(befores).zip(brought) {
            if let Some(number) = step.pull_request
                && !matches!(brought, Brought::ItsWholeChange)
                && !within.contains(before.as_str())
                && (matches!(brought, Brought::ItsHeadAsItIs) || !self.squashed(step)?)
            {
                doubted.push((before, WhyNotSure::BelowPullRequest(number)));
                continue;
            }
            match brought {
                Brought::NotAllOf(head) => doubted.push((head, WhyNotSure::DidNotLandWhole)),
                Brought::FromALostHead(head) => {
                    lost.insert(head);
                }
                Brought::ItsWholeChange | Brought::ItsHeadAsItIs | Brought::FromNoRecordedHead => {}
            }
        }
        let landed_in_part: HashSet<String> =
            doubted.iter().map(|(commit, _)| commit.clone()).collect();
        let mut of_its_landings = Vec::new();
        for (commit, why) in doubted {
            of_its_landings.extend(self.one(&commit)?.map(|commit| NotSure {
                commit: commit.told,
                why,
            }));
        }
        let mut sure = Vec::new();
        let mut not_sure = Vec::new();
        for (at, commit) in commits.iter().enumerate() {
            let next = commits.get(at + 1).map(|next| &next.id).or(range.as_ref());
            let why = records
                .doubt(commit)
                .or_else(|| (commit.parents.first() != next).then_some(WhyNotSure::OutOfLine));
            match why {
                Some(why) => not_sure.push(NotSure {
                    commit: commit.told.clone(),
                    why,
                }),
                None => sure.push(commit.told.clone()),
            }
        }
        not_sure.extend(of_its_landings);
        let mut files = BTreeSet::new();
        if let (Some(before), Some(last)) = (&range, commits.first()) {
            not_sure.extend(self.built_on(landed, records, before, &within)?);
            files.extend(self.files(before, &last.id)?);
        }
        let elsewhere = self.own_work_outside(&within, records, tip)?;
        if let Some(before) = &range {
            for commit in self.own_work_not_below(before, records)? {
                let named = within.contains(commit.id.as_str())
                    || landed_in_part.contains(&commit.id)
                    || elsewhere
                        .iter()
                        .any(|other| other.authored == commit.authored);
                if named || self.is_all_new_on(before, &commit.id)? {
                    continue;
                }
                files.extend(self.files(&self.fork_of(&commit.id, before)?, &commit.id)?);
                not_sure.push(NotSure {
                    commit: commit.told,
                    why: WhyNotSure::MayHaveLandedBefore,
                });
            }
        }
        for commit in &elsewhere {
            if let Some(parent) = commit.parents.first() {
                files.extend(self.files(parent, &commit.id)?);
            }
            let why = match records.others(commit) {
                Some(others) => WhyNotSure::AnotherUnitRecordedIt(others),
                None => WhyNotSure::NotBroughtByItsLanding,
            };
            not_sure.push(NotSure {
                commit: commit.told.clone(),
                why,
            });
        }
        let elsewhere: Vec<&str> = elsewhere.iter().map(|commit| commit.id.as_str()).collect();
        let first = match (landed.first(), elsewhere.as_slice()) {
            (Some(step), _) => step.commit.clone(),
            (None, []) => return Ok(None),
            (None, commits) => self.where_they_all_part(commits)?,
        };
        not_sure.extend(lost.into_iter().map(|commit| NotSure {
            commit,
            why: WhyNotSure::LostFromTheCheckout,
        }));
        Ok(Some(Change {
            sure,
            not_sure,
            files,
            first,
            range: range.zip(commits.first()).map(|(before, last)| Range {
                before,
                after: last.id.clone(),
            }),
        }))
    }

    fn own_work_outside(
        &self,
        within: &HashSet<&str>,
        records: &Records,
        tip: &str,
    ) -> Result<Vec<Commit>, NotUndone> {
        let known = records.own_known();
        if known.is_empty() {
            return Ok(Vec::new());
        }
        let below_all_of_it = format!("^{}^@", self.where_they_all_part(&known)?);
        let mut outside = self.log(&["--topo-order", tip, &below_all_of_it])?;
        outside.retain(|commit| !within.contains(commit.id.as_str()) && records.is_own(commit));
        Ok(outside)
    }

    fn own_work_not_below(
        &self,
        before: &str,
        records: &Records,
    ) -> Result<Vec<Commit>, NotUndone> {
        let known = records.own_known();
        if known.is_empty() {
            return Ok(Vec::new());
        }
        let not_before = format!("^{before}");
        let mut asked = vec!["--topo-order", not_before.as_str()];
        asked.extend(known);
        let mut own = self.log(&asked)?;
        own.retain(|commit| records.recorded(&commit.id));
        Ok(own)
    }

    pub(crate) fn is_all_new_on(&self, before: &str, commit: &str) -> Result<bool, NotUndone> {
        let fork = self.fork_of(commit, before)?;
        let Ok(tree) = self.merged(&fork, before, commit)? else {
            return Ok(false);
        };
        let with_it = self.commit(&tree, before, WITH_IT)?;
        self.adds_the_whole_of(commit, before, &with_it)
    }

    pub(crate) fn fork_of(&self, commit: &str, before: &str) -> Result<String, ToolError> {
        self.git.run(self.root, &["merge-base", commit, before])
    }

    fn adds_the_whole_of(
        &self,
        commit: &str,
        before: &str,
        after: &str,
    ) -> Result<bool, NotUndone> {
        let fork = self.fork_of(commit, before)?;
        let without_it = self.merged(commit, after, &fork)?;
        Ok(without_it == Ok(self.tree_of(before)?))
    }

    fn built_on(
        &self,
        landed: &[&LandingStep],
        records: &Records,
        before: &str,
        within: &HashSet<&str>,
    ) -> Result<Vec<NotSure>, NotUndone> {
        let start: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT starts_from FROM unit WHERE id = ?1",
                params![records.unit().0],
                |row| row.get(0),
            )
            .optional()?;
        let mut from: Vec<String> = start.flatten().into_iter().collect();
        for step in landed {
            if step.pull_request.is_some() {
                from.extend(recorded_head(self.conn, step)?);
            }
        }
        let mut known = Vec::new();
        for commit in from {
            if self.has(&commit)? {
                known.push(commit);
            }
        }
        if known.is_empty() {
            return Ok(Vec::new());
        }
        let not_before = format!("^{before}");
        let mut asked = vec!["--topo-order", not_before.as_str()];
        asked.extend(known.iter().map(String::as_str));
        Ok(self
            .log(&asked)?
            .into_iter()
            .filter(|commit| !within.contains(commit.id.as_str()))
            .filter_map(|commit| {
                Some(NotSure {
                    why: WhyNotSure::HoldsWorkOf(records.others(&commit)?),
                    commit: commit.told,
                })
            })
            .collect())
    }

    fn before(&self, step: &LandingStep) -> Result<String, ToolError> {
        match (&step.onto, step.pull_request) {
            (Some(onto), None) => Ok(onto.clone()),
            _ => self.first_parent(&step.commit),
        }
    }

    fn brought(&self, step: &LandingStep, before: &str) -> Result<Brought, NotUndone> {
        let landed = self.one(&step.commit)?;
        if landed.is_some_and(|landed| landed.parents.len() > 1) {
            return Ok(Brought::ItsWholeChange);
        }
        let Some(head) = recorded_head(self.conn, step)? else {
            return Ok(Brought::FromNoRecordedHead);
        };
        Ok(if !self.has(&head)? {
            Brought::FromALostHead(head)
        } else if self.holds(&step.commit, &head)? {
            Brought::ItsHeadAsItIs
        } else if self.adds_the_whole_of(&head, before, &step.commit)? {
            Brought::ItsWholeChange
        } else {
            Brought::NotAllOf(head)
        })
    }

    pub(crate) fn files_of(&self, step: &LandingStep) -> Result<BTreeSet<String>, NotUndone> {
        let before = self.before(step)?;
        if step.pull_request.is_some()
            && let Some(head) = recorded_head(self.conn, step)?
            && self.has(&head)?
        {
            return Ok(self.files(&self.fork_of(&head, &before)?, &head)?);
        }
        Ok(self.files(&before, &step.commit)?)
    }

    fn where_they_all_part<C: AsRef<str>>(&self, commits: &[C]) -> Result<String, ToolError> {
        let mut asked = vec!["merge-base", "--octopus"];
        asked.extend(commits.iter().map(AsRef::as_ref));
        self.git.run(self.root, &asked)
    }

    pub(crate) fn one(&self, commit: &str) -> Result<Option<Commit>, ToolError> {
        Ok(self.log(&["--no-walk", commit])?.pop())
    }

    pub(crate) fn log(&self, asked: &[&str]) -> Result<Vec<Commit>, ToolError> {
        let told = [
            "log",
            "-z",
            "--no-show-signature",
            "--format=%H%n%P%n%h %s%n%ae %at%n%B",
        ];
        let listed = self.git.run(self.root, &[&told, asked].concat())?;
        Ok(listed
            .split('\0')
            .filter_map(|told| {
                let mut lines = told.splitn(4, '\n');
                Some(Commit {
                    id: lines.next()?.to_owned(),
                    parents: lines
                        .next()?
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect(),
                    told: lines.next()?.to_owned(),
                    authored: lines.next()?.trim_end().to_owned(),
                })
            })
            .collect())
    }

    pub(crate) fn tree_of(&self, commit: &str) -> Result<String, ToolError> {
        self.git
            .run(self.root, &["rev-parse", &format!("{commit}^{{tree}}")])
    }

    pub(crate) fn holds(&self, commit: &str, ancestor: &str) -> Result<bool, ToolError> {
        is_ancestor(&self.git, self.root, ancestor, commit)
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

    pub(crate) fn all_of(&self, commit: &str) -> Result<HashSet<String>, ToolError> {
        let listed = self.git.run(self.root, &["rev-list", commit])?;
        Ok(listed.lines().map(str::to_owned).collect())
    }

    pub(crate) fn on_the_way(
        &self,
        before: &str,
        after: &str,
    ) -> Result<HashSet<String>, ToolError> {
        let not_before = format!("^{before}");
        let asked = ["rev-list", "--ancestry-path", after, &not_before];
        let listed = self.git.run(self.root, &asked)?;
        Ok(listed.lines().map(str::to_owned).collect())
    }

    pub(crate) fn forks_of(&self, one: &str, other: &str) -> Result<Vec<String>, ToolError> {
        let args = ["merge-base", "--all", one, other];
        let ran = self.git.ran(self.root, &args)?;
        match ran.code {
            Some(0) => Ok(ran.stdout.lines().map(str::to_owned).collect()),
            Some(1) => Ok(Vec::new()),
            _ => Err(failed(self.root, &args, &ran)),
        }
    }

    pub(crate) fn files(&self, before: &str, after: &str) -> Result<BTreeSet<String>, ToolError> {
        let listed = self.git.run(
            self.root,
            &["diff", "--name-only", "--no-renames", "-z", before, after],
        )?;
        Ok(listed
            .split('\0')
            .filter(|file| !file.is_empty())
            .map(str::to_owned)
            .collect())
    }

    pub(crate) fn merged(
        &self,
        base: &str,
        ours: &str,
        theirs: &str,
    ) -> Result<Result<String, Vec<String>>, ToolError> {
        let merge = self.merge(base, ours, theirs)?;
        Ok(match merge.conflicts {
            None => Ok(merge.tree),
            Some(files) => Err(files.into_iter().collect()),
        })
    }

    pub(crate) fn merge(&self, base: &str, ours: &str, theirs: &str) -> Result<Merge, ToolError> {
        let base = format!("--merge-base={base}");
        let args = [
            "merge-tree",
            "--write-tree",
            "-z",
            "--name-only",
            "--no-messages",
            &base,
            ours,
            theirs,
        ];
        let ran = self.git.ran(self.root, &args)?;
        let mut said = ran.stdout.split('\0').filter(|part| !part.is_empty());
        let (Some(code @ (0 | 1)), Some(tree)) = (ran.code, said.next()) else {
            return Err(failed(self.root, &args, &ran));
        };
        Ok(Merge {
            tree: tree.trim().to_owned(),
            conflicts: (code == 1).then(|| said.map(str::to_owned).collect()),
        })
    }

    pub(crate) fn commit(
        &self,
        tree: &str,
        parent: &str,
        message: &str,
    ) -> Result<String, ToolError> {
        let mut args = AUTHOR.to_vec();
        args.extend(["commit-tree", tree, "-p", parent, "-m", message]);
        self.git.run(self.root, &args)
    }

    fn first_parent(&self, commit: &str) -> Result<String, ToolError> {
        self.git.run(
            self.root,
            &["rev-parse", "--verify", &format!("{commit}^1")],
        )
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
}

pub fn landed_heads(store: &Store) -> Result<Vec<String>, Error> {
    let conn = store.sql()?;
    let mut heads = Vec::new();
    for landing in tracker::landings(conn)? {
        heads.extend(recorded_head(conn, &landing)?);
        heads.push(landing.commit);
    }
    Ok(heads)
}

pub(crate) fn recorded_head(
    conn: &Connection,
    landing: &LandingStep,
) -> rusqlite::Result<Option<String>> {
    let Some(number) = landing.pull_request else {
        return landed_from(conn, landing);
    };
    let steps: Vec<(String, String, Option<String>)> = conn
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

fn landed_from(conn: &Connection, landing: &LandingStep) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT coalesce(
           (SELECT commit_sha FROM candidate WHERE unit = ?1 AND attempt = ?2
            ORDER BY id DESC LIMIT 1),
           (SELECT json_extract(result, '$.commit') FROM effect
            WHERE unit = ?1 AND attempt = ?2 AND id < ?3 AND kind = ?4
              AND json_extract(result, '$.said') = 'done' ORDER BY id DESC LIMIT 1))",
        params![
            landing.unit.0,
            landing.attempt,
            landing.effect,
            SESSION_STEP
        ],
        |row| row.get(0),
    )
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
