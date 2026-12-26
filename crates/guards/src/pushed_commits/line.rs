use wf::report::shell::Ran;
use wf::report::shell::git::{Act, Does, Push, RefChange};

use super::words::Rewriting;
use crate::forced_push::clone::{BRANCHES, CloneHere};
use crate::forced_push::words::PushWords;
use crate::git_words::subcommand;

pub const HEAD: &str = "HEAD";
pub const SHORT_FOR_HEAD: &str = "@";
const PLAIN_COMMIT: &str = "commit";
const MAY_ADD_COMMITS: [&str; 4] = ["merge", "cherry-pick", "revert", "am"];
const SWITCHES: [&str; 2] = ["switch", "checkout"];
const NAMES_WHAT_IS_TRACKED: [&str; 3] = ["@{u}", "@{upstream}", "@{push}"];
const NAMES_AN_EARLIER_BRANCH: &str = "@{-";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub switched_to: Option<String>,
    made: Made,
    push: Option<LastPush>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Made {
    Counted(usize),
    NotCounted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LastPush {
    made_since: Made,
    sent_made_commits: bool,
    tracked_as: Vec<String>,
    sets_the_upstream: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    Here(String),
    AmongPushedNewCommits,
    AboveWhatIsPushed,
}

#[derive(Debug, PartialEq, Eq)]
enum Back {
    StaysAmongTheNew,
    Reaches(String),
    NotCounted,
}

impl Default for Made {
    fn default() -> Made {
        Made::Counted(0)
    }
}

impl Made {
    fn and_one(self) -> Made {
        match self {
            Made::Counted(made) => Made::Counted(made + 1),
            Made::NotCounted => Made::NotCounted,
        }
    }

    fn after_a_pull(self) -> Made {
        match self {
            Made::Counted(0) => self,
            _ => Made::NotCounted,
        }
    }
}

pub fn short(branch: &str) -> &str {
    branch.strip_prefix(BRANCHES).unwrap_or(branch)
}

impl Line {
    pub fn after(
        &self,
        ran: &Ran,
        does: &Does,
        clone: &CloneHere<'_>,
        checked_out: Option<&str>,
    ) -> anyhow::Result<Option<Line>> {
        let Some((name, _)) = subcommand(&ran.args).filter(|_| *does != Does::OnlyReads) else {
            return Ok(Some(self.clone()));
        };
        let acts = match does {
            Does::Acts(acts) => Some(acts.as_slice()),
            _ => None,
        };
        let moves_the_branch = acts.is_none_or(|acts| {
            acts.iter()
                .any(|act| matches!(act, Act::MovesBranch { .. }))
        });
        let branch = self.switched_to.as_deref().or(checked_out);
        if SWITCHES.contains(&name) {
            let to = acts.unwrap_or_default().iter().find_map(|act| match act {
                Act::Switches { to } => Some(to),
                _ => None,
            });
            return Ok(match to {
                _ if moves_the_branch => None,
                Some(to) if Some(to.as_str()) != branch => Some(Line {
                    switched_to: Some(to.clone()),
                    ..Line::default()
                }),
                _ => Some(self.clone()),
            });
        }
        Ok(match name {
            "rebase" => None,
            "reset" if moves_the_branch => None,
            "pull" => Some(self.with_each(Made::after_a_pull)),
            "push" => Some(self.pushed(ran, acts.unwrap_or_default(), clone, checked_out)?),
            PLAIN_COMMIT if Rewriting::of(&ran.args) != Some(Rewriting::Amend) => {
                Some(self.with_each(Made::and_one))
            }
            name if MAY_ADD_COMMITS.contains(&name) => Some(self.with_each(|_| Made::NotCounted)),
            _ => Some(self.clone()),
        })
    }

    fn with_each(&self, change: impl Fn(Made) -> Made) -> Line {
        let mut line = self.clone();
        line.made = change(line.made);
        if let Some(push) = &mut line.push {
            push.made_since = change(push.made_since);
        }
        line
    }

    fn pushed(
        &self,
        ran: &Ran,
        acts: &[Act],
        clone: &CloneHere<'_>,
        checked_out: Option<&str>,
    ) -> anyhow::Result<Line> {
        let pushes = acts.iter().find_map(|act| match act {
            Act::Pushes(push) => Some(push),
            _ => None,
        });
        let (Some(push), Some(words)) = (pushes, PushWords::of(&ran.args)) else {
            return Ok(self.clone());
        };
        let sent_to = self.sent_to(push, &words, checked_out);
        if sent_to.is_empty() {
            return Ok(self.clone());
        }
        let mut tracked_as = Vec::new();
        for full_name in sent_to {
            let tracked = clone.tracked(&push.remote, &full_name)?;
            tracked_as.extend(tracked.map(|tracked| tracked.full_name));
        }
        Ok(Line {
            push: Some(LastPush {
                made_since: Made::Counted(0),
                sent_made_commits: self.made != Made::Counted(0),
                tracked_as,
                sets_the_upstream: words.sets_the_upstream,
            }),
            ..self.clone()
        })
    }

    fn sent_to(&self, push: &Push, words: &PushWords, checked_out: Option<&str>) -> Vec<String> {
        let names_head = words.refspecs().is_empty()
            || words.refspecs().iter().any(|refspec| {
                let plain = refspec.trim_start_matches('+');
                let from = plain.split_once(':').map_or(plain, |(from, _)| from);
                [HEAD, SHORT_FOR_HEAD].contains(&from)
            });
        let branch = self.switched_to.as_deref().or(checked_out);
        push.refs
            .iter()
            .filter_map(|pushed| {
                let RefChange::Updates { from, .. } = &pushed.change else {
                    return None;
                };
                let to = pushed.on_the_remote.clone();
                let from = short(from);
                if from == HEAD || Some(from) == branch {
                    Some(to)
                } else if names_head && Some(from) == checked_out {
                    match branch {
                        Some(branch) if short(&to) == from => Some(format!("{BRANCHES}{branch}")),
                        _ => Some(to),
                    }
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn tip_is_new(&self) -> bool {
        self.made != Made::Counted(0)
    }

    pub fn tip_was_just_pushed(&self) -> bool {
        self.push
            .as_ref()
            .is_some_and(|push| push.made_since == Made::Counted(0))
    }

    pub fn pushes(&self) -> bool {
        self.push.is_some()
    }

    pub fn pushes_new_commits(&self) -> bool {
        self.push
            .as_ref()
            .is_some_and(|push| push.sent_made_commits)
    }

    pub fn start(
        &self,
        revision: &str,
        branch: Option<&str>,
        head: &str,
        clone: &CloneHere<'_>,
    ) -> anyhow::Result<Start> {
        let Some(rest) = counted_from_head(revision, branch) else {
            return self.start_at_a_name(revision.to_owned(), clone);
        };
        let here = |changed: &str| {
            if head == HEAD && changed == rest {
                revision.to_owned()
            } else {
                format!("{head}{changed}")
            }
        };
        if NAMES_WHAT_IS_TRACKED.contains(&rest.to_ascii_lowercase().as_str()) {
            let is_set_by_the_push = self
                .push
                .as_ref()
                .is_some_and(|push| push.sets_the_upstream);
            return if is_set_by_the_push {
                Ok(Start::AboveWhatIsPushed)
            } else {
                self.start_at_a_name(here(rest), clone)
            };
        }
        if let Some(push) = &self.push {
            match back(rest, push.made_since) {
                Back::Reaches(below) if !below.is_empty() => {}
                _ => return Ok(Start::AboveWhatIsPushed),
            }
        }
        Ok(match back(rest, self.made) {
            Back::Reaches(changed) => Start::Here(here(&changed)),
            _ if self.pushes() => Start::AmongPushedNewCommits,
            _ => Start::AboveWhatIsPushed,
        })
    }

    fn start_at_a_name(&self, name: String, clone: &CloneHere<'_>) -> anyhow::Result<Start> {
        if let Some(push) = &self.push
            && clone.commit(&name)?.is_some()
            && let Some(full_name) = clone.ref_called(&name)?
            && push.tracked_as.contains(&full_name)
        {
            return Ok(Start::AboveWhatIsPushed);
        }
        Ok(Start::Here(name))
    }

    pub fn start_for_another_branch(
        &self,
        revision: &str,
        branch: Option<&str>,
        head: &str,
        clone: &CloneHere<'_>,
    ) -> anyhow::Result<Start> {
        let before_any_push = Line {
            push: None,
            ..self.clone()
        };
        let start = before_any_push.start(revision, branch, head, clone)?;
        Ok(match start {
            Start::AboveWhatIsPushed if self.made != Made::NotCounted => {
                Start::Here(head.to_owned())
            }
            start => start,
        })
    }
}

fn counted_from_head<'r>(revision: &'r str, branch: Option<&str>) -> Option<&'r str> {
    if revision.starts_with(NAMES_AN_EARLIER_BRANCH) {
        return None;
    }
    if revision.starts_with("@{") {
        return Some(revision);
    }
    [Some(HEAD), branch, Some(SHORT_FOR_HEAD)]
        .into_iter()
        .flatten()
        .filter_map(|name| revision.strip_prefix(name))
        .find(|rest| rest.is_empty() || rest.starts_with(['~', '^']) || rest.starts_with("@{"))
}

fn back(rest: &str, made: Made) -> Back {
    let Made::Counted(mut new) = made else {
        return Back::NotCounted;
    };
    let mut rest = rest;
    while new > 0 {
        if rest.is_empty() {
            return Back::StaysAmongTheNew;
        }
        let is_a_parent = rest.starts_with('^');
        let Some(after) = rest.strip_prefix(['~', '^']) else {
            return Back::NotCounted;
        };
        let without_digits = after.trim_start_matches(|letter: char| letter.is_ascii_digit());
        let digits = &after[..after.len() - without_digits.len()];
        let steps = if digits.is_empty() {
            Ok(1)
        } else {
            digits.parse::<usize>()
        };
        let Ok(steps) = steps else {
            return Back::NotCounted;
        };
        if without_digits.starts_with('{') || (is_a_parent && steps > 1) {
            return Back::NotCounted;
        }
        if steps > new {
            return Back::Reaches(format!("~{}{without_digits}", steps - new));
        }
        new -= steps;
        rest = without_digits;
    }
    Back::Reaches(rest.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_back_goes_through_the_new_commits_first() {
        for (rest, made, reaches) in [
            ("~3", 1, "~2"),
            ("^^", 1, "^"),
            ("^~2^2", 2, "~1^2"),
            ("~1", 1, ""),
            ("^2", 0, "^2"),
        ] {
            let expected = Back::Reaches(reaches.to_owned());
            assert_eq!(back(rest, Made::Counted(made)), expected, "{rest}");
        }
        assert_eq!(back("~1", Made::Counted(2)), Back::StaysAmongTheNew);
        for rest in ["^2", "^{commit}", "@{1}"] {
            assert_eq!(back(rest, Made::Counted(1)), Back::NotCounted, "{rest}");
        }
        assert_eq!(back("~9", Made::NotCounted), Back::NotCounted);
    }

    #[test]
    fn only_a_revision_that_starts_at_head_is_counted_from_it() {
        for (revision, rest) in [
            ("HEAD~2", Some("~2")),
            ("@^", Some("^")),
            ("@{u}", Some("@{u}")),
            ("topic~1", Some("~1")),
            ("HEADER", None),
            ("topics", None),
            ("@{-1}", None),
            ("origin/topic~1", None),
        ] {
            assert_eq!(counted_from_head(revision, Some("topic")), rest);
        }
    }
}
