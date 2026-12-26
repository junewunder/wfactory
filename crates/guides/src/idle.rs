use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use serde_json::json;
use wf::Hand;
use wf::first_look::WorkTree;

use crate::checkout::{InCheckout, in_checkout, tree_around};
use crate::command::in_words;
use crate::cues::paths;
use crate::guide::Guide;
use crate::names::history_is_whole;
use crate::retired::day_of;
use crate::tried::SOMETHING_IS_WRONG;
use crate::used::since::Log;

const NO_LOG: &str = "No log here tells of any session, so whether one got a guide is unknown, and only guides whose paths match no tracked file are listed";
const MAY_BE_OLDER: &str = "This clone does not have all of its history, so a guide may be older than it looks here, and is then not listed for being unused. Get the rest with git fetch --unshallow";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Why {
    PathsMatchNoTrackedFile,
    GivenToNoSession,
}

pub fn list(
    within: SignedDuration,
    may_stop_edits: &[&str],
    hand: &Hand<'_>,
) -> anyhow::Result<()> {
    let since = hand
        .now()
        .checked_sub(within)
        .with_context(|| format!("--idle {within} reaches before any time wf can name"))?;
    let root = hand.root()?;
    let tree = tree_around(root)?;
    let InCheckout { guides, faults } = in_checkout(root)?;
    let tracked = tracked_in(&tree)?;
    let log = Log::of_sessions(hand)?;
    let got = log
        .as_ref()
        .map(|log| log.got_or_offered_since(since.as_microsecond()))
        .transpose()?;
    let mut idle: Vec<(&Guide, Vec<Why>)> = Vec::new();
    for guide in &guides {
        let mut why = Vec::new();
        if matches_nothing(guide, &tracked) {
            why.push(Why::PathsMatchNoTrackedFile);
        }
        if let Some(got) = &got
            && !got.contains(&guide.name)
            && added_at(&tree, guide.file())?.is_some_and(|added| added < since)
        {
            why.push(Why::GivenToNoSession);
        }
        if !why.is_empty() {
            idle.push((guide, why));
        }
    }
    let known_since = log.as_ref().map(|log| log.began.max(since));
    let mut human: Vec<String> = idle
        .iter()
        .map(|(guide, why)| {
            let why: Vec<String> = why.iter().map(|why| why.in_words(known_since)).collect();
            format!(
                "{}\n  idle: {}",
                in_words(guide, may_stop_edits),
                why.join("; ")
            )
        })
        .collect();
    if idle.is_empty() {
        human.push(String::from("No guide here is known to be idle"));
    }
    match &log {
        None => human.push(NO_LOG.to_owned()),
        Some(log) if log.began > since => human.push(format!(
            "The log here begins on {}, so what sessions got before that day is unknown",
            day_of(log.began)
        )),
        Some(_) => {}
    }
    let is_whole = history_is_whole(&tree)?;
    if !is_whole {
        human.push(MAY_BE_OLDER.to_owned());
    }
    if !faults.is_empty() {
        human.push(SOMETHING_IS_WRONG.to_owned());
    }
    let idle: Vec<_> = idle
        .iter()
        .map(|(guide, why)| json!({ "file": guide.file(), "guide": guide, "why": why }))
        .collect();
    hand.show(
        &human.join("\n"),
        &json!({
            "idle": idle,
            "since": since,
            "log_began": log.map(|log| log.began),
            "history_is_whole": is_whole,
            "faults": faults,
        }),
    )
}

impl Why {
    fn in_words(self, known_since: Option<Timestamp>) -> String {
        match (self, known_since) {
            (Why::PathsMatchNoTrackedFile, _) => String::from("its paths match no file git tracks"),
            (Why::GivenToNoSession, Some(since)) => {
                format!("no session got it since {}", day_of(since))
            }
            (Why::GivenToNoSession, None) => String::from("no session got it"),
        }
    }
}

fn matches_nothing(guide: &Guide, tracked: &BTreeSet<PathBuf>) -> bool {
    let is_about = paths::what_it_is_about(guide);
    !guide.called_for_by(paths::KIND.key).is_empty() && !tracked.iter().any(|file| is_about(file))
}

fn tracked_in(tree: &WorkTree) -> anyhow::Result<BTreeSet<PathBuf>> {
    let listed = tree.git(&["ls-files", "-z", "--cached"], None, None)?;
    Ok(listed
        .split(|byte| *byte == 0)
        .filter(|file| !file.is_empty())
        .map(|file| PathBuf::from(OsStr::from_bytes(file)))
        .collect())
}

fn added_at(tree: &WorkTree, file: &Path) -> anyhow::Result<Option<Timestamp>> {
    if tree
        .git(&["rev-parse", "--verify", "--quiet", "HEAD"], None, None)
        .is_err()
    {
        return Ok(None);
    }
    let asked = [
        "log",
        "-1",
        "--diff-filter=A",
        "--no-renames",
        "--format=%ct",
        "HEAD",
    ];
    let answer = tree.git(&asked, Some(file), None)?;
    let answer = String::from_utf8_lossy(&answer);
    let second = answer.trim();
    if second.is_empty() {
        return Ok(None);
    }
    let cannot = || format!("cannot read when {} was added: {second:?}", file.display());
    let second = second.parse().with_context(cannot)?;
    Timestamp::from_second(second)
        .map(Some)
        .with_context(cannot)
}
