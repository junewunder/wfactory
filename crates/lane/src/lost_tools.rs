use crate::review::{REVIEW_STEP, ReviewRecord, ReviewStep, Reviewed, review_footer};
use crate::session::{
    Ask, DEFAULT_SILENT_AFTER, PickedBy, SESSION_STEP, Selected, SessionRecord, SessionRef, Worker,
    WorkerAsk, WorkerChoice,
};
use crate::tools::{TOOLS_SERVER, all_served_tools};
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub const TOOL_SERVER_ENDS: &str = "The server of your tools ends now";
const CONNECTION_CLOSED: [&str; 2] = ["Connection closed", "MCP error -32000: Connection closed"];
const TRANSPORT_CLOSED: &str = "Transport closed";

pub(crate) fn is_served(tool: &str) -> bool {
    tool.strip_prefix(&all_served_tools())
        .is_some_and(|rest| rest.starts_with("__"))
}

fn server_is_gone(answer: &str) -> bool {
    let answer = answer.trim();
    CONNECTION_CLOSED.contains(&answer)
        || answer.starts_with(&format!("MCP server \"{TOOLS_SERVER}\" is not connected"))
        || answer.contains(&format!("No such tool available: {}__", all_served_tools()))
        || answer.contains(TOOL_SERVER_ENDS)
}

pub(crate) fn told_by_claude_code(failed: bool, answer: &str) -> bool {
    failed && server_is_gone(answer)
}

pub(crate) fn told_by_codex(failed: bool, answer: &str) -> bool {
    failed && (answer.contains(TRANSPORT_CLOSED) || answer.contains(TOOL_SERVER_ENDS))
}

fn tools_are_back(what_stands: &str) -> String {
    format!(
        "The `{TOOLS_SERVER}` tools stopped answering while you worked, so you could not hand in what you have. That was the harness's fault, not yours. The tools are back now.\n\n{what_stands} Do not start over: make the calls again that got no answer, finish what depended on them, and then submit."
    )
}

pub const SESSION_STANDS: &str = "Your work tree is as you left it. A check or job you had started and that had not ended was stopped when your turn ended, so start it again if you still need its result.";
pub const REVIEW_STANDS: &str =
    "The change under review is the same, and what you read of it stands.";

pub(crate) const ALREADY_RESUMED: &str = "it was already resumed once with its tools back";
pub(crate) const REVIEWER_CHANGED_THE_TREE: &str =
    "the reviewer changed the work tree, so its review counts for nothing";

impl<'a> Cx<'a> {
    pub(crate) fn lost_its_tools(
        &self,
        dir: &std::path::Path,
        ask: &WorkerAsk<'a>,
        worked: &crate::session::Worked,
        effect: i64,
        never_resumed: Option<&str>,
    ) -> Result<bool, Error> {
        let ended_silent = worked.submitted.is_none()
            && worked.unserved.is_none()
            && (worked.waited.silent || worked.ended_well());
        if !ended_silent || !worked.transcript.lost_tools {
            return Ok(false);
        }
        let (worker, choice) = self.who_held(&worked.session, (ask.worker, ask.choice.clone()))?;
        let held = WorkerAsk {
            worker,
            choice,
            ..ask.clone()
        };
        let why_not = never_resumed
            .map(String::from)
            .or_else(|| Self::continuable(dir, &held, &worked.session).err());
        tracing::warn!(
            name: "session.lost_its_tools",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect,
            session = worked.session.id(),
            resumed = why_not.is_none(),
            why_not,
            "session.lost_its_tools"
        );
        Ok(why_not.is_none())
    }

