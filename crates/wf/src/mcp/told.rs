use serde_json::{Value, json};
use tracker::{ToSession, ToldMessages};

use super::{Served, Server};

impl Server<'_> {
    pub(super) fn with_messages_told(&mut self, call: &Value, mut reply: Value) -> Value {
        let of_another = call
            .get("params")
            .is_some_and(|params| self.another_conversation(params).is_some());
        if of_another {
            return reply;
        }
        let Some(content) = reply
            .pointer_mut("/result/content")
            .and_then(Value::as_array_mut)
        else {
            return reply;
        };
        let Some(to) = self.session_told() else {
            return reply;
        };
        let tool = call
            .pointer("/params/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let now = self.clock.now();
        match ToldMessages::new(&mut self.store).put_in_answer(to, tool, now) {
            Ok(told) => {
                let texts = told
                    .iter()
                    .map(|message| json!({ "type": "text", "text": message.for_the_session() }));
                content.splice(0..0, texts);
            }
            Err(error) => tracing::warn!(
                name: "mcp.message_not_given",
                unit = to.unit.0,
                attempt = to.attempt,
                effect = to.effect,
                why = %error,
                "mcp.message_not_given"
            ),
        }
        reply
    }

    fn session_told(&mut self) -> Option<ToSession> {
        let of = |scope: &lane::SessionScope| ToSession {
            unit: scope.unit.id,
            attempt: scope.attempt,
            effect: scope.effect,
        };
        match &self.session {
            Served::Lane(scope) => Some(of(scope)),
            Served::Owner(_) => self.held_scope().as_ref().map(of),
        }
    }
}

#[cfg(test)]
mod tests;
