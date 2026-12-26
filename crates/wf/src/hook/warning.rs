use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::kept::KeptForSession;
use super::told::Untold;
use super::{Answer, Event, Moment, StateDir};

pub struct WarnsOf {
    pub kept_in: &'static str,
    pub told_again_when_this_changes: String,
    pub text: String,
}

pub struct Warning {
    of: WarnsOf,
    kept: KeptForSession,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Heard {
    about: String,
    by_person: bool,
    by_agent: bool,
}

impl Warning {
    pub fn due(of: WarnsOf, event: &Event, state_dir: &StateDir) -> Option<Warning> {
        let can_be_told = match event.moment {
            Moment::SessionStarts(_)
            | Moment::PromptSent { .. }
            | Moment::BeforeTool(_)
            | Moment::AfterTool { .. } => event.subagent.is_none() && !event.session.is_empty(),
            Moment::Stops { .. } | Moment::SessionEnds => false,
        };
        if !can_be_told {
            return None;
        }
        let session = format!("{}.{}", event.app, event.session);
        let kept = KeptForSession::in_folder(&state_dir.find().ok()?, of.kept_in, &session);
        let warning = Warning { of, kept };
        (!warning.heard().by_agent).then_some(warning)
    }

    fn heard(&self) -> Heard {
        let heard: Heard = self.kept.read().unwrap_or_default();
        if heard.about == self.of.told_again_when_this_changes {
            heard
        } else {
            Heard::default()
        }
    }

    pub fn say(&self, now: Timestamp) -> Option<Answer> {
        let before = Self::or_logged(self.mark_as_heard(now))?;
        if before.by_agent {
            return None;
        }
        let agent = self.of.text.clone();
        Some(if before.by_person {
            Answer::ForAgent(agent)
        } else {
            Answer::ForBoth {
                person: agent.clone(),
                agent,
            }
        })
    }

    fn mark_as_heard(&self, now: Timestamp) -> anyhow::Result<Heard> {
        let _locked = self.kept.lock()?;
        let before = self.heard();
        if !before.by_agent {
            let by_both = Heard {
                about: self.of.told_again_when_this_changes.clone(),
                by_person: true,
                by_agent: true,
            };
            self.kept.write(&by_both, now)?;
        }
        Ok(before)
    }

    pub fn say_again_what_was_untold(&self, said: &Answer, untold: &[Untold], now: Timestamp) {
        if !untold.contains(&Untold::ForAgent) {
            return;
        }
        let was_for_the_person = matches!(said, Answer::ForBoth { .. });
        let heard = Heard {
            about: self.of.told_again_when_this_changes.clone(),
            by_person: !(was_for_the_person && untold.contains(&Untold::ForPerson)),
            by_agent: false,
        };
        Self::or_logged(
            self.kept
                .lock()
                .and_then(|_locked| self.kept.write(&heard, now)),
        );
    }

    fn or_logged<T>(kept: anyhow::Result<T>) -> Option<T> {
        kept.inspect_err(|error| {
            tracing::warn!(name: "hook.warning_not_kept", error = format!("{error:#}"), "hook.warning_not_kept");
        })
        .ok()
    }
}
