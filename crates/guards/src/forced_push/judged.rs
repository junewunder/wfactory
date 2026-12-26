use std::path::{Path, PathBuf};

use crate::git::what_git_would_do;
use wf::guard::{Advice, Answer, Found};
use wf::report::shell::git::{Act, Does, Force, GitCall, Push, PushedRef, RefChange, is_read_only};
use wf::report::shell::{Place, Ran, RanIn};
use wf::shell_join;

use super::clone::{BRANCHES, CloneHere, Commit, Tracked, USUAL_DEFAULTS};
use super::fetched::{Fetch, Renewed};
use super::words::PushWords;

const GIT: &str = "git";
pub const TAGS: &str = "refs/tags/";
const LAST_FETCHED: &str = "FETCH_HEAD";
const NAMED_AT_MOST: usize = 10;
const PLAINLY: &str = "Give git the checkout, the remote and the branch in plain words, as in `git -C CHECKOUT push origin BRANCH`, since this call's text does not say what it would overwrite.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refuses {
    WhatCouldDropCommits,
    EveryForcedPush,
}

pub fn is_here(found: &RanIn) -> bool {
    found.ran.program == GIT && found.place == Place::ThisMachine
}

pub fn readings(ran: &Ran) -> impl Iterator<Item = PushWords> {
    [&ran.args, &ran.args_as_sh_splits_them]
        .into_iter()
        .filter_map(|args| PushWords::of(args))
}

pub fn is_set_to_force(found: &RanIn) -> bool {
    if !is_here(found) || readings(&found.ran).next().is_none() {
        return false;
    }
    let read = found
        .folder
        .as_deref()
        .map(|folder| what_git_would_do(&found.ran, folder));
    let Some(Ok(Some(GitCall {
        does: Does::Acts(acts),
        ..
    }))) = read
    else {
        return false;
    };
    acts.iter().any(|act| match act {
        Act::Pushes(push) => {
            push.mirrors
                || push.refs.iter().any(|pushed| match pushed.change {
                    RefChange::Updates { force, .. } => force != Force::No,
                    _ => true,
                })
        }
        _ => false,
    })
}

pub fn judged(
    calls: &[RanIn],
    session_is_in: &Path,
    refuses: Refuses,
) -> anyhow::Result<Option<Found>> {
    let mut before: Vec<&Ran> = Vec::new();
    for found in calls.iter().filter(|found| is_here(found)) {
        let words: Vec<PushWords> = readings(&found.ran).collect();
        if !words.is_empty()
            && let Some(advice) = judged_push(found, &words, &before, session_is_in, refuses)?
        {
            return Ok(Some(Found {
                answer: Answer::Refuse,
                advice,
            }));
        }
        before.push(&found.ran);
    }
    Ok(None)
}

fn judged_push(
    found: &RanIn,
    words: &[PushWords],
    before: &[&Ran],
    session_is_in: &Path,
    refuses: Refuses,
) -> anyhow::Result<Option<Advice>> {
    let call = match &found.folder {
        Some(folder) => what_git_would_do(&found.ran, folder)?,
        None => None,
    };
    let Some(GitCall {
        checkout: Some(checkout),
        does,
        ..
    }) = call
    else {
        return Ok(words.iter().find_map(judged_by_its_words));
    };
    let acts = match does {
        Does::OnlyReads => return Ok(None),
        Does::Acts(acts) => acts,
        _ => return Ok(words.iter().find_map(judged_by_its_words)),
    };
    let top: PathBuf = checkout.work_tree.unwrap_or(checkout.git_dir);
    for act in acts {
        let Act::Pushes(push) = act else {
            continue;
        };
        if push.mirrors {
            return Ok(Some(mirrors(&push.remote)));
        }
        let pushing = Pushing {
            clone: CloneHere { folder: &top },
            defaults: CloneHere { folder: &top }.default_branches(&push.remote)?,
            push: &push,
            words,
            before,
            is_where_the_session_is: is_inside(session_is_in, &top),
            refuses,
        };
        for pushed in &push.refs {
            if let Some(advice) = pushing.judged(pushed)? {
                return Ok(Some(advice));
            }
        }
    }
    Ok(None)
}

pub fn is_inside(folder: &Path, top: &Path) -> bool {
    match (folder.canonicalize(), top.canonicalize()) {
        (Ok(folder), Ok(top)) => folder.starts_with(top),
        _ => false,
    }
}

fn judged_by_its_words(words: &PushWords) -> Option<Advice> {
    if words.is_a_dry_run {
        return None;
    }
    if words.mirrors {
        return Some(mirrors("the remote"));
    }
    if let Some(branch) = words
        .deleted()
        .map(|named| {
            named
                .trim_start_matches("refs/")
                .trim_start_matches("heads/")
        })
        .find(|branch| USUAL_DEFAULTS.contains(branch))
    {
        return Some(deletes_the_default(branch, "the remote"));
    }
    if words.forces {
        return Some(Advice {
            reason: String::from(
                "This push is forced without a lease, so it would overwrite whatever others have pushed.",
            ),
            instead: format!(
                "Push without force, and if that is rejected, fetch the branch and merge it first. {PLAINLY}"
            ),
        });
    }
    (!words.leases.is_empty()).then(|| Advice {
        reason: String::from(
            "This push is forced, and wf cannot tell which commits on the remote it would drop.",
        ),
        instead: PLAINLY.to_owned(),
    })
}

