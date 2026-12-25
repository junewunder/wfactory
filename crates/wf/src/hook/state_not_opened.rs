use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use store::NotOpened;

use super::kept::KeptForSession;
use super::told::Untold;
use super::{Answer, Event, Moment, StateDir};

const DIR: &str = "hook-state-not-opened";

pub struct Warning<'a> {
    of: &'a NotOpened,
    kept: KeptForSession,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Heard {
    by_person: bool,
    by_agent: bool,
}

pub fn is_why(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<store::Error>(),
            Some(
                store::Error::SchemaTooNew { .. }
                    | store::Error::RunOnAnotherBuild { .. }
                    | store::Error::MovingBack
                    | store::Error::Moved(_)
            )
        )
    })
}

impl<'a> Warning<'a> {
    pub fn due(of: &'a NotOpened, event: &Event, state_dir: &StateDir) -> Option<Warning<'a>> {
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
        let kept = KeptForSession::in_folder(&state_dir.find().ok()?, DIR, &session);
        let heard: Heard = kept.read().unwrap_or_default();
        (!heard.by_agent).then_some(Warning { of, kept })
    }

    pub fn say(&self, now: Timestamp, text: impl FnOnce(&NotOpened) -> String) -> Option<Answer> {
        let before = Self::or_logged(self.mark_as_heard(now))?;
        if before.by_agent {
            return None;
        }
        let agent = text(self.of);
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
        let before: Heard = self.kept.read().unwrap_or_default();
        if !before.by_agent {
            let by_both = Heard {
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
            tracing::warn!(name: "hook.state_not_opened_not_kept", error = format!("{error:#}"), "hook.state_not_opened_not_kept");
        })
        .ok()
    }
}

pub fn text(not_opened: &NotOpened, factory: &str, build: Option<&[String]>) -> String {
    let NotOpened { found, open_run } = not_opened;
    let understood = store::SCHEMA_VERSION;
    let build = build.map_or_else(
        || String::from("build the factory there"),
        |words| format!("run `{}` there", words.join(" ")),
    );
    let (why, fix) = match open_run {
        Some(run) if *found < understood => (
            format!(", and the build that run {run} is open on is gone"),
            String::from("Run up from the main checkout, which moves the run onto its build"),
        ),
        _ => (
            String::new(),
            format!("Bring this checkout to the newest commit of the default branch and {build}"),
        ),
    };
    format!(
        "The guards of this repository's harness, {factory}, that need its state do not work in this session, and neither does anything else its hooks read there: no build here can open the state, which is at store version {found}, while this build is at {understood}{why}. A call such a guard would stop goes through. {fix}: the next call then has them again. This is said once."
    )
}
