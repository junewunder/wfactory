use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use wf::{CheckVerdict, ChecksAt, Hand, OperatorCheck, RunCheck};

use crate::tip::{Tip, short};

const MOST_LOOKS_BACK: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub verdict: CheckVerdict,
    pub commit: String,
    pub commits_back: usize,
    pub at: Timestamp,
}

pub enum AtTheTip {
    Passes(Verdict),
    Fails(Failing),
    NotChecked { before: Option<Verdict> },
    NoSuchPackage { there: Vec<String> },
}

pub struct Failing {
    pub since: Verdict,
    pub broke_at: Timestamp,
    pub passed_before: PassedBefore,
}

pub enum PassedBefore {
    At(Verdict),
    Never,
    NotLookedFor,
}

pub struct CheckHistory<'t> {
    tip: &'t Tip,
    root: &'t Path,
    offered: Vec<OperatorCheck>,
    runs_at_the_tip: BTreeMap<String, Vec<OperatorCheck>>,
    at: BTreeMap<usize, ChecksAt>,
}

impl<'t> CheckHistory<'t> {
    pub fn new(tip: &'t Tip, root: &'t Path, offered: Vec<OperatorCheck>) -> CheckHistory<'t> {
        CheckHistory {
            tip,
            root,
            offered,
            runs_at_the_tip: BTreeMap::new(),
            at: BTreeMap::new(),
        }
    }

    pub fn at_the_tip(&mut self, hand: &mut Hand<'_>, name: &str) -> anyhow::Result<AtTheTip> {
        let check = match self.run_at_the_tip(name)? {
            Ok(check) => check,
            Err(there) => return Ok(AtTheTip::NoSuchPackage { there }),
        };
        let mut looks = MOST_LOOKS_BACK;
        let latest = match self.latest(hand, &check, 0, &mut looks)? {
            Looked::Found(latest) => latest,
            Looked::Nothing | Looked::GaveUp => return Ok(AtTheTip::NotChecked { before: None }),
        };
        if latest.commits_back > 0 {
            return Ok(AtTheTip::NotChecked {
                before: Some(latest),
            });
        }
        if latest.verdict == CheckVerdict::Pass {
            return Ok(AtTheTip::Passes(latest));
        }
        let mut since = latest;
        let passed_before = loop {
            let from = since.commits_back + 1;
            match self.latest(hand, &check, from, &mut looks)? {
                Looked::Found(earlier) if earlier.verdict == CheckVerdict::Pass => {
                    break PassedBefore::At(earlier);
                }
                Looked::Found(earlier) => since = earlier,
                Looked::Nothing => break PassedBefore::Never,
                Looked::GaveUp => break PassedBefore::NotLookedFor,
            }
        };
        Ok(AtTheTip::Fails(Failing {
            broke_at: self.tip.date_of(since.commits_back)?,
            since,
            passed_before,
        }))
    }

    fn run_at_the_tip(&mut self, name: &str) -> anyhow::Result<Result<RunCheck, Vec<String>>> {
        let offered = self
            .offered
            .iter()
            .find(|check| check.is_asked_for_by(name))
            .with_context(|| format!("this factory offers no check named {name:?}"))?;
        let runs = match self.runs_at_the_tip.entry(offered.run.name.clone()) {
            Entry::Occupied(kept) => kept.into_mut(),
            Entry::Vacant(empty) => empty.insert(offered.runs_in(self.root, &self.tip.commit)?),
        };
        Ok(runs
            .iter()
            .find(|check| check.run.name == name)
            .map(|check| check.run.clone())
            .ok_or_else(|| runs.iter().map(|check| check.run.name.clone()).collect()))
    }

    fn latest(
        &mut self,
        hand: &mut Hand<'_>,
        check: &RunCheck,
        from: usize,
        looks: &mut usize,
    ) -> anyhow::Result<Looked> {
        for back in from.. {
            let Some(commit) = self.tip.back(back) else {
                break;
            };
            if *looks == 0 {
                return Ok(Looked::GaveUp);
            }
            *looks -= 1;
            let checks = match self.at.entry(back) {
                Entry::Occupied(kept) => kept.into_mut(),
                Entry::Vacant(empty) => empty.insert(hand.checks_at(commit)?),
            };
            let newest = newest_of(checks, check);
            let Some(newest) = newest else {
                break;
            };
            if let Some(commits_back) = self.tip.commits_back_to(&newest.commit) {
                return Ok(Looked::Found(Verdict {
                    commits_back,
                    ..newest
                }));
            }
        }
        Ok(Looked::Nothing)
    }
}

enum Looked {
    Found(Verdict),
    Nothing,
    GaveUp,
}

fn newest_of(at: &ChecksAt, check: &RunCheck) -> Option<Verdict> {
    let of_units = at.check(&check.name).and_then(|latest| {
        Some(Verdict {
            verdict: latest.verdict?,
            commit: latest.holds_at.clone(),
            commits_back: usize::try_from(latest.commits_back).ok()?,
            at: latest.at,
        })
    });
    let of_owners = at
        .owner_checks
        .iter()
        .filter(|latest| latest.check == check.name && latest.command == check.command)
        .map(|latest| {
            (
                latest.verdict,
                &latest.holds_at,
                latest.commits_back,
                latest.at,
            )
        });
    let of_stacks = at
        .stack_gates
        .iter()
        .filter(|latest| latest.command == check.command || latest.stands_for.contains(&check.name))
        .map(|latest| {
            (
                latest.verdict,
                &latest.holds_at,
                latest.commits_back,
                latest.at,
            )
        });
    of_owners
        .chain(of_stacks)
        .filter_map(|(verdict, commit, commits_back, at)| {
            Some(Verdict {
                verdict,
                commit: commit.clone(),
                commits_back: usize::try_from(commits_back).ok()?,
                at,
            })
        })
        .chain(of_units)
        .min_by_key(|found| (found.commits_back, std::cmp::Reverse(found.at)))
}

impl Verdict {
    pub fn place(&self) -> String {
        format!("{}, judged at {}", short(&self.commit), self.at)
    }
}

impl Failing {
    pub fn in_words(&self, name: &str) -> String {
        let before = match &self.passed_before {
            PassedBefore::At(pass) => format!("it last passed on {}", pass.place()),
            PassedBefore::Never => String::from("no commit before that has a pass"),
            PassedBefore::NotLookedFor => {
                String::from("it may have failed longer, since older commits were not looked at")
            }
        };
        format!(
            "{name} fails since commit {} of {}, last judged there at {}; {before}",
            short(&self.since.commit),
            self.broke_at,
            self.since.at
        )
    }
}