fn mirrors(remote: &str) -> Advice {
    Advice {
        reason: format!(
            "A mirroring push overwrites every branch and tag on {remote} and deletes those this clone does not have."
        ),
        instead: String::from(
            "Push the branches you mean by name: `git push origin BRANCH`. If the remote is set to mirror, name another remote or its URL.",
        ),
    }
}

pub fn deletes_the_default(branch: &str, remote: &str) -> Advice {
    Advice {
        reason: format!("This push would delete {branch}, the default branch of {remote}."),
        instead: String::from(
            "Leave it there. To take a change out of it, push a commit that reverts the change.",
        ),
    }
}

struct Pushing<'a> {
    clone: CloneHere<'a>,
    defaults: Vec<String>,
    push: &'a Push,
    words: &'a [PushWords],
    before: &'a [&'a Ran],
    is_where_the_session_is: bool,
    refuses: Refuses,
}

struct Overwritten {
    tracked: Option<Tracked>,
    never_had: Vec<Commit>,
    dropped: Option<Vec<Commit>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeaseGoesBy {
    OneCommit,
    TheLastFetch,
    AnotherName,
}

impl Pushing<'_> {
    fn judged(&self, pushed: &PushedRef) -> anyhow::Result<Option<Advice>> {
        let full_name = pushed.on_the_remote.as_str();
        let branch = full_name.strip_prefix(BRANCHES).unwrap_or(full_name);
        let is_default = full_name.starts_with(BRANCHES)
            && self.defaults.iter().any(|default| default == branch);
        let (from, force) = match &pushed.change {
            RefChange::Updates { from, force } => (from, *force),
            _ => {
                return Ok(is_default.then(|| deletes_the_default(branch, &self.push.remote)));
            }
        };
        let refuses_all = self.refuses == Refuses::EveryForcedPush;
        if force == Force::No || (full_name.starts_with(TAGS) && !refuses_all) {
            return Ok(None);
        }
        let has_a_lease = force == Force::WithALease;
        let expected = self
            .words
            .iter()
            .find_map(|words| words.expected_at(full_name))
            .filter(|_| has_a_lease);
        let expected_tip = match expected {
            Some(expected) if !expected.is_empty() => self.clone.commit(expected)?,
            _ => None,
        };
        let overwritten = self.overwritten(full_name, from, expected_tip.as_deref())?;
        if is_default || refuses_all || !has_a_lease {
            let why = if is_default {
                format!(
                    "This forced push would overwrite {branch}, the default branch of {}.",
                    self.push.remote
                )
            } else if has_a_lease {
                format!(
                    "This forced push would overwrite {branch} on {}, and this repository allows no forced push.",
                    self.push.remote
                )
            } else {
                format!(
                    "This push is forced without a lease, so it would overwrite {branch} on {} whatever others have pushed there.",
                    self.push.remote
                )
            };
            let a_lease_would_do = !is_default && !refuses_all;
            return Ok(Some(self.advice(
                &why,
                branch,
                &overwritten,
                a_lease_would_do,
            )));
        }
        if expected == Some("") {
            return Ok(None);
        }
        if let (Some(expected), None) = (expected, &expected_tip) {
            return Ok(Some(Advice {
                reason: format!(
                    "The lease of this forced push expects {branch} on {} at `{expected}`, which names no commit this clone has, so wf cannot tell what it would drop.",
                    self.push.remote
                ),
                instead: self.how_to_merge(branch, None),
            }));
        }
        if !overwritten.never_had.is_empty() {
            let why = format!(
                "This forced push would drop commits from {branch} on {} that were never on a branch of this clone. Its lease does not protect them, since a fetch renews it.",
                self.push.remote
            );
            return Ok(Some(self.advice(&why, branch, &overwritten, false)));
        }
        let tracked = overwritten.tracked.as_ref();
        let goes_by = self.lease_goes_by(expected, expected_tip.as_deref(), tracked)?;
        if self.is_renewed_before(goes_by, full_name, tracked)? {
            return Ok(Some(Advice {
                reason: format!(
                    "This call fetches and then forces a push over {branch} on {}. The fetch renews the lease, so commits it brings would be dropped unseen.",
                    self.push.remote
                ),
                instead: String::from(
                    "Fetch in a call of its own, and push in the next one, where wf can tell what the fetch brought.",
                ),
            }));
        }
        Ok(None)
    }

