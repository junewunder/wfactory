use lane::TOOL_SERVER_ENDS;
use serde_json::{Value, json};

use super::{CallNamingTheSession, Served, Server, StartedHere};
use crate::own_build::Placed;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    InputClosed,
    StoreMoved(CallAfterTheMove),
    NewerBuild(CallForTheNewerBuild),
    SessionNamed(CallNamingTheSession),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallAfterTheMove {
    pub moved: store::Moved,
    pub line: String,
    pub refusal: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallForTheNewerBuild {
    pub placed: Placed,
    pub line: String,
    pub refusal: Value,
}

pub fn unanswered(line: &str, read_ahead: Vec<u8>) -> Vec<u8> {
    let mut unanswered = line.as_bytes().to_vec();
    unanswered.push(b'\n');
    unanswered.extend(read_ahead);
    unanswered
}

pub(super) fn newer_build_failed_answer(call: &Value, placed: &Placed) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": call.get("id").cloned().unwrap_or(Value::Null),
        "result": {
            "content": [{ "type": "text", "text": format!(
                "Nothing was done: this server moved to the factory's newer build {}, which failed as it took over, so this session has no server now. Tell the person: the tools come back once the server is started again.",
                placed.path.display()
            ) }],
            "isError": true,
        },
    })
}

pub fn store_moved_answer(
    moved: store::Moved,
    left_running: &[&StartedHere],
    reached_by_the_next: bool,
    waited: &[String],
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
    if !waited.is_empty() {
        answer.push_str(&format!(
            " These jobs waited for room and had not started: {}. The server answering next goes on with their waits. If `job` does not find one there by its name, call start_job for it again.",
            waited.join(", ")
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
    pub(super) fn newer_build(&mut self) -> Option<Placed> {
        let Served::Owner(owner) = &self.session else {
            return None;
        };
        let something_waits = owner.checks.has_one_not_heard_to_its_end()
            || self.unanswered.has_a_check_under_way()
            || !self.copies.is_empty()
            || self.has_a_job_that_waits_for_room()
            || owner
                .taking
                .as_ref()
                .is_some_and(|taking| !taking.handover.can_change_servers());
        if something_waits {
            return None;
        }
        let moves = self.moves.as_mut()?;
        moves.newer(&self.state_dir)
    }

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
        let Served::Owner(owner) = &self.session else {
            return lanes_store_moved_answer(moved);
        };
        let started = owner.started.all();
        let (of_the_checkout, left_running): (Vec<&StartedHere>, Vec<&StartedHere>) = started
            .iter()
            .filter(|started| started.may_still_run(self.os))
            .partition(|started| owner.scope.is_run_of_the_checkout(&started.run));
        let reached_by_the_next = owner.scope.holder.is_some();
        let waited = self
            .room_waits
            .as_ref()
            .map(crate::room_waits::RoomWaits::waiting)
            .unwrap_or_default();
        let mut answer = store_moved_answer(moved, &left_running, reached_by_the_next, &waited);
        if !of_the_checkout.is_empty() {
            let runs: Vec<&str> = of_the_checkout.iter().map(|one| one.run.as_str()).collect();
            answer.push_str(&format!(
                " These jobs belong to this checkout and keep running, whichever server answers next: {}. Call `job` with a name to follow one.",
                runs.join(", ")
            ));
        }
        answer
    }
}
