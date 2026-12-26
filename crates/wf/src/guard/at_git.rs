use std::path::PathBuf;
use std::time::Instant;

use anyhow::Context;

use super::{Answer, Found};

pub(crate) const IN_WORDS_BEGINS: &str = "git's pre-";
const NO_COMMIT: char = '0';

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
        let there = |id: &str| (!id.chars().all(|digit| digit == NO_COMMIT)).then(|| id.to_owned());
        input
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let mut words = line.split(' ');
                let mut next = || {
                    words
                        .next()
                        .filter(|word| !word.is_empty())
                        .context("git's pre-push hook was given a line that names no two refs")
                };
                Ok(RefSent {
                    local_name: next()?.to_owned(),
                    local: there(next()?),
                    remote_name: next()?.to_owned(),
                    remote: there(next()?),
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