    fn overwritten(
        &self,
        full_name: &str,
        from: &str,
        expected_tip: Option<&str>,
    ) -> anyhow::Result<Overwritten> {
        let tracked = self.clone.tracked(&self.push.remote, full_name)?;
        let tip = expected_tip.or(tracked.as_ref().map(|tracked| tracked.tip.as_str()));
        let Some(tip) = tip else {
            return Ok(Overwritten {
                tracked,
                never_had: Vec::new(),
                dropped: None,
            });
        };
        let may_have_moved = self.before.iter().any(|ran| !is_read_only(&ran.args));
        let source = if may_have_moved {
            None
        } else {
            self.clone.commit(from)?
        };
        let tracked_as = tracked
            .as_ref()
            .map(|tracked| tracked.short_name.as_str())
            .unwrap_or_default();
        let never_had = self.clone.never_had(tip, source.as_deref(), tracked_as)?;
        let dropped = source
            .map(|source| self.clone.commits(tip, &[source]))
            .transpose()?;
        Ok(Overwritten {
            tracked,
            never_had,
            dropped,
        })
    }

    fn lease_goes_by(
        &self,
        expected: Option<&str>,
        expected_tip: Option<&str>,
        tracked: Option<&Tracked>,
    ) -> anyhow::Result<LeaseGoesBy> {
        let (Some(expected), Some(tip)) = (expected, expected_tip) else {
            return Ok(LeaseGoesBy::TheLastFetch);
        };
        if tip.starts_with(&expected.to_ascii_lowercase()) {
            return Ok(LeaseGoesBy::OneCommit);
        }
        let named = self.clone.ref_called(expected)?;
        let is_tracked =
            named.is_some() && named.as_ref() == tracked.map(|tracked| &tracked.full_name);
        Ok(if is_tracked {
            LeaseGoesBy::TheLastFetch
        } else {
            LeaseGoesBy::AnotherName
        })
    }

    fn is_renewed_before(
        &self,
        goes_by: LeaseGoesBy,
        full_name: &str,
        tracked: Option<&Tracked>,
    ) -> anyhow::Result<bool> {
        let mut fetches = self
            .before
            .iter()
            .flat_map(|ran| [&ran.args, &ran.args_as_sh_splits_them])
            .filter_map(|args| Fetch::of(args));
        match goes_by {
            LeaseGoesBy::OneCommit => Ok(false),
            LeaseGoesBy::AnotherName => Ok(fetches.next().is_some()),
            LeaseGoesBy::TheLastFetch => {
                let lease = Renewed {
                    remote: &self.push.remote,
                    full_name,
                    tracked_as: tracked.map(|tracked| tracked.full_name.as_str()),
                };
                for fetch in fetches {
                    if fetch.renews(&lease, &self.clone)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    fn advice(
        &self,
        why: &str,
        branch: &str,
        overwritten: &Overwritten,
        a_lease_would_do: bool,
    ) -> Advice {
        let tracked = overwritten.tracked.as_ref();
        let merge = self.how_to_merge(branch, tracked);
        if !overwritten.never_had.is_empty() {
            return Advice {
                reason: format!(
                    "{why} By the last fetch these would go: {}.",
                    named(&overwritten.never_had)
                ),
                instead: merge,
            };
        }
        let with_a_lease = if a_lease_would_do {
            " If only this clone has written the branch, push with --force-with-lease in place of the plain force."
        } else {
            ""
        };
        match &overwritten.dropped {
            Some(dropped) if dropped.is_empty() => Advice {
                reason: why.to_owned(),
                instead: String::from(
                    "Push without force: by the last fetch the push drops nothing, so it needs none. If that is rejected, fetch and merge first.",
                ),
            },
            Some(dropped) => Advice {
                reason: format!(
                    "{why} By the last fetch these would go: {}.",
                    named(dropped)
                ),
                instead: format!("{merge}{with_a_lease}"),
            },
            None => Advice {
                reason: why.to_owned(),
                instead: format!("{merge}{with_a_lease}"),
            },
        }
    }

    fn how_to_merge(&self, branch: &str, tracked: Option<&Tracked>) -> String {
        let git = |does: &[&str]| {
            let mut words = vec![GIT.to_owned()];
            if !self.is_where_the_session_is {
                let folder = self.clone.folder.display().to_string();
                words.extend([String::from("-C"), folder]);
            }
            words.extend(does.iter().map(|word| (*word).to_owned()));
            shell_join(&words)
        };
        let from = tracked.map_or(LAST_FETCHED, |tracked| tracked.short_name.as_str());
        format!(
            "On the branch you push, bring in what the remote has with a merge, `{}` and then `{}`, and push without force.",
            git(&["fetch", &self.push.remote, branch]),
            git(&["merge", from])
        )
    }
}

pub fn named(commits: &[Commit]) -> String {
    let mut names: Vec<String> = commits
        .iter()
        .take(NAMED_AT_MOST)
        .map(|Commit { id, author, title }| format!("\"{title}\" by {author} ({id})"))
        .collect();
    if commits.len() > NAMED_AT_MOST {
        names.push(format!("and {} more", commits.len() - NAMED_AT_MOST));
    }
    names.join(", ")
}
