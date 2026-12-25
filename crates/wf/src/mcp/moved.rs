use lane::TOOL_SERVER_ENDS;
use serde_json::Value;

use super::{Served, Server, StartedHere};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    InputClosed,
    StoreMoved(CallAfterTheMove),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallAfterTheMove {
    pub moved: store::Moved,
    pub line: String,
    pub refusal: Value,
}

impl CallAfterTheMove {
    pub fn unanswered_before(&self, read_ahead: Vec<u8>) -> Vec<u8> {
        let mut unanswered = self.line.clone().into_bytes();
        unanswered.push(b'\n');
        unanswered.extend(read_ahead);
        unanswered
    }
}

pub fn store_moved_answer(
    moved: store::Moved,
    left_running: &[&StartedHere],
    reached_by_the_next: bool,
) -> String {
    let mut answer = format!(
        "Nothing was done: this factory moved to a newer wf build while this server ran ({moved}). This server ends now. Make the same call again; the newer wf build answers it."
    );
    if !left_running.is_empty() {
        let jobs: Vec<String> = left_running
            .iter()
            .map(|started| format!("{} (job {})", started.run, started.job))
            .collect();
        let reached = if reached_by_the_next {
            "The server answering next for this session reaches them: it reports on them, stops them, and ends them with the session. If none comes, each ends at its time limit."
        } else {
            "The server answering next cannot reach them, since this one does not hold the session's lock (another server for the same session does, or the session has no id), so it cannot report on or stop them, and each ends at its time limit."
        };
        answer.push_str(&format!(
            " The jobs this session started keep running: {}. {reached}",
            jobs.join(", ")
        ));
    }
    answer
}

pub fn lanes_store_moved_answer(moved: store::Moved) -> String {
    format!(
        "Nothing was done: this factory moved to a newer wf build while this server ran ({moved}), and no copy of that build could answer in its place. {TOOL_SERVER_ENDS}. Leave your work as it is and end your turn without submitting: the lane then goes on with this session once more, with its tools back."
    )
}

impl Server<'_> {
    pub(super) fn or_moved_meanwhile(&self, mut reply: Value) -> Value {
        let refused = reply.pointer("/result/isError") == Some(&Value::Bool(true));
        if refused
            && let Ok(Some(moved)) = self.store.moved()
            && let Some(text) = reply.pointer_mut("/result/content/0/text")
        {
            let said = text.as_str().unwrap_or_default();
            *text = Value::from(format!(
                "This factory moved to a newer wf build while this call ran ({moved}), so the call may be partly done. Make the same call again; the newer wf build answers it. This call ended with: {said}"
            ));
        }
        reply
    }

    pub(super) fn store_moved_answer(&self, moved: store::Moved) -> String {
        let (left_running, reached_by_the_next): (Vec<&StartedHere>, bool) = match &self.session {
            Served::Owner(owner) => (
                owner
                    .started
                    .iter()
                    .filter(|started| started.may_still_run(self.os))
                    .collect(),
                owner.scope.holder.is_some(),
            ),
            Served::Lane(_) => return lanes_store_moved_answer(moved),
        };
        store_moved_answer(moved, &left_running, reached_by_the_next)
    }
}
