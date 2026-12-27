use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use lane::issue_comments::all_comments;
use lane::{May, Roles};
use serde::{Deserialize, Serialize};
use wf::{Gh, anyhow};

use crate::{Correction, OnGoal, Remark};

const OPENS: &str = "<!-- wf goal correction: ";
const ENDS: &str = " -->";
const CLOSED: &str = "**Correction closed**\n\n";
const MISUNDERSTOOD: &str = "**Misunderstood**\n\n";
const WANTED: &str = "\n\n**Wanted**\n\n";

#[derive(Serialize, Deserialize)]
struct Mark {
    id: String,
    goal: u64,
    mistake: Option<String>,
    issue: Option<u64>,
    extended_from: Option<u64>,
    wanted_after_bytes: Option<usize>,
}

pub fn is_correction(body: &str) -> bool {
    body.lines().next().and_then(Mark::read).is_some()
}

fn split_wanted(words: &str, offset: usize) -> Option<(&str, &str)> {
    if let Some((first, rest)) = words.split_at_checked(offset)
        && let Some(wanted) = rest.strip_prefix(WANTED)
    {
        return Some((first, wanted));
    }
    let (first, wanted) = words.split_once(WANTED)?;
    (words.rfind(WANTED)? == first.len()).then_some((first, wanted))
}

impl Mark {
    fn read(line: &str) -> Option<Mark> {
        let json = line.strip_prefix(OPENS)?.strip_suffix(ENDS)?;
        let mark: Mark = serde_json::from_str(json).ok()?;
        uuid::Uuid::parse_str(&mark.id).ok()?;
        Some(mark)
    }

    fn body(&self, remark: &Remark) -> anyhow::Result<String> {
        let json = serde_json::to_string(self)?;
        let mut body = format!(
            "{OPENS}{json}{ENDS}\n\n{MISUNDERSTOOD}{}",
            remark.misunderstood
        );
        if let Some(wanted) = &remark.wanted {
            body.push_str(WANTED);
            body.push_str(wanted);
        }
        Ok(body)
    }

    fn recorded(self, words: &str) -> Option<OnGoal> {
        let words = words.strip_prefix(MISUNDERSTOOD)?;
        let (misunderstood, wanted) = match self.wanted_after_bytes {
            Some(n) => {
                let (first, wanted) = split_wanted(words, n)?;
                (first, Some(wanted.to_owned()))
            }
            None => (words, None),
        };
        let remark = Remark {
            misunderstood: misunderstood.to_owned(),
            wanted,
            issue: self.issue,
            mistake: self.mistake,
        };
        Some(OnGoal {
            id: Some(self.id),
            reply: None,
            remark: remark.checked().ok()?,
            extended_from: self.extended_from,
        })
    }
}

pub(crate) struct Comments<'a> {
    pub gh: &'a Gh,
    pub root: &'a Path,
    pub repo: &'a str,
}

impl Comments<'_> {
    pub fn writer(&self) -> anyhow::Result<String> {
        let role = Roles::new(self.gh, self.root, self.repo).signed_in(None)?;
        anyhow::ensure!(
            role.may_approve(),
            "{}. Sign in with an account that may approve work",
            role.why
        );
        Ok(role.login)
    }

    #[tracing::instrument(skip_all, fields(repo = self.repo, goal, id))]
    pub fn post(&self, goal: u64, id: &str, recorded: &OnGoal) -> anyhow::Result<()> {
        let remark = &recorded.remark;
        let mark = Mark {
            id: id.to_owned(),
            goal,
            mistake: remark.mistake.clone(),
            issue: remark.issue,
            extended_from: recorded.extended_from,
            wanted_after_bytes: remark
                .wanted
                .as_ref()
                .map(|_| remark.misunderstood.replace("\r\n", "\n").len()),
        };
        let path = format!("repos/{}/issues/{goal}/comments", self.repo);
        self.write("POST", &path, &mark.body(remark)?)
    }

    fn write(&self, method: &str, path: &str, body: &str) -> anyhow::Result<()> {
        self.gh.run(
            self.root,
            &[
                "api",
                "--silent",
                "-X",
                method,
                path,
                "-f",
                &format!("body={body}"),
            ],
        )?;
        tracing::info!(name: "goals.correction_written", method, path, "goals.correction_written");
        Ok(())
    }

    #[tracing::instrument(skip_all, fields(repo = self.repo, goal))]
    pub fn open(
        &self,
        goal: u64,
        local: Vec<Correction>,
        close: bool,
    ) -> anyhow::Result<Vec<Correction>> {
        let roles = Roles::new(self.gh, self.root, self.repo);
        let mut permissions = BTreeMap::new();
        let mut approves = |login: &str| {
            if let Some(&approved) = permissions.get(login) {
                return Ok(approved);
            }
            let role = roles.of_now(login)?;
            if role.may == May::Unknown {
                return Err(lane::Error::Unanswered {
                    asked: format!("who may correct goal #{goal}"),
                    why: role.why,
                });
            }
            permissions.insert(login.to_owned(), role.may_approve());
            Ok(role.may_approve())
        };
        let mut shared = BTreeMap::new();
        let mut closed = BTreeSet::new();
        let mut edits = Vec::new();
        for comment in all_comments(self.gh, self.root, self.repo, goal)? {
            let Some(line) = comment.body.lines().next() else {
                continue;
            };
            let Some(mark) = Mark::read(line).filter(|mark| mark.goal == goal) else {
                continue;
            };
            let Ok(writer) = comment.checked_writer(&mut approves)? else {
                continue;
            };
            let invalid = || {
                anyhow::anyhow!(
                    "Cannot read the correction on goal #{goal} at {}. Restore the blank line after the mark, the **Misunderstood** heading and a single **Wanted** heading if used",
                    comment.url
                )
            };
            let body = comment.body.replace("\r\n", "\n");
            let words = body
                .strip_prefix(line)
                .and_then(|rest| rest.strip_prefix("\n\n"))
                .ok_or_else(invalid)?;
            if words.starts_with(CLOSED) {
                closed.insert(mark.id);
                continue;
            }
            let id = mark.id.clone();
            let recorded = mark.recorded(words).ok_or_else(invalid)?;
            shared.entry(id).or_insert(Correction {
                by: writer.login,
                at: comment.created_at,
                recorded,
            });
            if close {
                let path = format!(
                    "repos/{}/issues/comments/{}",
                    self.repo, comment.full_database_id
                );
                edits.push((path, format!("{line}\n\n{CLOSED}{words}")));
            }
        }
        let mut open = Vec::new();
        for correction in local {
            match &correction.recorded.id {
                None => open.push(correction),
                Some(id)
                    if !shared.contains_key(id)
                        && !closed.contains(id)
                        && approves(&correction.by)? =>
                {
                    shared.insert(id.clone(), correction);
                }
                Some(_) => {}
            }
        }
        if !edits.is_empty() {
            self.writer()?;
            for (path, body) in edits {
                self.write("PATCH", &path, &body)?;
            }
        }
        open.extend(
            shared
                .into_iter()
                .filter(|(id, _)| !closed.contains(id))
                .map(|(_, correction)| correction),
        );
        Ok(open)
    }
}
