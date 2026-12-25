use jiff::Timestamp;
use store::NotOpened;

use super::kept::KeptForSession;
use super::{Answer, Event, Moment, StateDir};

const DIR: &str = "hook-state-not-opened";

pub struct Warning<'a> {
    of: &'a NotOpened,
    kept: KeptForSession,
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
        (!kept.file.exists()).then_some(Warning { of, kept })
    }

    pub fn is_first(&self, now: Timestamp) -> bool {
        self.kept
            .lock()
            .and_then(|_locked| {
                let is_first = !self.kept.file.exists();
                if is_first {
                    self.kept.write(&true, now)?;
                }
                Ok(is_first)
            })
            .unwrap_or_else(|error| {
                tracing::warn!(name: "hook.state_not_opened_not_kept", error = format!("{error:#}"), "hook.state_not_opened_not_kept");
                false
            })
    }

    pub fn was_not_told(&self, now: Timestamp) {
        if let Err(error) = self.kept.remove(now) {
            tracing::warn!(name: "hook.state_not_opened_not_kept", error = format!("{error:#}"), "hook.state_not_opened_not_kept");
        }
    }

    pub fn text(&self, factory: &str, build: Option<&[String]>) -> Answer {
        let NotOpened { found, open_run } = self.of;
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
                format!(
                    "Bring this checkout to the newest commit of the default branch and {build}"
                ),
            ),
        };
        let said = format!(
            "The guards of this repository's harness, {factory}, that need its state do not work in this session, and neither does anything else its hooks read there: no build here can open the state, which is at store version {found}, while this build is at {understood}{why}. A call such a guard would stop goes through. {fix}: the next call then has them again. This is said once."
        );
        Answer::ForBoth {
            person: said.clone(),
            agent: said,
        }
    }
}
