use std::path::Path;

use jiff::Timestamp;
use machines::Machine;
use machines::guards_watch::{Event as Change, State};
use os::Process;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracker::SEEN_WRITTEN_EVERY;

use super::conversation::codex_thread_of;
use super::{Served, Server};
use crate::describe::first_sentence;
use crate::guard::Guard;
use crate::hook::App;
use crate::hook::kept::KeptForSession;
use crate::install::Install;
use crate::logging::log_path;

const DIR: &str = "guards-watch";
const LIST_STAYS_UNDER_BYTES: usize = 1000;
const NOT_RECORDED: &str = "opened_session.not_recorded";

#[derive(Debug, Clone, Default)]
pub struct GuardsHere {
    factory: String,
    install: Option<Install>,
    declares_any: bool,
    refusing: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    guard: String,
    stops: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Watch {
    state: String,
    answered_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Caller {
    Named {
        app: App,
        session: String,
        process: Option<Process>,
    },
    KnownByItsProcess(Process),
}

impl Caller {
    fn app(&self) -> Option<App> {
        match self {
            Caller::Named { app, .. } => Some(*app),
            Caller::KnownByItsProcess(_) => None,
        }
    }

    fn kept_in(&self, state_dir: &Path) -> KeptForSession {
        let name = match self {
            Caller::Named { app, session, .. } => format!("{app}.{session}"),
            Caller::KnownByItsProcess(Process { pid, started }) => {
                format!("process.{pid}-{started}")
            }
        };
        KeptForSession::in_folder(state_dir, DIR, &name)
    }
}

impl GuardsHere {
    pub fn of(factory: &str, install: Option<Install>, guards: &[Guard]) -> GuardsHere {
        GuardsHere {
            factory: factory.to_owned(),
            install,
            declares_any: !guards.is_empty(),
            refusing: guards
                .iter()
                .filter(|guard| guard.answer.refuses())
                .map(|guard| Rule {
                    guard: guard.name.clone(),
                    stops: first_sentence(&guard.advice.reason),
                })
                .collect(),
        }
    }

    fn list(&self) -> String {
        let and_more = |left_out: usize| {
            format!(
                "- {left_out} more left out here: `{} guards list` shows them all.",
                self.factory
            )
        };
        let room = LIST_STAYS_UNDER_BYTES.saturating_sub(and_more(self.refusing.len()).len() + 1);
        let mut lines = Vec::new();
        let mut bytes = 0;
        for Rule { guard, stops } in &self.refusing {
            let line = format!("- {guard}: {stops}");
            if bytes + line.len() < room {
                bytes += line.len() + 1;
                lines.push(line);
            }
        }
        let left_out = self.refusing.len() - lines.len();
        if left_out > 0 {
            lines.push(and_more(left_out));
        }
        lines.join("\n")
    }

    fn why_and_what_a_person_can_do(&self, app: Option<App>, checkout: &Path) -> String {
        let factory = &self.factory;
        let has_its_hook = |app: App| {
            self.install
                .as_ref()
                .is_none_or(|install| install.apps_asked_before_a_tool(checkout).contains(&app))
        };
        match app {
            None => format!(
                "Which app this is cannot be told from here, and so not why either. A person can run `{factory} mcp --install` in this checkout: it writes the hooks of the apps in use here that wf has hooks for, and says what each asks before it runs them."
            ),
            Some(App::Codex) if has_its_hook(App::Codex) => String::from(
                "Most likely nobody has trusted them: Codex runs a repository's hooks only once a person has reviewed them, and skips them again after a change. A person can type `/hooks` in a Codex session here to review them, and then start a new session.",
            ),
            Some(App::Codex) => format!(
                "This checkout has no hook of wf for Codex. A person can run `{factory} mcp --install --app codex` here, commit what it writes, and trust the hooks when a new Codex session asks."
            ),
            Some(app) if has_its_hook(app) => String::from(
                "The checkout has the hooks, so why they do not run is not known. A person can type `/hooks` in the session to see which ones the app knows: it runs none in a folder nobody has trusted, or while its settings switch hooks off.",
            ),
            Some(_) => format!(
                "This checkout has no hook of wf for this app. A person can run `{factory} mcp --install` here, commit what it writes and start a new session."
            ),
        }
    }

    fn notice(&self, app: Option<App>, checkout: &Path) -> String {
        let opening = format!(
            "The guards of {} are not running in this session: its calls reach wf's tools, and no hook of the app was heard. So nothing stops a call here that they would stop. {} Tell the person this.",
            self.factory,
            self.why_and_what_a_person_can_do(app, checkout)
        );
        if self.refusing.is_empty() {
            return opening;
        }
        format!(
            "{opening}\nUntil it is mended, keep to these rules by yourself, since nothing here holds you to them:\n{}",
            self.list()
        )
    }
}

impl Watch {
    fn on(&mut self, change: Change) -> anyhow::Result<()> {
        let from: State = self.state.parse().unwrap_or(State::INITIAL);
        let to = machines::step(from, change)?;
        tracing::info!(name: "guards_watch.moved", machine = State::NAME, from = %from, event = %change, to = %to, "guards_watch.moved");
        self.state = to.to_string();
        Ok(())
    }
}

impl Server<'_> {
    pub(super) fn unguarded_notice(&self, params: &Value) -> Option<String> {
        if !self.guards.declares_any {
            return None;
        }
        let Served::Owner(owner) = &self.session else {
            return None;
        };
        let caller = self.caller(params)?;
        let is_told = self.watch(&caller).unwrap_or_else(|error| {
            tracing::warn!(name: "guards_watch.not_kept", error = format!("{error:#}"), "guards_watch.not_kept");
            false
        });
        is_told.then(|| self.guards.notice(caller.app(), &owner.scope.checkout))
    }

    fn caller(&self, params: &Value) -> Option<Caller> {
        let Served::Owner(owner) = &self.session else {
            return None;
        };
        if let Some(thread) = codex_thread_of(params) {
            return Some(Caller::Named {
                app: App::Codex,
                session: thread.to_owned(),
                process: Process::parent(),
            });
        }
        if let Some(opened) = &owner.opened {
            let (app, session, process) = opened.names();
            return Some(Caller::Named {
                app,
                session: session.to_owned(),
                process,
            });
        }
        Process::parent().map(Caller::KnownByItsProcess)
    }

    fn watch(&self, caller: &Caller) -> anyhow::Result<bool> {
        let now = self.clock.now();
        let kept = caller.kept_in(&self.state_dir);
        let _locked = kept.lock()?;
        let mut watch = kept.read::<Option<Watch>>()?.unwrap_or_else(|| Watch {
            state: State::INITIAL.to_string(),
            answered_at: now,
        });
        let state: State = watch.state.parse().unwrap_or(State::INITIAL);
        if state.is_final() {
            return Ok(false);
        }
        let change = if self.a_hook_was_heard(caller, watch.answered_at)? {
            Change::HearHook
        } else if state == State::NothingCalled {
            Change::AnswerCall
        } else {
            Change::HearNoHook
        };
        watch.on(change)?;
        kept.write(&watch, now)?;
        Ok(change == Change::HearNoHook)
    }

    fn a_hook_was_heard(&self, caller: &Caller, answered_at: Timestamp) -> anyhow::Result<bool> {
        let state = self.store.sql()?;
        Ok(match caller {
            Caller::Named {
                app,
                session,
                process,
            } => {
                tracker::a_hook_reached(state, &app.to_string(), session, *process)?
                    || self.a_hook_could_not_record(session, answered_at)?
            }
            Caller::KnownByItsProcess(_) => tracker::a_hook_reached_a_session_of_no_known_process(
                state,
                answered_at - SEEN_WRITTEN_EVERY * 2,
            )?,
        })
    }

    fn a_hook_could_not_record(&self, session: &str, since: Timestamp) -> anyhow::Result<bool> {
        let log = log_path(&self.state_dir);
        if !log.exists() {
            return Ok(false);
        }
        let since = since - SEEN_WRITTEN_EVERY * 2;
        let not_recorded = logdb::Reader::open(&log, None)?.events(&logdb::Filter {
            name: Some(NOT_RECORDED.to_owned()),
            since_micros: Some(since.as_microsecond()),
            limit: u32::MAX,
            ..logdb::Filter::default()
        })?;
        Ok(not_recorded.iter().any(|row| {
            row.fields["session"] == session
                && row.fields["reached_by"] == tracker::ReachedBy::Hooks.to_string()
        }))
    }
}

#[cfg(test)]
mod tests;
