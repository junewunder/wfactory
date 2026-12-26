pub mod commands;
pub mod failed;
pub mod finished;
pub mod paths;
pub mod ran;
pub mod reads;
pub mod words;

use std::cmp::Reverse;
use std::path::PathBuf;

use together::Changed;
use wf::hook::Event;

use crate::guide::Guide;

pub struct Kind {
    pub key: &'static str,
    pub fault: fn(&str) -> Option<String>,
    pub may_call: fn(&Event) -> bool,
    pub called_for: fn(&Event) -> anyhow::Result<Vec<Called>>,
}

pub struct Called {
    pub guide: Guide,
    pub by: By,
    pub distance: Distance,
    pub told: Told,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Distance {
    pub parts_left_open: usize,
    pub said_of_those: Reverse<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Told {
    ClosestFirst,
    AfterThoseInTheOrderCalled,
}

pub enum By {
    Path(PathBuf),
    Finish(PathBuf),
    Words(String),
    Command(String),
    Read(PathBuf),
    Question,
    Failure(String),
}

pub const KINDS: &[Kind] = &[paths::KIND, words::KIND, commands::KIND, reads::KIND];

pub fn may_call(event: &Event) -> bool {
    KINDS.iter().any(|kind| (kind.may_call)(event))
}

pub fn called_for(event: &Event) -> anyhow::Result<Vec<Called>> {
    let mut called = Vec::new();
    for kind in KINDS {
        called.extend((kind.called_for)(event)?);
    }
    Ok(called)
}

pub fn called_for_by_changes(changed: &[Changed]) -> Vec<Called> {
    paths::called_for_by_changes(changed)
}
