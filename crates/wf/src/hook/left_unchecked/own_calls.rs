use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::first_look::work_tree_holding;
use crate::hook::{Call, Event, Moment};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OwnCalls {
    edited: BTreeSet<PathBuf>,
    others: Vec<MayHaveWritten>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MayHaveWritten {
    call: Option<String>,
    began: Timestamp,
    ended: Option<Timestamp>,
    goes_on: bool,
}

impl MayHaveWritten {
    fn awaits_its_end(&self) -> bool {
        self.ended.is_none() && !self.goes_on
    }

    fn ran_at(&self, at: Timestamp) -> bool {
        self.began <= at && self.ended.is_none_or(|ended| at <= ended)
    }
}

pub fn may_write(event: &Event, call: &Call) -> bool {
    !call.tool.starts_with(&lane::all_served_tools()) && event.app.may_change_files(call)
}

impl OwnCalls {
    pub fn are_none(&self) -> bool {
        self.edited.is_empty() && self.others.is_empty()
    }

    pub fn await_an_end(&self) -> bool {
        self.others.iter().any(MayHaveWritten::awaits_its_end)
    }

    pub fn note(&mut self, event: &Event, now: Timestamp) {
        match &event.moment {
            Moment::PromptSent { .. } => {
                for call in &mut self.others {
                    if call.awaits_its_end() {
                        call.ended = Some(now);
                    }
                }
            }
            Moment::BeforeTool(call) if edited_by(event, call).is_empty() => {
                self.others.push(MayHaveWritten {
                    call: call.id.clone(),
                    began: now,
                    ended: None,
                    goes_on: false,
                });
            }
            Moment::AfterTool { call, ended } => {
                let edited = edited_by(event, call);
                if !edited.is_empty() {
                    self.edited.extend(edited);
                    return;
                }
                let noted = self.others.iter_mut().rfind(|noted| {
                    noted.call == call.id && (call.id.is_some() || noted.awaits_its_end())
                });
                if let Some(noted) = noted {
                    noted.goes_on = event.app.leaves_its_command_running(call, ended);
                    noted.ended = (!noted.goes_on).then_some(now);
                }
            }
            _ => {}
        }
    }

    pub fn wrote(&self, file: &Path) -> bool {
        self.edited.contains(file)
            || changed_at(file).is_some_and(|at| self.others.iter().any(|call| call.ran_at(at)))
    }
}

fn edited_by(event: &Event, call: &Call) -> Vec<PathBuf> {
    event
        .app
        .edited_files(call)
        .into_iter()
        .chain(event.app.removed_files(call))
        .filter_map(|file| work_tree_holding(&event.folder.join(file)))
        .map(|(tree, place)| tree.folder().join(place))
        .collect()
}

fn changed_at(file: &Path) -> Option<Timestamp> {
    let there = file
        .ancestors()
        .find_map(|place| place.symlink_metadata().ok())?;
    let nanoseconds = i32::try_from(there.ctime_nsec()).ok()?;
    Timestamp::new(there.ctime(), nanoseconds).ok()
}
