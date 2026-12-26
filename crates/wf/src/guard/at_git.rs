use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use super::{Answer, Found};
use crate::report::shell::RanIn;
use crate::report::shell::git::{GitWords, what_git_would_do};

const NO_COMMIT: char = '0';
const FIELDS_IN_A_LINE: usize = 4;
const LENGTHS_OF_AN_ID: [usize; 2] = [40, 64];
const MAY_COMMIT: [&str; 4] = ["commit", "merge", "cherry-pick", "revert"];
const PUSHES: &str = "push";
pub(crate) const ASKED_AT_A_COMMIT: &str = "git's pre-commit hook";
pub(crate) const ASKED_AT_A_PUSH: &str = "git's pre-push hook";

pub type LooksAtGit = fn(&InGit) -> anyhow::Result<Option<Found>>;

#[derive(Debug, Clone, Copy)]
pub struct AtGit {
    pub looks: LooksAtGit,
    pub refuses_a_person: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InGit {
    pub folder: PathBuf,
    pub act: GitAct,
    pub answer_by: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitAct {
    Commit { index: Option<PathBuf> },
    Push { remote: String, refs: Vec<RefSent> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefSent {
    pub local_name: String,
    pub local: Option<String>,
    pub remote_name: String,
    pub remote: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KindOfAct {
    Commit,
    Push,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct ActIn {
    kind: KindOfAct,
    checkout: PathBuf,
}

impl ActIn {
    pub(crate) fn new(kind: KindOfAct, checkout: &Path) -> ActIn {
        ActIn {
            kind,
            checkout: checkout
                .canonicalize()
                .unwrap_or_else(|_| checkout.to_path_buf()),
        }
    }

    pub(super) fn each_of(calls: &[RanIn]) -> BTreeSet<ActIn> {
        calls.iter().filter_map(ActIn::of).collect()
    }

    fn of(found: &RanIn) -> Option<ActIn> {
        let kind = match GitWords::of(&found.ran.args).name {
            PUSHES => KindOfAct::Push,
            name if MAY_COMMIT.contains(&name) => KindOfAct::Commit,
            _ => return None,
        };
        let call = what_git_would_do(&found.ran, found.folder.as_deref()?);
        let checkout = call.ok()??.checkout?;
        let top = checkout.work_tree.unwrap_or(checkout.git_dir);
        Some(ActIn::new(kind, &top))
    }
}

pub fn subcommands_that_make_git_ask(logged_call: &str) -> Option<&'static [&'static str]> {
    if logged_call.starts_with(ASKED_AT_A_COMMIT) {
        Some(&MAY_COMMIT)
    } else {
        logged_call
            .starts_with(ASKED_AT_A_PUSH)
            .then_some(&[PUSHES])
    }
}

impl InGit {
    pub(crate) fn act_here(&self) -> ActIn {
        let kind = match self.act {
            GitAct::Commit { .. } => KindOfAct::Commit,
            GitAct::Push { .. } => KindOfAct::Push,
        };
        ActIn::new(kind, &self.folder)
    }
}

impl AtGit {
    pub(super) fn tells(self, found: Found, is_a_person: bool) -> Found {
        let answer = match found.answer {
            Answer::Warn => Answer::Warn,
            _ if is_a_person && !self.refuses_a_person => Answer::Warn,
            _ => Answer::Refuse,
        };
        Found { answer, ..found }
    }
}

impl RefSent {
    pub fn each_in(input: &str) -> anyhow::Result<Vec<RefSent>> {
        input
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let mut from_the_right = line.rsplitn(FIELDS_IN_A_LINE, ' ');
                let mut next = || {
                    from_the_right
                        .next()
                        .filter(|field| !field.is_empty())
                        .context("git's pre-push hook was given a line that names no two refs")
                };
                let (remote, remote_name, local) = (commit(next()?)?, next()?, commit(next()?)?);
                Ok(RefSent {
                    local_name: next()?.to_owned(),
                    local,
                    remote_name: remote_name.to_owned(),
                    remote,
                })
            })
            .collect()
    }

    pub(crate) fn in_words(&self) -> String {
        let id = |id: &Option<String>| id.clone().unwrap_or_else(|| String::from("nothing"));
        format!(
            "{} from {} to {}",
            self.remote_name,
            id(&self.remote),
            id(&self.local)
        )
    }
}

fn commit(id: &str) -> anyhow::Result<Option<String>> {
    ensure!(
        LENGTHS_OF_AN_ID.contains(&id.len()) && id.chars().all(|digit| digit.is_ascii_hexdigit()),
        "git's pre-push hook was given a line with {id:?} where the id of a commit belongs"
    );
    Ok((!id.chars().all(|digit| digit == NO_COMMIT)).then(|| id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Advice;

    #[test]
    fn a_ref_with_no_commit_on_one_side_is_made_or_deleted_there() {
        let (none, one) = ("0".repeat(40), "a1".repeat(20));
        let input = format!(
            "refs/heads/a {one} refs/heads/b {none}\n\n(delete) {none} refs/heads/c {one}\n"
        );
        let refs = RefSent::each_in(&input).unwrap();
        assert_eq!(refs.len(), 2);
        assert_eq!(
            (refs[0].local.as_ref(), refs[0].remote.as_ref()),
            (Some(&one), None)
        );
        assert_eq!(
            (refs[1].local.as_ref(), refs[1].remote.as_ref()),
            (None, Some(&one))
        );
        assert!(RefSent::each_in("refs/heads/a\n").is_err());
    }

    #[test]
    fn a_source_with_spaces_is_one_name_and_a_line_without_ids_is_reported() {
        let (one, two) = ("a1".repeat(20), "b2".repeat(32));
        for name in ["topic@{1 day ago}", ":/Greet the reader", "a  b "] {
            let line = format!("{name} {one} refs/heads/topic {two}\n");
            let sent = RefSent {
                local_name: name.to_owned(),
                local: Some(one.clone()),
                remote_name: String::from("refs/heads/topic"),
                remote: Some(two.clone()),
            };
            assert_eq!(RefSent::each_in(&line).unwrap(), [sent]);
        }
        for line in [
            format!("a day refs/heads/topic {one}"),
            format!("a {one} refs/heads/topic {}", &one[1..]),
            format!("a {one} refs/heads/topic {one} more"),
            format!("{one} refs/heads/topic {one}"),
        ] {
            assert!(RefSent::each_in(&line).is_err(), "{line}");
        }
    }

    #[test]
    fn only_a_guard_marked_for_it_refuses_a_person_and_no_guard_asks_or_refuses_once() {
        let told = |answer, refuses_a_person, is_a_person| {
            let at_git = AtGit {
                looks: |_| Ok(None),
                refuses_a_person,
            };
            let advice = Advice {
                reason: String::new(),
                instead: String::new(),
            };
            at_git.tells(Found { answer, advice }, is_a_person).answer
        };
        for answer in [Answer::Refuse, Answer::RefuseOnce, Answer::Ask] {
            assert_eq!(told(answer, false, false), Answer::Refuse);
            assert_eq!(told(answer, true, true), Answer::Refuse);
            assert_eq!(told(answer, false, true), Answer::Warn);
        }
        assert_eq!(told(Answer::Warn, true, true), Answer::Warn);
    }
}
