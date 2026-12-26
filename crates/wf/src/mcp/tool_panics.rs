use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use machines::Machine;
use machines::tool_panics::{Event, State};
use serde_json::Value;

use super::{Served, Server};
use crate::panics::{Panicked, caught};
use crate::tool_answer::Answer;

#[derive(Debug, Clone, Default)]
pub struct ToolPanics(Arc<Mutex<BTreeMap<String, OfOneTool>>>);

#[derive(Debug)]
struct OfOneTool {
    state: State,
    first: Panicked,
}

impl ToolPanics {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, OfOneTool>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn out_of_use(&self, tool: &str) -> Option<Answer> {
        let panics = self.lock();
        let of_it = panics.get(tool)?;
        (of_it.state == State::OutOfUse).then(|| {
            Answer::refused(format!(
                "{tool} is out of use in this session: it panicked three times, first at {}: {}\nThis session's other tools work as before. Go on without {tool}, and say in your report or to the person that it is broken.",
                of_it.first.at, of_it.first.words
            ))
        })
    }
}

impl Server<'_> {
    pub(super) fn answer_of(
        &mut self,
        tool: &str,
        arguments: Value,
        codex_thread: Option<&str>,
    ) -> Answer {
        if let Some(refusal) = self.panics.out_of_use(tool) {
            return refusal;
        }
        let harness_tool = self.harness_tools.iter().find(|known| known.name == tool);
        caught(|| match harness_tool {
            Some(known) => (known.call)(self, arguments),
            None => self.factory_tool(tool, &arguments, codex_thread),
        })
        .unwrap_or_else(|panicked| self.answer_to_a_panic(tool, panicked))
    }

    fn answer_to_a_panic(&mut self, tool: &str, panicked: Panicked) -> Answer {
        let undone = self.store.undo_an_unfinished_change();
        self.note_a_panic(tool, &panicked);
        if let Err(error) = undone {
            tracing::error!(name: "tool.change_not_undone", tool, error = %error, "tool.change_not_undone");
        }
        self.panics.out_of_use(tool).unwrap_or_else(|| {
            Answer::refused(format!(
                "{tool} panicked at {}: {}\nThe call may be partly done. This session's other tools work as before, and {tool} is out of use here once it has panicked three times.",
                panicked.at, panicked.words
            ))
        })
    }

    fn note_a_panic(&mut self, tool: &str, panicked: &Panicked) {
        let mut panics = self.panics.lock();
        let of_it = panics.entry(tool.to_owned()).or_insert_with(|| OfOneTool {
            state: State::INITIAL,
            first: panicked.clone(),
        });
        let Some(to) = of_it.state.on(Event::Panic) else {
            return;
        };
        let from = std::mem::replace(&mut of_it.state, to);
        let (lanes, owners) = match &self.session {
            Served::Lane(scope) => (Some(scope), None),
            Served::Owner(owner) => (None, Some(&owner.scope.server)),
        };
        tracing::error!(
            name: "tool.panicked",
            unit = lanes.map(|scope| scope.unit.id.0),
            attempt = lanes.map(|scope| scope.attempt),
            effect = lanes.map(|scope| scope.effect),
            owner_session = owners,
            tool,
            at = panicked.at,
            panic = panicked.words,
            machine = State::NAME,
            %from,
            event = %Event::Panic,
            %to,
            "tool.panicked"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::panic::panic_any;
    use std::sync::Arc;

    use serde_json::{Value, json};

    use super::super::for_tests::{every_job_runs, owner_session, serving};
    use super::super::harness_tool::{Beside, HarnessTool, Place};
    use super::super::made_up::asked;
    use super::super::{HARNESS_TOOLS, Served, Server};
    use crate::tool_answer::Answer;

    const HOLDER: &str = "claude:s-1";

    const fn crashing(
        name: &'static str,
        call: fn(&mut Server<'_>, Value) -> Answer,
    ) -> HarnessTool {
        HarnessTool {
            name,
            says: "Crash.",
            lanes_sessions: true,
            owners_sessions: |_| true,
            waits: false,
            beside: Beside::CallsThatWait,
            place: |_| Place::AfterTheFactorys,
            offer: |_| Some(json!({ "name": "crashing", "inputSchema": { "type": "object" } })),
            call,
        }
    }

    const CRASHING: [HarnessTool; 3] = [
        crashing("in_a_change", |server, _| {
            let change = server.store.change().unwrap();
            change
                .sql()
                .execute_batch("CREATE TABLE half_done (id)")
                .unwrap();
            panic_any("in a change")
        }),
        crashing("in_an_open_transaction", |server, _| {
            let conn = server.store.sql().unwrap();
            conn.execute_batch("BEGIN IMMEDIATE; CREATE TABLE half_done (id)")
                .unwrap();
            panic_any("in an open transaction")
        }),
        crashing("while_following_a_job", |server, _| {
            server.lending_what_it_follows(|_, _| panic_any("while following a job"))
        }),
    ];

    fn call(server: &mut Server<'_>, tool: &str, arguments: Value) -> (bool, String) {
        let call = json!({ "name": tool, "arguments": arguments });
        let result = asked(server, "tools/call", call)["result"].take();
        (
            result["isError"].as_bool().unwrap(),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn with_the_crashing() -> Vec<HarnessTool> {
        HARNESS_TOOLS.iter().copied().chain(CRASHING).collect()
    }

    #[test]
    fn a_panic_with_a_transaction_open_undoes_it_and_leaves_the_store_to_the_next_call() {
        let tools = with_the_crashing();
        for (tool, words) in [
            ("in_a_change", "in a change"),
            ("in_an_open_transaction", "in an open transaction"),
        ] {
            let state = tempfile::tempdir().unwrap();
            let os = test_services::Scripted::new();
            let mut server = serving(owner_session(false), state.path(), &os);
            server.harness_tools = &tools;
            let (refused, text) = call(&mut server, tool, json!({}));
            assert!(
                refused && text.contains(words) && text.contains("tool_panics.rs:"),
                "{text}"
            );
            let half_done: i64 = server
                .store
                .sql()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE name = 'half_done'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(half_done, 0, "{tool}");
            let change = server.store.change().unwrap();
            change.commit().unwrap();
        }
    }

    #[test]
    fn a_panic_in_a_tool_of_wfs_own_keeps_the_sessions_lock_and_the_jobs_it_follows() {
        let tools = with_the_crashing();
        let state = tempfile::tempdir().unwrap();
        let os = every_job_runs();
        let mut session = owner_session(false);
        if let Served::Owner(owner) = &mut session {
            owner.session_lock = Some(Ok(Arc::new(
                lane::hold_session(state.path(), HOLDER).unwrap(),
            )));
        }
        let mut server = serving(session, state.path(), &os);
        server.harness_tools = &tools;
        let (refused, text) = call(&mut server, "start_job", json!({ "name": "build" }));
        assert!(!refused, "{text}");
        let follow = json!({ "id": 1, "wait_seconds": 0 });
        let running = call(&mut server, "job", follow.clone());
        assert!(!running.0, "{}", running.1);
        assert!(!server.unanswered.follows_nothing());

        let (refused, text) = call(&mut server, "while_following_a_job", json!({}));
        assert!(refused && text.contains("while following a job"), "{text}");

        assert!(!server.unanswered.follows_nothing());
        assert!(lane::session_is_served(state.path(), HOLDER).unwrap());
        let Served::Owner(owner) = &server.session else {
            unreachable!("the session is an owner's")
        };
        assert_eq!(owner.started.all().len(), 1);
        let (refused, text) = call(&mut server, "job", follow);
        assert!(!refused, "{text}");
    }
}
