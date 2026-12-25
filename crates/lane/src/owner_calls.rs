use std::path::Path;
use std::sync::{Mutex, PoisonError};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::claude_calls::calls_in_transcript;
use crate::env_files::secrets_near;
use crate::t3::{Copied, calls_in_thread};
use crate::taken_by::{CLAUDE_SESSION_VAR, SessionIds, T3_THREAD_VAR};

pub(crate) const CODEX_CALLS_ARE_NOT_READ: &str =
    "it is a session in plain Codex, and wf does not read Codex's own record of its calls";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitsSpan {
    pub from: Timestamp,
    pub submitted: Option<Timestamp>,
}

impl UnitsSpan {
    fn holds(&self, at: Timestamp) -> bool {
        self.from <= at && self.submitted.is_none_or(|submitted| at <= submitted)
    }
}

#[derive(Debug, Default)]
pub struct UnitsSpans(Mutex<Vec<UnitsSpan>>);

impl UnitsSpans {
    pub fn prompted(&self, from: Timestamp) {
        self.change(|spans| {
            spans.push(UnitsSpan {
                from,
                submitted: None,
            });
        });
    }

    pub fn copied_until(&self, submitted: Timestamp) {
        self.change(|spans| {
            if let Some(open) = spans.iter_mut().find(|span| span.submitted.is_none()) {
                open.submitted = Some(submitted);
            }
        });
    }

    pub fn never_copied(&self) {
        self.change(|spans| spans.retain(|span| span.submitted.is_some()));
    }

    pub fn so_far(&self) -> Vec<UnitsSpan> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn change(&self, change: impl FnOnce(&mut Vec<UnitsSpan>)) {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallsWanted {
    pub from: Timestamp,
    pub to: Timestamp,
    pub left_to_units: Vec<UnitsSpan>,
}

impl CallsWanted {
    pub fn between(from: Timestamp, to: Timestamp) -> CallsWanted {
        CallsWanted {
            from,
            to,
            left_to_units: Vec::new(),
        }
    }

    pub fn include(&self, at: Timestamp) -> bool {
        self.from <= at && at <= self.to && !self.left_to_units.iter().any(|span| span.holds(at))
    }
}

pub struct OwnersServer<'a> {
    pub state_dir: &'a Path,
    pub owner_session: &'a str,
    pub ids: &'a SessionIds,
    pub session_lock: Result<(), &'a str>,
    pub checkout: &'a Path,
    pub ran: CallsWanted,
}

impl OwnersServer<'_> {
    pub fn log_its_end(&self) {
        let owner_session = self.owner_session;
        let Some(holder) = self.ids.holder() else {
            let why = match &self.ids.parent {
                Some(parent) => format!(
                    "it had nothing to read: session {parent} started it, so the thread's calls are not its own, {CLAUDE_SESSION_VAR} is not set where the server ran, and no call named a thread of Codex"
                ),
                None => format!(
                    "it had nothing to read: neither {T3_THREAD_VAR} nor {CLAUDE_SESSION_VAR} is set where the server ran, and no call named a thread of Codex"
                ),
            };
            tracing::info!(
                name: "owner_session.calls_not_copied",
                owner_session,
                why,
                "owner_session.calls_not_copied"
            );
            return;
        };
        if self.may_not_be_copied(&holder) {
            return;
        }
        let calls = self.calls();
        if self.may_not_be_copied(&holder) {
            return;
        }
        let copied = match calls {
            Ok(copied) => copied,
            Err(why) => {
                tracing::warn!(
                    name: "owner_session.calls_not_copied",
                    owner_session,
                    holder,
                    why,
                    "owner_session.calls_not_copied"
                );
                return;
            }
        };
        for not_copied in &copied.subagents_not_copied {
            tracing::warn!(
                name: "owner_session.calls_not_copied",
                owner_session,
                holder,
                subagent = not_copied.subagent,
                why = not_copied.why,
                "owner_session.calls_not_copied"
            );
        }
        if !copied.not_understood.is_empty() {
            tracing::warn!(
                name: "owner_session.calls_not_understood",
                owner_session,
                holder,
                items = copied.not_understood.join(", "),
                "owner_session.calls_not_understood"
            );
        }
        let any_ran = copied.each_with_its_subagent().next().is_some();
        let secrets = secrets_near(any_ran.then_some(self.checkout));
        for (subagent, n, tool) in copied.each_with_its_subagent() {
            tracing::debug!(
                name: "owner_session.tool",
                owner_session,
                holder,
                subagent = subagent.map(|subagent| subagent.id.as_str()),
                subagent_type = subagent.and_then(|subagent| subagent.agent_type.as_deref()),
                n,
                tool = tool.name,
                input = tool.input_to_keep(&secrets),
                "owner_session.tool"
            );
        }
        let left_to_a_submit_since = self
            .ran
            .left_to_units
            .iter()
            .find(|span| span.submitted.is_none())
            .map(|span| span.from.to_string());
        tracing::info!(
            name: "owner_session.ended",
            owner_session,
            holder,
            workspace = %self.checkout.display(),
            tool_calls = copied.calls.len(),
            left_to_a_submit_since,
            "owner_session.ended"
        );
    }