    pub(crate) fn session_with_its_tools_back(
        &mut self,
        workspace: &Workspace,
        ask: &Ask,
        (worker, choice): (&dyn Worker, WorkerChoice),
        cut_short: &SessionRecord,
    ) -> Result<SessionRecord, Stop> {
        let session = cut_short.conversation();
        let ask = Ask {
            prompt: tools_are_back(SESSION_STANDS),
            read_first: Vec::new(),
            worker: match session.worker_a_setting_gave_it_to() {
                Some(_) => Some(choice.clone()),
                None => ask.worker.clone(),
            },
            continues: Some(session),
            ..ask.clone()
        };
        let selected = self.selected(ask, worker)?;
        let selected = self.as_begun_by_another_build(SESSION_STEP, selected)?;
        self.step(SESSION_STEP, &selected, |cx, in_flight| {
            cx.run_session(
                workspace,
                &selected.input,
                (worker, choice),
                Some(ALREADY_RESUMED),
                in_flight,
            )
        })
    }

    pub(crate) fn review_with_its_tools_back(
        &mut self,
        workspace: &Workspace,
        review: &ReviewStep,
        worker: &dyn Worker,
        cut_short: &ReviewRecord,
    ) -> Result<ReviewRecord, Stop> {
        let session = cut_short.conversation();
        let step = ReviewStep {
            continues: Some(session.clone()),
            ..review.clone()
        };
        let selected: Selected<ReviewStep> = self.selected(step, worker)?;
        let selected = self.as_begun_by_another_build(REVIEW_STEP, selected)?;
        self.step(REVIEW_STEP, &selected, |cx, in_flight| {
            cx.finish_review(
                workspace,
                &selected.input,
                (worker, &session),
                cut_short.diffed_from.clone(),
                in_flight,
            )
        })
    }

    fn finish_review(
        &mut self,
        workspace: &Workspace,
        step: &ReviewStep,
        (worker, session): (&dyn Worker, &SessionRef),
        diffed_from: Option<String>,
        in_flight: crate::journal::InFlight,
    ) -> Result<ReviewRecord, Stop> {
        let dir = &workspace.path;
        let submit_command = self.settings.submit_command.clone();
        let choice = self.choice_of(&step.ask)?;
        let worked = self.run_worker(
            dir,
            &WorkerAsk {
                worker,
                picked_by: PickedBy::who_held(session, &step.choice()),
                prompt: &|tools| {
                    format!(
                        "{}{}",
                        tools_are_back(REVIEW_STANDS),
                        review_footer(choice, tools, &submit_command)
                    )
                },
                time_limit: step.ask.time_limit,
                memory_max: None,
                memory_needed: None,
                slots: &[],
                may_run: &[],
                may_start: &[],
                silent_after: DEFAULT_SILENT_AFTER,
                choice: step.choice(),
                continues: Some(session),
                attempt_goes_on_unserved: false,
            },
            in_flight,
        )?;
        let reviewed: Reviewed =
            self.submitted_by_reviewer(dir, step, &worked, step.ask.time_limit, in_flight.seq)?;
        let record = ReviewRecord {
            diffed_from,
            ..self.sorted_review(reviewed, &worked, None, in_flight)?
        };
        self.log_review(&record, in_flight.effect, Some(&worked));
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::{is_served, told_by_claude_code, told_by_codex};

    #[test]
    fn a_dead_tool_server_is_told_from_a_tool_that_answered_with_a_failure() {
        for gone in [
            "Connection closed",
            "MCP error -32000: Connection closed",
            "MCP server \"wf\" is not connected",
            "<tool_use_error>Error: No such tool available: mcp__wf__submit</tool_use_error>",
        ] {
            assert!(told_by_claude_code(true, gone), "{gone}");
            assert!(!told_by_claude_code(false, gone), "{gone}");
        }
        for answered in [
            "the check tests failed. Its output ends:\ncurl: Connection closed",
            "MCP server \"other\" is not connected",
            "No such tool available: Bash",
        ] {
            assert!(!told_by_claude_code(true, answered), "{answered}");
        }
        let died = "tool call error: tool call failed for `wf/submit`: Transport closed";
        assert!(told_by_codex(true, died) && !told_by_codex(false, died));
        assert!(is_served("mcp__wf__submit"));
        assert!(!is_served("mcp__wfx__submit") && !is_served("Bash"));
    }
}
