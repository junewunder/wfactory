use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use jiff::Timestamp;
use machines::Machine;
use machines::hook_handler::{Event as Change, State};
use serde::{Deserialize, Serialize};

use super::Event;
use super::hearing::{Failure, Said};
use super::kept::KeptForSession;

const DIR: &str = "hook-handlers";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct AtEachMoment(BTreeMap<String, String>);

type AtEachHandler = BTreeMap<String, AtEachMoment>;

impl AtEachMoment {
    fn state(&self, moment: &str) -> State {
        self.0
            .get(moment)
            .and_then(|state| state.parse().ok())
            .unwrap_or(State::INITIAL)
    }

    fn is_left_out(&self) -> bool {
        self.0
            .keys()
            .any(|moment| self.state(moment) == State::LeftOut)
    }
}

pub struct Standings {
    kept: KeptForSession,
    moment: &'static str,
}

impl Standings {
    pub fn of(state_dir: &Path, event: &Event) -> Standings {
        Standings {
            kept: KeptForSession::in_folder(state_dir, DIR, &event.session),
            moment: (&event.moment).into(),
        }
    }

    pub fn left_out(&self) -> BTreeSet<String> {
        let kept: AtEachHandler = self.kept.read().unwrap_or_else(|error| {
            tracing::warn!(name: "hook.standing_unread", error = format!("{error:#}"), "hook.standing_unread");
            BTreeMap::new()
        });
        kept.into_iter()
            .filter(|(_, kept)| kept.is_left_out())
            .map(|(handler, _)| handler)
            .collect()
    }

    pub fn note(&self, said: &[Said], now: Timestamp) {
        let none_failed = said.iter().all(|said| said.answer.is_ok());
        if none_failed && !self.kept.file.exists() {
            return;
        }
        if let Err(error) = self.note_under_the_lock(said, now) {
            tracing::warn!(name: "hook.standing_not_kept", error = format!("{error:#}"), "hook.standing_not_kept");
        }
    }

    fn note_under_the_lock(&self, said: &[Said], now: Timestamp) -> anyhow::Result<()> {
        let _lock = self.kept.lock()?;
        let before: AtEachHandler = self.kept.read().unwrap_or_default();
        let mut after = before.clone();
        for said in said {
            let kept = after.entry(said.handler.clone()).or_default();
            self.note_one(said, kept)?;
        }
        after.retain(|_, kept| !kept.0.is_empty());
        if after == before {
            return Ok(());
        }
        if after.is_empty() {
            return self.kept.remove(now);
        }
        self.kept.write(&after, now)
    }

    fn note_one(&self, said: &Said, kept: &mut AtEachMoment) -> anyhow::Result<()> {
        if kept.is_left_out() {
            return Ok(());
        }
        let from = kept.state(self.moment);
        let change = match said.answer {
            Err(Failure::StateNotOpened(_)) => return Ok(()),
            Err(_) => Change::Fail,
            Ok(_) if from == State::INITIAL => return Ok(()),
            Ok(_) => Change::Recover,
        };
        let to = moved(&said.handler, from, change)?;
        if to == State::INITIAL {
            kept.0.remove(self.moment);
        } else {
            kept.0.insert(self.moment.to_owned(), to.to_string());
        }
        Ok(())
    }
}

