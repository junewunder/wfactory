use std::path::Path;

use lane::{Submitter, TOOLS_SERVER};
use serde_json::{Value, json};
use tracker::{Unit, UnitId};

use super::{Served, Server, harness_tools};
use crate::tool_answer::Answer;

pub const MAX_TOOL_NAME: usize = 64 - "mcp____".len() - TOOLS_SERVER.len();

#[derive(Debug, Clone, Copy)]
pub enum ToolFn {
    OnUnit(fn(&ToolScope<'_>, &Value) -> Result<String, String>),
    OnWork(fn(&ToolScope<'_>, &Value) -> Result<String, String>),
    Anywhere(fn(&Checkout<'_>, &Value) -> Result<String, String>),
    InOpenedSessions(fn(&Checkout<'_>, &Value) -> Result<String, String>),
}

impl ToolFn {
    pub fn needs_a_unit(self) -> bool {
        matches!(self, ToolFn::OnUnit(_) | ToolFn::OnWork(_))
    }

    pub fn is_for_lanes(self) -> bool {
        !matches!(self, ToolFn::InOpenedSessions(_))
    }

    fn is_offered_to(self, session: &Served) -> bool {
        match session {
            Served::Lane(scope) => {
                self.is_for_lanes()
                    && (scope.submitter == Submitter::Session || !matches!(self, ToolFn::OnWork(_)))
            }
            Served::Owner(owner) => owner.taking.is_some() || !self.needs_a_unit(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SessionTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub call: ToolFn,
}

#[derive(Debug, Clone, Copy)]
pub struct Checkout<'a> {
    pub root: &'a Path,
    pub gh: &'a lane::Gh,
    pub state_dir: &'a Path,
}

#[derive(Debug, Clone, Copy)]
pub struct ToolScope<'a> {
    pub unit: &'a Unit,
    pub attempt: u32,
    pub submitter: Submitter,
    pub session: &'a str,
    pub workspace: &'a Path,
    pub answers: &'a [tracker::Answer],
}

pub fn check_tools(tools: &[SessionTool]) -> Result<(), String> {
    for (n, tool) in tools.iter().enumerate() {
        let plain = !tool.name.is_empty()
            && tool.name.len() <= MAX_TOOL_NAME
            && tool
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !plain {
            return Err(format!(
                "the factory tool {:?} needs a name of 1 to {MAX_TOOL_NAME} ASCII letters, digits and underscores",
                tool.name
            ));
        }
        if harness_tools().any(|taken| taken == tool.name) {
            return Err(format!(
                "the factory tool {:?} has the name of a harness tool: rename it",
                tool.name
            ));
        }
        if tools[..n].iter().any(|earlier| earlier.name == tool.name) {
            return Err(format!(
                "two factory tools are named {:?}: rename one",
                tool.name
            ));
        }
        if tool.description.trim().is_empty() {
            return Err(format!(
                "the factory tool {:?} has no description: say in it when to use the tool, which is all a session has to find it by",
                tool.name
            ));
        }
    }
    Ok(())
}

impl Server<'_> {
    pub(super) fn factory_tools(&self) -> impl Iterator<Item = &SessionTool> {
        self.tools
            .iter()
            .filter(|tool| tool.call.is_offered_to(&self.session))
    }

    fn answers_to(&self, unit: UnitId) -> Result<Vec<tracker::Answer>, tracker::Error> {
        tracker::answers(self.store.sql()?, unit)
    }

    pub(super) fn factory_tool(&mut self, name: &str, arguments: &Value) -> Answer {
        let Some(tool) = self.tools.iter().find(|tool| tool.name == name) else {
            return Answer::refused(format!("no tool named {name:?}"));
        };
        let held = match tool.call {
            ToolFn::InOpenedSessions(_) => self.held_scope(),
            ToolFn::OnUnit(_) | ToolFn::OnWork(_) | ToolFn::Anywhere(_) => None,
        };
        let answered = match (tool.call, &self.session) {
            (ToolFn::OnUnit(call) | ToolFn::OnWork(call), _) => self.unit_scope().map_or_else(
                |text| Err(format!("{name} {text}")),
                |scope| {
                    let answers = self
                        .answers_to(scope.unit.id)
                        .map_err(|error| format!("cannot read this unit's answers: {error}"))?;
                    call(
                        &ToolScope {
                            unit: &scope.unit,
                            attempt: scope.attempt,
                            submitter: scope.submitter,
                            session: &scope.session,
                            workspace: &scope.workspace,
                            answers: &answers,
                        },
                        arguments,
                    )
                },
            ),
            (ToolFn::Anywhere(call) | ToolFn::InOpenedSessions(call), session) => call(
                &Checkout {
                    root: match (&held, session) {
                        (Some(scope), _) => &scope.workspace,
                        (None, Served::Lane(scope)) => &scope.workspace,
                        (None, Served::Owner(owner)) => &owner.scope.checkout,
                    },
                    gh: &self.gh,
                    state_dir: &self.state_dir,
                },
                arguments,
            ),
        };
        match answered {
            Ok(text) => Answer::ok(text),
            Err(text) => Answer::refused(text),
        }
    }
}

pub(super) fn factory_tool_json(tool: &SessionTool) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": tool.input_schema,
    })
}

#[cfg(test)]
mod tests {
    use lane::Submitter;
    use serde_json::{Value, json};

    use super::super::for_tests::{lane_session, owner_session};
    use super::{Checkout, MAX_TOOL_NAME, SessionTool, ToolFn, ToolScope, check_tools};

    fn nothing(_: &ToolScope<'_>, _: &Value) -> Result<String, String> {
        Ok(String::new())
    }

    fn named(name: &str) -> SessionTool {
        SessionTool {
            name: name.to_owned(),
            description: String::from("Use it in a test"),
            input_schema: json!({"type": "object"}),
            call: ToolFn::OnUnit(nothing),
        }
    }

    #[test]
    fn a_factory_tool_needs_a_plain_name_of_its_own() {
        assert_eq!(MAX_TOOL_NAME, 55);
        assert!(check_tools(&[named("written_functions"), named("lookup")]).is_ok());
        let refused = |tools: &[SessionTool]| check_tools(tools).unwrap_err();
        assert!(refused(&[named("submit")]).contains("name of a harness tool"));
        assert!(refused(&[named("a"), named("a")]).contains("two factory tools"));
        for bad in ["", "has space", "dash-ed", &"x".repeat(56)] {
            assert!(refused(&[named(bad)]).contains("ASCII letters"), "{bad}");
        }
    }

    #[test]
    fn a_factory_tool_with_a_blank_description_is_refused_by_name() {
        for blank in ["", " \n\t"] {
            let undescribed = SessionTool {
                description: blank.to_owned(),
                ..named("lookup")
            };
            let refused = check_tools(&[named("count"), undescribed]).unwrap_err();
            assert!(
                refused.contains("\"lookup\"") && refused.contains("when to use"),
                "{refused}"
            );
        }
    }

    #[test]
    fn each_kind_of_tool_is_offered_to_the_sessions_it_is_for() {
        let anywhere = |_: &Checkout<'_>, _: &Value| Ok(String::new());
        let kinds = [
            ToolFn::OnUnit(nothing),
            ToolFn::OnWork(nothing),
            ToolFn::Anywhere(anywhere),
            ToolFn::InOpenedSessions(anywhere),
        ];
        for (session, offered) in [
            (
                lane_session(Submitter::Session, Vec::new()),
                [true, true, true, false],
            ),
            (
                lane_session(Submitter::Review, Vec::new()),
                [true, false, true, false],
            ),
            (owner_session(true), [true; 4]),
            (owner_session(false), [false, false, true, true]),
        ] {
            assert_eq!(kinds.map(|kind| kind.is_offered_to(&session)), offered);
        }
    }
}
