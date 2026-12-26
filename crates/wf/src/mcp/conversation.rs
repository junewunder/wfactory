use lane::{GITHUB_READ_TOOL, PAST_ANSWERS_TOOL, SessionIds};
use os::Process;
use serde_json::Value;

use super::{Served, Server};
use crate::hook::App;
use crate::opened::Opened;
use crate::tool_answer::Answer;

const ANSWER_ANY_CONVERSATION: [&str; 2] = [GITHUB_READ_TOOL, PAST_ANSWERS_TOOL];
const CODEX_THREAD: &str = "/_meta/threadId";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallNamingTheSession {
    pub codex_thread: String,
    pub line: String,
}

pub(super) fn codex_thread_of(params: &Value) -> Option<&str> {
    params
        .pointer(CODEX_THREAD)
        .and_then(Value::as_str)
        .filter(|thread| !thread.trim().is_empty())
}

pub(super) struct AnotherConversation {
    its: String,
    served: String,
}

impl AnotherConversation {
    pub(super) fn refusal_of(&self, tool: &str) -> Option<Answer> {
        if ANSWER_ANY_CONVERSATION.contains(&tool) {
            return None;
        }
        Some(Answer::refused(format!(
            "Nothing was done: this call comes from the Codex thread {}, and this server works for the thread {}, whose call came first. It holds that thread's unit and jobs, and answering {tool} here would hand them to another conversation. Start a Codex session of its own for this thread, which gets a server of its own, and call {tool} there. Here only {} answer it.",
            self.its,
            self.served,
            ANSWER_ANY_CONVERSATION.join(" and ")
        )))
    }
}

impl Server<'_> {
    pub(super) fn session_open_in_the_app<'s>(
        &'s self,
        params: &'s Value,
    ) -> Option<(App, &'s str, Option<Process>)> {
        if let Some(thread) = codex_thread_of(params) {
            return Some((App::Codex, thread, Process::parent()));
        }
        match &self.session {
            Served::Owner(owner) => owner.opened.as_ref().map(Opened::names),
            Served::Lane(_) => None,
        }
    }

    pub(super) fn session_that_calls(&self, codex_thread: Option<&str>) -> Option<String> {
        let ids = SessionIds::of_a_command(|name| std::env::var(name).ok());
        let served = match &self.session {
            Served::Owner(owner) => owner.ids.codex_thread.clone(),
            Served::Lane(_) => None,
        };
        SessionIds {
            codex_thread: codex_thread
                .map(str::to_owned)
                .or(served)
                .or(ids.codex_thread),
            ..ids
        }
        .name_both_its_commands_and_its_tools_give()
    }

    pub(super) fn named_first_by(&self, call: &Value) -> Option<String> {
        let Served::Owner(owner) = &self.session else {
            return None;
        };
        if !owner.ids.wait_for_a_call_to_name_them() {
            return None;
        }
        codex_thread_of(call.get("params")?).map(str::to_owned)
    }

    pub(super) fn another_conversation(&self, params: &Value) -> Option<AnotherConversation> {
        let Served::Owner(owner) = &self.session else {
            return None;
        };
        let served = owner.ids.codex_thread.as_deref()?;
        let its = codex_thread_of(params)?;
        (its != served).then(|| AnotherConversation {
            its: its.to_owned(),
            served: served.to_owned(),
        })
    }
}
