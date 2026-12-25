use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use lane::SessionIds;
use machines::Machine;
use machines::tools_watch::{Event as Change, State};
use os::Process;
use serde::{Deserialize, Serialize};
use store::Store;

use super::kept::KeptForSession;
use super::{
    Answer, App, Event, Handler, Moment, StartedBy, StateDir, WayBackToTools, sent_by_a_program,
};
use crate::commands::DATABASE_FILE;
use crate::hand::Hand;
use crate::install::MCP_JSON;
use crate::session_server::{SessionServer, Stands};

pub const NAME: &str = "missing tools";
pub const HANDLER: Handler = Handler::WithoutStore(tell_the_person);
const DIR: &str = "tools-watch";
const A_SERVER_STARTS_WITHIN: SignedDuration = SignedDuration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Watch {
    awaited_since: Timestamp,
    state: String,
    last_server: Option<Process>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[strum(serialize_all = "snake_case")]
enum Missing {
    NeverStarted,
    Ended,
    EndedForANewerBuild,
}

pub fn concerns(event: &Event, state_dir: &StateDir) -> bool {
    event.step.is_none()
        && match &event.moment {
            Moment::SessionStarts(by) => *by != StartedBy::Compacted,
            Moment::PromptSent { prompt } => {
                !sent_by_a_program(prompt) && may_have_changed(event, state_dir).unwrap_or(true)
            }
            _ => false,
        }
}

fn watched(app: App) -> Option<(Process, WayBackToTools)> {
    let way_back = app.way_back_to_its_tools()?;
    Some((app.session_process()?, way_back))
}

fn may_have_changed(event: &Event, state_dir: &StateDir) -> anyhow::Result<bool> {
    let Some((app, _)) = watched(event.app) else {
        return Ok(false);
    };
    let state_dir = state_dir.find()?;
    let watch: Option<Watch> = KeptForSession::in_folder(&state_dir, DIR, &event.session).read()?;
    let state = watch.as_ref().map_or(State::INITIAL, Watch::state);
    let Some(server) = SessionServer::started_by(app, &state_dir)? else {
        return Ok(state != State::ToldMissing
            && watch.is_none_or(|watch| watch.waited_long_enough(crate::now()))
            && crate::logging::toplevel_by_files_or_git()
                .is_some_and(|top| top.join(MCP_JSON).exists()));
    };
    let known_as = match server.stands() {
        Stands::Serves => State::Served,
        Stands::Ended | Stands::EndedForANewerBuild => State::ToldMissing,
    };
    let is_known = watch.is_some_and(|watch| watch.last_server == Some(server.process));
    Ok(!is_known || state != known_as)
}

fn tell_the_person(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let Some((app, way_back)) = watched(event.app) else {
        return Ok(Answer::Nothing);
    };
    let now = hand.now();
    let kept = KeptForSession::in_folder(hand.state_dir(), DIR, &event.session);
    let _locked = kept.lock()?;
    let before: Option<Watch> = kept.read().unwrap_or_else(|error| {
        tracing::warn!(name: "tools_watch.unread", error = format!("{error:#}"), "tools_watch.unread");
        None
    });
    let mut watch = before.clone().unwrap_or_else(|| Watch::from(now));
    let missing = if matches!(event.moment, Moment::SessionStarts(_)) {
        watch.awaited_since = now;
        None
    } else {
        watch.look(event, app, hand)?
    };
    if before.as_ref() != Some(&watch) {
        kept.write(&watch, now)?;
    }
    Ok(missing.map_or(Answer::Nothing, |missing| {
        let person = missing.line(way_back, &hand.offers.factory);
        match hand.offers.rules_without_tools() {
            Some(agent) => Answer::ForBoth { person, agent },
            None => Answer::ForPerson(person),
        }
    }))
}

impl Watch {
    fn from(now: Timestamp) -> Watch {
        Watch {
            awaited_since: now,
            state: State::INITIAL.to_string(),
            last_server: None,
        }
    }

    fn state(&self) -> State {
        self.state.parse().unwrap_or(State::INITIAL)
    }

    fn look(
        &mut self,
        event: &Event,
        app: Process,
        hand: &Hand<'_, ()>,
    ) -> anyhow::Result<Option<Missing>> {
        let server = SessionServer::started_by(app, hand.state_dir())?;
        let holds_the_session = SessionIds {
            parent: parent_on_record(event, hand.state_dir()),
            ..SessionIds::of(|name| std::env::var(name).ok())
                .of_a_session_in(&event.app.to_string(), &event.session)
        }
        .holder()
        .map_or(Ok(false), |holder| {
            lane::session_is_served(hand.state_dir(), &holder)
        })?;
        let is_another = server
            .as_ref()
            .is_some_and(|server| self.last_server != Some(server.process));
        if let Some(server) = &server {
            self.last_server = Some(server.process);
        }
        if (is_another || holds_the_session) && self.state() != State::Served {
            self.on(Change::Serve)?;
        }
        if holds_the_session || self.state() == State::ToldMissing {
            return Ok(None);
        }
        let missing = match server.map(|server| server.stands()) {
            Some(Stands::Serves) => None,
            Some(Stands::Ended) => Some(Missing::Ended),
            Some(Stands::EndedForANewerBuild) => Some(Missing::EndedForANewerBuild),
            None => self.never_started(hand).then_some(Missing::NeverStarted),
        };
        if let Some(missing) = missing {
            self.on(Change::Miss)?;
            tracing::info!(name: "tools_watch.told", missing = %missing, "tools_watch.told");
        }
        Ok(missing)
    }

    fn waited_long_enough(&self, now: Timestamp) -> bool {
        now.duration_since(self.awaited_since) >= A_SERVER_STARTS_WITHIN
    }

    fn never_started(&self, hand: &Hand<'_, ()>) -> bool {
        self.waited_long_enough(hand.now())
            && hand
                .offers
                .install
                .as_ref()
                .zip(hand.root.as_deref())
                .is_some_and(|(install, top)| {
                    install.has_its_mcp_entry(top) && !crate::install::is_being_built(top)
                })
    }

    fn on(&mut self, change: Change) -> anyhow::Result<()> {
        let from = self.state();
        let to = machines::step(from, change)?;
        tracing::info!(name: "tools_watch.moved", machine = State::NAME, from = %from, event = %change, to = %to, "tools_watch.moved");
        self.state = to.to_string();
        Ok(())
    }
}

fn parent_on_record(event: &Event, state_dir: &Path) -> Option<String> {
    let state = Store::open_to_read(&state_dir.join(DATABASE_FILE)).ok()?;
    SessionIds::on_record(state.sql().ok()?, &event.app.to_string(), &event.session)
        .ok()?
        .parent
}

impl Missing {
    fn line(self, way_back: WayBackToTools, factory: &str) -> String {
        let back = way_back.after_a_loss;
        match self {
            Missing::NeverStarted => format!(
                "This session has none of the tools of this repository's harness, {factory}: its tool server never started. Most likely it was not approved, and whether the approval was refused or never asked for cannot be told from here; it may also have failed as it started. {}.",
                way_back.to_be_asked_for_approval
            ),
            Missing::Ended => format!(
                "This session has lost the tools of this repository's harness, {factory}: its tool server ended while the session went on. Most likely it crashed or was stopped. {back}."
            ),
            Missing::EndedForANewerBuild => format!(
                "This session has lost the tools of this repository's harness, {factory}: the factory moved to a newer build, and the tool server of the older one ended. {back}: that starts the newer build."
            ),
        }
    }
}