    fn may_not_be_copied(&self, holder: &str) -> bool {
        let forgotten = self.ids.forgotten_on_request(self.state_dir);
        let not_read = (self.ids.codex_thread.is_some() && !self.ids.are_in_the_environment())
            .then_some(CODEX_CALLS_ARE_NOT_READ);
        let why = self
            .session_lock
            .err()
            .or(forgotten.as_deref())
            .or(not_read);
        if let Some(why) = why {
            tracing::info!(
                name: "owner_session.calls_not_copied",
                owner_session = self.owner_session,
                holder,
                why,
                "owner_session.calls_not_copied"
            );
        }
        why.is_some()
    }

    fn calls(&self) -> Result<Copied, String> {
        match (self.ids.thread_it_speaks_for(), &self.ids.session) {
            (Some(thread), _) => calls_in_thread(self.ids.t3_home.as_deref(), thread, &self.ran)
                .map(|(_, copied)| copied)
                .map_err(|not_copied| not_copied.to_string()),
            (None, Some(session)) => {
                calls_in_transcript(self.ids.claude_projects.as_deref(), session, &self.ran)
                    .map(|(_, copied)| copied)
                    .map_err(|not_copied| not_copied.to_string())
            }
            (None, None) => Ok(Copied::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::{CallsWanted, UnitsSpans};

    fn second(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    fn included(spans: &UnitsSpans) -> Vec<i64> {
        let wanted = CallsWanted {
            left_to_units: spans.so_far(),
            ..CallsWanted::between(second(1), second(8))
        };
        (0..10).filter(|at| wanted.include(second(*at))).collect()
    }

    #[test]
    fn a_span_a_submit_copied_is_left_out_whole_and_the_calls_around_it_are_not() {
        let spans = UnitsSpans::default();
        assert_eq!(included(&spans), [1, 2, 3, 4, 5, 6, 7, 8]);
        spans.prompted(second(2));
        spans.copied_until(second(3));
        spans.prompted(second(5));
        spans.copied_until(second(6));
        assert_eq!(included(&spans), [1, 4, 7, 8]);
    }

    #[test]
    fn a_prompt_still_open_leaves_every_later_call_to_its_submit() {
        let spans = UnitsSpans::default();
        spans.prompted(second(4));
        assert_eq!(included(&spans), [1, 2, 3]);
    }

    #[test]
    fn a_prompt_whose_calls_no_submit_will_copy_leaves_nothing_out() {
        let spans = UnitsSpans::default();
        spans.prompted(second(2));
        spans.copied_until(second(3));
        spans.prompted(second(5));
        spans.never_copied();
        assert_eq!(included(&spans), [1, 4, 5, 6, 7, 8]);
    }
}
