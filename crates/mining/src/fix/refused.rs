use std::collections::BTreeSet;

use serde::Serialize;
use wf::guard::{Example, Guard};
use wf::report::BASH_TOOL;

use crate::calls::{Call, Calls, Session};
use crate::offered::counted;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Refused {
    pub calls: usize,
    pub sessions: usize,
    pub worked: usize,
    pub failed: usize,
    pub end_not_recorded: usize,
    pub sessions_with_a_recorded_end: usize,
    pub sessions_where_one_worked: usize,
    pub calls_cut_short: usize,
    pub sessions_with_the_failure: usize,
    pub sessions_where_it_refuses_the_failure: usize,
}

impl Refused {
    pub fn by(guard: &Guard, calls: &Calls, failed: &[&Call]) -> anyhow::Result<Refused> {
        let mut refused = Refused::default();
        let mut sessions: BTreeSet<Session> = BTreeSet::new();
        let mut ended: BTreeSet<Session> = BTreeSet::new();
        let mut worked: BTreeSet<Session> = BTreeSet::new();
        let shell_calls = calls
            .sessions
            .iter()
            .flat_map(|session| &session.calls)
            .filter(|call| call.logged.tool == BASH_TOOL);
        for call in shell_calls {
            if call.input_was_cut {
                refused.calls_cut_short += 1;
                continue;
            }
            if !refuses(guard, call)? {
                continue;
            }
            refused.calls += 1;
            sessions.insert(call.session);
            let Some(result) = &call.result else {
                refused.end_not_recorded += 1;
                continue;
            };
            ended.insert(call.session);
            if result.failed {
                refused.failed += 1;
            } else {
                refused.worked += 1;
                worked.insert(call.session);
            }
        }
        let mut failed_in: BTreeSet<Session> = BTreeSet::new();
        let mut stopped_in: BTreeSet<Session> = BTreeSet::new();
        for call in failed {
            failed_in.insert(call.session);
            if !call.input_was_cut && refuses(guard, call)? {
                stopped_in.insert(call.session);
            }
        }
        refused.sessions_with_the_failure = failed_in.len();
        refused.sessions_where_it_refuses_the_failure = stopped_in.len();
        refused.sessions = sessions.len();
        refused.sessions_with_a_recorded_end = ended.len();
        refused.sessions_where_one_worked = worked.len();
        Ok(refused)
    }

    pub fn one_worked_in_most_sessions(&self) -> bool {
        2 * self.sessions_where_one_worked > self.sessions_with_a_recorded_end
    }

    pub fn refuses_the_failure_in_most_sessions(&self) -> bool {
        2 * self.sessions_where_it_refuses_the_failure > self.sessions_with_the_failure
    }

    pub fn in_words(&self) -> String {
        let cut_short = if self.calls_cut_short == 0 {
            String::new()
        } else {
            format!(
                " {} could not be judged, since the log kept only the start.",
                counted(self.calls_cut_short, "shell call")
            )
        };
        format!(
            "It would have refused {} in {}: {} had worked, {} had failed, and how {} ended is not recorded. A refused call had worked in {} of the {} that recorded how one ended. It would have refused the failure it is for in {} of the {} that ran into it.{cut_short}",
            counted(self.calls, "past call"),
            counted(self.sessions, "session"),
            self.worked,
            self.failed,
            self.end_not_recorded,
            self.sessions_where_one_worked,
            counted(self.sessions_with_a_recorded_end, "session"),
            self.sessions_where_it_refuses_the_failure,
            counted(self.sessions_with_the_failure, "session"),
        )
    }
}

fn refuses(guard: &Guard, call: &Call) -> anyhow::Result<bool> {
    guard.matches_example(&Example::runs(&call.logged.input))
}
