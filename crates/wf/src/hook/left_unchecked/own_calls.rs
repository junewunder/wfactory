use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::first_look::work_tree_holding;
use crate::hook::{Call, Event, Moment, StartedBy};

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
    task: Option<String>,
}

impl MayHaveWritten {
    fn awaits_its_end(&self) -> bool {
        self.ended.is_none() && !self.goes_on
    }

    fn is_told_ended_by(&self, event: &Event) -> bool {
        if self.ended.is_some() {
            return false;
        }
        match &event.moment {
            Moment::SessionStarts(StartedBy::Resumed) | Moment::SessionEnds => true,
            Moment::PromptSent { .. } if !self.goes_on => true,
            Moment::Stops {
                still_running: Some(running),
                ..
            } => {
                self.goes_on
                    && match &self.task {
                        Some(task) => !running.contains(task),
                        None => running.is_empty(),
                    }
            }
            moment => self
                .task
                .as_deref()
                .is_some_and(|task| event.app.tasks_told_ended(moment).contains(&task)),
        }
    }

    fn ran_during(&self, second: i64) -> bool {
        self.began.as_second() <= second
            && self.ended.is_none_or(|ended| second <= ended.as_second())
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

    pub fn hear_of_an_end_in(&self, event: &Event) -> bool {
        self.others.iter().any(|call| call.is_told_ended_by(event))
    }

    pub fn note(&mut self, event: &Event, now: Timestamp) {
        for call in &mut self.others {
            if call.is_told_ended_by(event) {
                call.ended = Some(now);
            }
        }
        match &event.moment {
            Moment::BeforeTool(call) if edited_by(event, call).is_empty() => {
                self.others.push(MayHaveWritten {
                    call: call.id.clone(),
                    began: now,
                    ended: None,
                    goes_on: false,
                    task: None,
                });
            }
            Moment::AfterTool { call, ended } if may_write(event, call) => {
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
                    noted.task = event.app.task_left_running(ended).map(str::to_owned);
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

    pub fn wrote_before_a_commit(&self, file: &Path, second: i64) -> bool {
        self.edited.contains(file)
            || self.others.iter().any(|call| call.ran_during(second))
            || changed_at(file).is_some_and(|at| at.as_second() <= second)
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::hook::{App, Ended};

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    fn event(moment: Moment) -> Event {
        Event {
            app: App::ClaudeCode,
            session: String::from("s1"),
            subagent: None,
            folder: PathBuf::from("/"),
            step: None,
            permission_mode: None,
            moment,
        }
    }

    fn sent_to_the_background_at(second: i64, answer: serde_json::Value) -> OwnCalls {
        let call = Call {
            id: Some(String::from("t1")),
            tool: String::from("Bash"),
            input: json!({"command": "make", "run_in_background": true}),
        };
        let mut own = OwnCalls::default();
        own.note(&event(Moment::BeforeTool(call.clone())), at(second));
        let ended = Ended::Answered(answer);
        own.note(&event(Moment::AfterTool { call, ended }), at(second));
        own
    }

    fn stop_listing(tasks: Option<&[&str]>) -> Moment {
        Moment::Stops {
            held_before: false,
            still_running: tasks.map(|tasks| tasks.iter().map(ToString::to_string).collect()),
        }
    }

    #[test]
    fn a_command_in_the_background_ran_until_its_end_was_told_and_no_longer() {
        let prompt = |prompt: &str| Moment::PromptSent {
            prompt: prompt.to_owned(),
        };
        let named = json!({"backgroundTaskId": "b1"});
        for (answer, moment, is_its_end) in [
            (&named, Moment::SessionEnds, true),
            (&named, Moment::SessionStarts(StartedBy::Resumed), true),
            (&named, Moment::SessionStarts(StartedBy::Compacted), false),
            (&named, prompt("go on"), false),
            (&named, stop_listing(None), false),
            (&named, stop_listing(Some(&["b1"])), false),
            (&named, stop_listing(Some(&["b2"])), true),
            (&json!({}), stop_listing(Some(&["b2"])), false),
            (&json!({}), stop_listing(Some(&[])), true),
        ] {
            let mut own = sent_to_the_background_at(10, answer.clone());
            let told = event(moment);
            assert_eq!(own.hear_of_an_end_in(&told), is_its_end, "{told:?}");
            own.note(&told, at(20));
            let ran = |second| own.others.iter().any(|call| call.ran_at(at(second)));
            assert!(ran(15), "{told:?}");
            assert_eq!(ran(25), !is_its_end, "{told:?}");
        }
    }
}