fn moved(handler: &str, from: State, change: Change) -> anyhow::Result<State> {
    let to = machines::step(from, change)?;
    if to == State::LeftOut {
        tracing::warn!(name: "hook.left_out", machine = State::NAME, handler, from = %from, event = %change, to = %to, "hook.left_out");
    } else {
        tracing::info!(name: "hook.standing", machine = State::NAME, handler, from = %from, event = %change, to = %to, "hook.standing");
    }
    Ok(to)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use jiff::{SignedDuration, Timestamp};
    use serde_json::Value;

    use super::Standings;
    use crate::hook::hearing::{Failure, Said};
    use crate::hook::kept::KEPT_UNCHANGED_FOR;
    use crate::hook::{Answer, App, Call, Ended, Event, Moment};

    fn call() -> Call {
        Call {
            id: None,
            tool: String::from("Bash"),
            input: Value::Null,
        }
    }

    fn standings(dir: &Path, session: &str, moment: Moment) -> Standings {
        Standings::of(
            dir,
            &Event {
                app: App::ClaudeCode,
                session: session.to_owned(),
                subagent: None,
                folder: PathBuf::from("/repo"),
                step: None,
                permission_mode: None,
                moment,
            },
        )
    }

    fn before(dir: &Path) -> Standings {
        standings(dir, "s1", Moment::BeforeTool(call()))
    }

    fn after(dir: &Path) -> Standings {
        let ended = Ended::Answered(Value::Null);
        standings(
            dir,
            "s1",
            Moment::AfterTool {
                call: call(),
                ended,
            },
        )
    }

    fn note(standings: &Standings, answer: Result<Answer, Failure>) {
        let said = Said {
            handler: String::from("guard"),
            answer,
            took: Duration::ZERO,
        };
        standings.note(&[said], crate::now());
    }

    fn is_left_out(standings: &Standings) -> bool {
        standings.left_out().contains("guard")
    }

    #[test]
    fn an_answer_where_a_handler_failed_starts_its_count_again_and_one_elsewhere_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let (before, after) = (before(dir.path()), after(dir.path()));
        for _ in 0..3 {
            note(&before, Err(Failure::OverTime));
            note(&before, Err(Failure::OverTime));
            note(&before, Ok(Answer::Nothing));
            assert!(!is_left_out(&before));
            assert!(!before.kept.file.exists());
        }
        for _ in 0..2 {
            note(&before, Err(Failure::OverTime));
            note(&after, Ok(Answer::Nothing));
        }
        assert!(!is_left_out(&before));
        note(&before, Err(Failure::OverTime));
        assert!(is_left_out(&before) && is_left_out(&after));
        note(&before, Ok(Answer::Nothing));
        assert!(is_left_out(&before));
    }

    #[test]
    fn failures_at_one_moment_are_not_in_a_row_with_those_at_another() {
        let dir = tempfile::tempdir().unwrap();
        let (before, after) = (before(dir.path()), after(dir.path()));
        for standings in [&before, &after, &before, &after] {
            note(standings, Err(Failure::OverTime));
            assert!(!is_left_out(standings));
        }
        note(&after, Err(Failure::OverTime));
        assert!(is_left_out(&before) && is_left_out(&after));
    }

    #[test]
    fn one_failure_right_after_an_answer_at_that_moment_leaves_no_handler_out() {
        let dir = tempfile::tempdir().unwrap();
        let prompt = String::from("hello");
        let prompt = standings(dir.path(), "s1", Moment::PromptSent { prompt });
        let before = before(dir.path());
        note(&prompt, Err(Failure::OverTime));
        note(&prompt, Err(Failure::OverTime));
        note(&before, Ok(Answer::Nothing));
        note(&before, Err(Failure::OverTime));
        assert!(!is_left_out(&before));
    }

    #[test]
    fn a_handler_whose_build_cannot_open_the_state_is_heard_again_as_soon_as_one_can() {
        let dir = tempfile::tempdir().unwrap();
        let before = before(dir.path());
        for _ in 0..4 {
            note(&before, Err(Failure::StateNotOpened(String::from("newer"))));
        }
        assert!(!is_left_out(&before));
    }

    #[test]
    fn an_unreadable_record_leaves_no_handler_out_and_is_written_anew() {
        let dir = tempfile::tempdir().unwrap();
        let before = before(dir.path());
        std::fs::create_dir_all(&before.kept.dir).unwrap();
        std::fs::write(&before.kept.file, "{").unwrap();
        assert!(!is_left_out(&before));
        for _ in 0..3 {
            note(&before, Err(Failure::OverTime));
        }
        assert!(is_left_out(&before));
    }

    #[test]
    fn a_session_long_unheard_of_is_forgotten_when_another_fails() {
        let dir = tempfile::tempdir().unwrap();
        let old = standings(dir.path(), "old", Moment::BeforeTool(call()));
        note(&old, Err(Failure::OverTime));
        let later: Timestamp = crate::now() + KEPT_UNCHANGED_FOR + SignedDuration::from_hours(1);
        let said = Said {
            handler: String::from("guard"),
            answer: Err(Failure::OverTime),
            took: Duration::ZERO,
        };
        let new = before(dir.path());
        new.note(&[said], later);
        assert!(!old.kept.file.exists() && new.kept.file.exists());
    }
}
