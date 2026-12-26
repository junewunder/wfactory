use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use proof::{FileSeen, TestAt, TestsCompared};
use serde::{Deserialize, Serialize};
use wf::Hand;
use wf::guard::Asked;
use wf::hook::KeptForSession;

use super::seen::{Before, Changed, Files};

const DIR: &str = "tests-before-calls";
const MAY_END_WITHIN: SignedDuration = SignedDuration::from_hours(24);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    told: BTreeSet<(PathBuf, String)>,
    made: BTreeSet<PathBuf>,
    running: Vec<Running>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Running {
    call: String,
    since: Timestamp,
    before: Before,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    SwitchedOff { by: String },
    Emptied,
    Removed,
    WithItsFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lost {
    pub how: How,
    pub file: PathBuf,
    pub tests: Vec<String>,
}

fn call_of(asked: &Asked<'_>) -> String {
    let call = asked.call();
    call.id.clone().unwrap_or_else(|| {
        let mut hasher = DefaultHasher::new();
        (&call.tool, call.input.to_string()).hash(&mut hasher);
        format!("{:x}", hasher.finish())
    })
}

fn kept_for(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> KeptForSession {
    KeptForSession::in_folder(hand.state_dir(), DIR, &asked.event().session)
}

impl Kept {
    pub fn begins(asked: &Asked<'_>, hand: &Hand<'_, ()>, before: Before) -> anyhow::Result<()> {
        if before.is_empty() && !asked.ran().iter().any(super::snapshots::accepts_all) {
            return Ok(());
        }
        let file = kept_for(asked, hand);
        let _locked = file.lock()?;
        let mut kept: Kept = file.read()?;
        let (call, now) = (call_of(asked), hand.now());
        kept.running.retain(|running| {
            running.call != call && now.duration_since(running.since) < MAY_END_WITHIN
        });
        kept.running.push(Running {
            call,
            since: now,
            before,
        });
        file.write(&kept, now)
    }

    pub fn ends(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Vec<Lost>>> {
        let file = kept_for(asked, hand);
        if !file.file.exists() {
            return Ok(None);
        }
        let _locked = file.lock()?;
        let mut kept: Kept = file.read()?;
        let call = call_of(asked);
        let Some(at) = kept.running.iter().position(|running| running.call == call) else {
            return Ok(None);
        };
        let changed = kept.running.remove(at).before.compared_with_now();
        let lost = changed.map(|changed| kept.lost_in(&changed));
        file.write(&kept, hand.now())?;
        lost.map(Some)
    }

    pub fn lost_in(&mut self, Changed { before, now }: &Changed) -> Vec<Lost> {
        let compared = TestsCompared::between(tests_of(before), tests_of(now));
        self.follow_the_moves(&compared, before, now);
        let mut lost = Vec::new();
        for switched_off in compared.switched_off {
            let how = How::SwitchedOff {
                by: switched_off.by,
            };
            lost.push((how, switched_off.at));
        }
        lost.extend(compared.emptied.into_iter().map(|at| (How::Emptied, at)));
        for at in compared.removed {
            let file = Path::new(&at.file);
            if self.made.contains(file) {
                continue;
            }
            let how = match now.get(file) {
                Some(None) => How::WithItsFile,
                _ => How::Removed,
            };
            lost.push((how, at));
        }
        let mut by_file: BTreeMap<(PathBuf, How), Vec<String>> = BTreeMap::new();
        for (how, TestAt { file, name }) in lost {
            let file = PathBuf::from(file);
            if self.told.insert((file.clone(), name.clone())) {
                by_file.entry((file, how)).or_default().push(name);
            }
        }
        for file in self.unread_files_gone(before, now) {
            if self.told.insert((file.clone(), String::new())) {
                by_file.entry((file, How::WithItsFile)).or_default();
            }
        }
        by_file
            .into_iter()
            .map(|((file, how), tests)| Lost { how, file, tests })
            .collect()
    }

    fn follow_the_moves(&mut self, compared: &TestsCompared, before: &Files, now: &Files) {
        let mut brought_from_elsewhere = BTreeSet::new();
        for moved in &compared.moved {
            let from = PathBuf::from(&moved.from.file);
            let to = PathBuf::from(&moved.to.file);
            if self.told.contains(&(from.clone(), moved.from.name.clone())) {
                self.told.insert((to.clone(), moved.to.name.clone()));
            }
            if from != to && !self.made.contains(&from) {
                brought_from_elsewhere.insert(to);
            }
        }
        for (file, was) in before {
            let is_new = was.is_none() && now.get(file).is_some_and(Option::is_some);
            let is_a_copy_of_one_gone = unread_in(now.get(file))
                .is_some_and(|holds| is_gone_from_elsewhere(holds, before, now, &self.made));
            if is_new && !is_a_copy_of_one_gone {
                self.made.insert(file.clone());
            }
        }
        self.made
            .retain(|file| !brought_from_elsewhere.contains(file));
    }

    fn unread_files_gone(&self, before: &Files, now: &Files) -> Vec<PathBuf> {
        before
            .iter()
            .filter(|(file, was)| {
                unread_in(Some(was)).is_some_and(|holds| {
                    let is_elsewhere = now.values().any(|is| unread_in(Some(is)) == Some(holds));
                    now.get(*file) == Some(&None) && !is_elsewhere && !self.made.contains(*file)
                })
            })
            .map(|(file, _)| file.clone())
            .collect()
    }
}

fn is_gone_from_elsewhere(
    holds: u64,
    before: &Files,
    now: &Files,
    made: &BTreeSet<PathBuf>,
) -> bool {
    before.iter().any(|(file, was)| {
        unread_in(Some(was)) == Some(holds) && now.get(file) == Some(&None) && !made.contains(file)
    })
}

fn unread_in(file: Option<&Option<FileSeen>>) -> Option<u64> {
    file?.as_ref()?.holds_tests_not_read
}

fn tests_of(files: &Files) -> Vec<proof::TestSeen> {
    files
        .values()
        .flatten()
        .flat_map(|file| file.tests.iter().cloned())
        .collect()
}
