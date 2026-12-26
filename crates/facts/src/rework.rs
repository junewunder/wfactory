mod lines;
pub mod patches;

use std::collections::BTreeMap;

use anyhow::Context;
use globset::GlobSet;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use wf::Hand;
use wf::first_look::WorkTree;

use self::lines::{Change, Replay};
pub use self::lines::{Tally, Text};
use self::patches::{FORMAT, Patches};
use crate::tip::tip_of_the_default_branch;

pub struct Asked {
    pub since: Timestamp,
    pub within: SignedDuration,
    pub left_out: GlobSet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub commit: String,
    pub title: String,
    pub landed: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RewrittenBy {
    #[serde(flatten)]
    pub change: Named,
    pub lines: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Counted {
    #[serde(flatten)]
    pub tally: Tally,
    pub share: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Judged {
    #[serde(flatten)]
    pub change: Named,
    #[serde(flatten)]
    pub counted: Counted,
    pub rewritten_by: Vec<RewrittenBy>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TooEarly {
    #[serde(flatten)]
    pub change: Named,
    pub added: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Part {
    pub part: String,
    #[serde(flatten)]
    pub counted: Counted,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rework {
    pub of: String,
    pub since: Timestamp,
    pub within_seconds: i64,
    pub history_is_cut_short: bool,
    pub newest_change_landed: Option<Timestamp>,
    pub all: Counted,
    pub changes: Vec<Judged>,
    pub too_early_to_say: Vec<TooEarly>,
    pub parts: Vec<Part>,
}

impl From<Tally> for Counted {
    fn from(tally: Tally) -> Counted {
        Counted {
            tally,
            share: tally.share(),
        }
    }
}

impl Counted {
    fn most_rewritten_first(&self, other: &Counted) -> std::cmp::Ordering {
        let share = |counted: &Counted| counted.share.unwrap_or(-1.0);
        share(other)
            .total_cmp(&share(self))
            .then(other.tally.rewritten.cmp(&self.tally.rewritten))
            .then(other.tally.added.cmp(&self.tally.added))
    }
}

impl Named {
    fn of(change: &Change) -> Named {
        Named {
            commit: change.commit.clone(),
            title: change.title.clone(),
            landed: change.at,
        }
    }
}

fn landed_since(dates: &str, since: Timestamp) -> anyhow::Result<usize> {
    let dates: Vec<i64> = dates
        .lines()
        .map(|second| {
            second
                .parse()
                .with_context(|| format!("cannot read git's date {second:?}"))
        })
        .collect::<anyhow::Result<_>>()?;
    let oldest = dates
        .iter()
        .rposition(|second| *second >= since.as_second());
    Ok(oldest.map_or(0, |oldest| oldest + 1))
}

fn patches_of(tree: &WorkTree, tip: &str, count: usize) -> anyhow::Result<Vec<u8>> {
    tree.git(
        &[
            "-c",
            "log.showRoot=true",
            "-c",
            "core.quotePath=false",
            "log",
            "--first-parent",
            "--diff-merges=first-parent",
            "--reverse",
            "--patch",
            "--unified=0",
            "--inter-hunk-context=0",
            "--find-renames",
            "--diff-algorithm=histogram",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--ignore-submodules=all",
            "--no-relative",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-show-signature",
            "--encoding=UTF-8",
            FORMAT,
            &format!("--max-count={count}"),
            tip,
            "--",
        ],
        None,
        None,
    )
}

fn judged(change: &Change, changes: &[Change]) -> Judged {
    let mut rewritten_by: Vec<RewrittenBy> = change
        .rewritten_by
        .iter()
        .map(|(by, lines)| RewrittenBy {
            change: Named::of(&changes[*by]),
            lines: *lines,
        })
        .collect();
    rewritten_by.sort_by_key(|by| std::cmp::Reverse(by.lines));
    Judged {
        change: Named::of(change),
        counted: change.tally().into(),
        rewritten_by,
    }
}

pub fn rework(hand: &Hand<'_, ()>, asked: &Asked) -> anyhow::Result<Rework> {
    let tree = WorkTree::around(hand.root()?)
        .context("this factory runs in no git checkout, so there are no changes to read")?;
    let git = |args: &[&str]| {
        let answer = tree.git(args, None, None)?;
        anyhow::Ok(String::from_utf8_lossy(&answer).into_owned())
    };
    let tip = tip_of_the_default_branch(hand, git)?;
    let is_shallow = git(&["rev-parse", "--is-shallow-repository"])?.trim() == "true";
    let dates = git(&[
        "log",
        "--first-parent",
        "--no-show-signature",
        "--format=%ct",
        &tip.reference,
        "--",
    ])?;
    let count = landed_since(&dates, asked.since)?;
    let log = match count {
        0 => Vec::new(),
        count => patches_of(&tree, &tip.reference, count)?,
    };

    let mut replay = Replay::new(asked.within, &asked.left_out);
    let mut history_is_cut_short = false;
    for landed in Patches::of(&log) {
        let landed = landed?;
        let holds_all_before_it = is_shallow && !landed.has_a_parent;
        replay.land(landed);
        if holds_all_before_it {
            history_is_cut_short = true;
            replay.forget_what_it_added();
        }
    }

    let now = hand.now();
    let (old_enough, too_early): (Vec<&Change>, Vec<&Change>) = replay
        .changes
        .iter()
        .filter(|change| change.at >= asked.since)
        .partition(|change| now.duration_since(change.at) >= asked.within);
    let mut parts: BTreeMap<&str, Tally> = BTreeMap::new();
    for (part, tally) in old_enough.iter().flat_map(|change| &change.parts) {
        let sum = parts.entry(part).or_default();
        *sum = sum.plus(*tally);
    }
    let all = parts.values().copied().fold(Tally::default(), Tally::plus);
    let mut parts: Vec<Part> = parts
        .into_iter()
        .map(|(part, tally)| Part {
            part: part.to_owned(),
            counted: tally.into(),
        })
        .collect();
    parts.sort_by(|one, other| one.counted.most_rewritten_first(&other.counted));
    let mut changes: Vec<Judged> = old_enough
        .into_iter()
        .map(|change| judged(change, &replay.changes))
        .collect();
    changes.sort_by(|one, other| one.counted.most_rewritten_first(&other.counted));
    Ok(Rework {
        of: tip.shown_as,
        since: asked.since,
        within_seconds: asked.within.as_secs(),
        history_is_cut_short,
        newest_change_landed: replay.changes.last().map(|change| change.at),
        all: all.into(),
        changes,
        too_early_to_say: too_early
            .into_iter()
            .rev()
            .map(|change| TooEarly {
                change: Named::of(change),
                added: change.tally().added,
            })
            .collect(),
        parts,
    })
}
