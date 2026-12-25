pub mod finished;
mod paths;
pub mod words;

use std::path::PathBuf;

use together::Changed;
use wf::hook::Event;

use crate::guide::Guide;

pub struct Kind {
    pub key: &'static str,
    pub fault: fn(&str) -> Option<String>,
    pub called_for: fn(&Event) -> Vec<Called>,
}

pub struct Called {
    pub path: PathBuf,
    pub guides: Vec<Guide>,
}

pub const KINDS: &[Kind] = &[paths::KIND, words::KIND];

pub fn called_for(event: &Event) -> impl Iterator<Item = Called> {
    KINDS
        .iter()
        .flat_map(|kind| (kind.called_for)(event))
        .filter(|called| !called.guides.is_empty())
}

pub fn called_for_by_changes(changed: &[Changed]) -> Vec<Called> {
    paths::called_for_by_changes(changed)
}
