use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use tracker::{LandingStep, On, PULL_REQUEST_STEP, WAIT_STEP, WaitInput};

use crate::git::{AUTHOR, Git, ToolError, failed};
use crate::pull_request::{
    MERGED_ALREADY_STEP, OWNER_PR_PROBE, PR_PROBE, PULL_REQUEST_MERGE_STEP, PULL_REQUEST_PUSH_STEP,
    STACK_LANDER_PR_PROBE, is_ancestor, parse_pr_arg,
};
use crate::recorded::{NotSure, Records, WhyNotSure};
use crate::undo::NotUndone;

const SQUASH: &str = "squash";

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
        let mut not_sure = Vec::new();
        for step in landed {
            let before = self.before(step)?;
            if let Some(number) = step.pull_request
                && !self.landed_as_one_commit(step, number, &before)?
            {
                not_sure.push((before.clone(), WhyNotSure::BelowPullRequest(number)));
            }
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
        not_sure.retain(|(commit, _)| !within.contains(commit.as_str()));
        let mut below = Vec::new();
        for (commit, why) in not_sure {
            below.extend(self.one(&commit)?.map(|commit| NotSure {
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
        not_sure.extend(below);
        let mut files = BTreeSet::new();
        if let (Some(before), Some(last)) = (&range, commits.first()) {
            not_sure.extend(self.built_on(landed, records, before, &within)?);
            files.extend(self.files(before, &last.id)?);
        }
        let mut elsewhere = Vec::new();
        for own in records.own() {
            if !within.contains(own.as_str()) && self.has(own)? && self.holds(tip, own)? {
                elsewhere.push(own.as_str());
            }
        }
        if !elsewhere.is_empty() {
            elsewhere.sort_unstable();
            for commit in self.log(&[&["--no-walk"], elsewhere.as_slice()].concat())? {
                if let Some(parent) = commit.parents.first() {
                    files.extend(self.files(parent, &commit.id)?);
                }
                let why = match records.others(&commit) {
                    Some(others) => WhyNotSure::AnotherUnitRecordedIt(others),
                    None => WhyNotSure::NotBroughtByItsLanding,
                };
                not_sure.push(NotSure {
                    commit: commit.told,
                    why,
                });
            }
        }
        let first = match (landed.first(), elsewhere.as_slice()) {
            (Some(step), _) => step.commit.clone(),
            (None, []) => return Ok(None),
            (None, commits) => self.where_they_all_part(commits)?,
        };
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
            if let Some(number) = step.pull_request {
                from.extend(self.recorded_head(step, number)?);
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

    fn landed_as_one_commit(
        &self,
        step: &LandingStep,
        number: u64,
        before: &str,
    ) -> Result<bool, NotUndone> {
        if self.squashed(step)? {
            return Ok(true);
        }
        let landed = self.one(&step.commit)?;
        if landed.is_some_and(|landed| landed.parents.len() > 1) {
            return Ok(true);
        }
        let Some(head) = self.known_head(step, number)? else {
            return Ok(false);
        };
        if self.holds(&step.commit, &head)? {
            return Ok(false);
        }
        let base = self.git.run(self.root, &["merge-base", &head, before])?;
        let without_all_of_it = self.merged(&head, &step.commit, &base)?;
        Ok(without_all_of_it == Ok(self.tree_of(before)?))
    }

    pub(crate) fn files_of(&self, step: &LandingStep) -> Result<BTreeSet<String>, NotUndone> {
        let before = self.before(step)?;
        if let Some(number) = step.pull_request
            && let Some(head) = self.known_head(step, number)?
        {
            let base = self.git.run(self.root, &["merge-base", &head, &before])?;
            return Ok(self.files(&base, &head)?);
        }
        Ok(self.files(&before, &step.commit)?)
    }

    fn known_head(&self, step: &LandingStep, number: u64) -> Result<Option<String>, NotUndone> {
        match self.recorded_head(step, number)? {
            Some(head) if self.has(&head)? => Ok(Some(head)),
            _ => Ok(None),
        }
    }

    fn where_they_all_part<C: AsRef<str>>(&self, commits: &[C]) -> Result<String, ToolError> {
        let mut asked = vec!["merge-base", "--octopus"];
        asked.extend(commits.iter().map(AsRef::as_ref));
        self.git.run(self.root, &asked)
    }

    fn one(&self, commit: &str) -> Result<Option<Commit>, ToolError> {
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
