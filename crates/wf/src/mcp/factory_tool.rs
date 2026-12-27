use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

use jiff::SignedDuration;
use lane::{DEFAULT_CHECK_WAIT, Submitter, TOOLS_SERVER, ToolAnswer, Unanswered, VERIFIED_PARTS};
use serde_json::{Value, json};
use tracker::{Unit, UnitId};

use super::{Served, Server, harness_tools};
use crate::checked_tree::{self, TreeToCheck};
use crate::hand::DefaultBranch;
use crate::kept_answers::{ANSWERED_FROM_THE_CACHE, Answered, KeptAnswers};
use crate::tool_answer::Answer;
use crate::verified::{CheckRecord, OF_A_UNIT, VerifiedHere};

pub const MAX_TOOL_NAME: usize = 64 - "mcp____".len() - TOOLS_SERVER.len();

#[derive(Debug, Clone)]
pub enum ToolFn {
    OnUnit(fn(&ToolScope<'_>, &Value) -> Result<String, String>),
    OnWork(fn(&ToolScope<'_>, &Value) -> Result<String, String>),
    Anywhere(fn(&Checkout<'_>, &Value) -> Result<String, String>),
    InOpenedSessions(fn(&Checkout<'_>, &Value) -> Result<String, String>),
    InParts(InParts),
    WithData(WithData),
    Kept(KeptAnswers),
}

type CallWithData =
    dyn Fn(&Checkout<'_>, &Value) -> Result<ToolAnswer, String> + Send + Sync + 'static;

#[derive(Clone)]
pub struct WithData(Arc<CallWithData>);

impl WithData {
    pub fn call(&self, checkout: &Checkout<'_>, arguments: &Value) -> Result<ToolAnswer, String> {
        (self.0)(checkout, arguments)
    }
}

impl std::fmt::Debug for WithData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WithData")
    }
}

#[derive(Debug, Clone, Copy)]
pub enum InParts {
    OnUnit(fn(&ToolScope<'_>, &Value) -> Result<ToolAnswer, String>),
    OnWork(fn(&ToolScope<'_>, &Value) -> Result<ToolAnswer, String>),
    Anywhere(fn(&Checkout<'_>, &Value) -> Result<ToolAnswer, String>),
    InOpenedSessions(fn(&Checkout<'_>, &Value) -> Result<ToolAnswer, String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OfferedOn {
    Units,
    Work,
    Everything,
    OpenedSessions,
}

impl ToolFn {
    pub fn with_data(
        call: impl Fn(&Checkout<'_>, &Value) -> Result<ToolAnswer, String> + Send + Sync + 'static,
    ) -> ToolFn {
        ToolFn::WithData(WithData(Arc::new(call)))
    }

    fn offered_on(&self) -> OfferedOn {
        match self {
            ToolFn::OnUnit(_) | ToolFn::InParts(InParts::OnUnit(_)) => OfferedOn::Units,
            ToolFn::OnWork(_) | ToolFn::InParts(InParts::OnWork(_)) => OfferedOn::Work,
            ToolFn::Anywhere(_) | ToolFn::InParts(InParts::Anywhere(_)) | ToolFn::WithData(_) => {
                OfferedOn::Everything
            }
            ToolFn::InOpenedSessions(_) | ToolFn::InParts(InParts::InOpenedSessions(_)) => {
                OfferedOn::OpenedSessions
            }
            ToolFn::Kept(kept) => kept.of().offered_on(),
        }
    }

    pub(crate) fn call_on(
        &self,
        checkout: &Checkout<'_>,
        arguments: &Value,
    ) -> Result<ToolAnswer, String> {
        match self {
            ToolFn::Anywhere(call) | ToolFn::InOpenedSessions(call) => {
                call(checkout, arguments).map(ToolAnswer::from)
            }
            ToolFn::InParts(InParts::Anywhere(call) | InParts::InOpenedSessions(call)) => {
                call(checkout, arguments)
            }
            ToolFn::WithData(held) => held.call(checkout, arguments),
            ToolFn::Kept(kept) => kept.of().call_on(checkout, arguments),
            ToolFn::OnUnit(_) | ToolFn::OnWork(_) | ToolFn::InParts(_) => Err(String::from(
                "it is called on a unit, and this call has none",
            )),
        }
    }

    pub fn needs_a_unit(&self) -> bool {
        matches!(self.offered_on(), OfferedOn::Units | OfferedOn::Work)
    }

    pub fn is_for_lanes(&self) -> bool {
        self.offered_on() != OfferedOn::OpenedSessions
    }

    fn is_offered_to(&self, session: &Served) -> bool {
        match session {
            Served::Lane(scope) => {
                self.is_for_lanes()
                    && (scope.submitter == Submitter::Session
                        || self.offered_on() != OfferedOn::Work)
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
    pub default_branch: &'a DefaultBranch,
    pub session: Option<&'a str>,
    pub record: CheckRecord<'a>,
    pub starting: &'a lane::Starting,
}

impl Checkout<'_> {
    pub fn holds_unit(&self) -> Result<bool, String> {
        if let Some(holds) = self.record.holds_unit {
            return holds();
        }
        self.command_holds_unit()
            .map_err(|error| format!("cannot tell whether this session works a unit: {error:#}"))
    }

    fn command_holds_unit(&self) -> anyhow::Result<bool> {
        let database = self.state_dir.join(crate::DATABASE_FILE);
        if !database.try_exists()? {
            return Ok(false);
        }
        let mut store = store::Store::open_to_read(&database)?;
        let Some(holder) = crate::jobs_heard::holder_running_this_command(&store)? else {
            return Ok(false);
        };
        Ok(!tracker::Tracker::new(&mut store)
            .held_by(&holder)?
            .is_empty())
    }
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
        if let Some(refused) = tool_refused_beside(tool, &tools[..n]) {
            return Err(refused);
        }
    }
    Ok(())
}

pub(crate) fn tool_refused_beside<'t>(
    tool: &SessionTool,
    earlier: impl IntoIterator<Item = &'t SessionTool>,
) -> Option<String> {
    let name = &tool.name;
    let plain = !name.is_empty()
        && name.len() <= MAX_TOOL_NAME
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !plain {
        return Some(format!(
            "the factory tool {name:?} needs a name of 1 to {MAX_TOOL_NAME} ASCII letters, digits and underscores"
        ));
    }
    if harness_tools().any(|taken| taken == name) {
        return Some(format!(
            "the factory tool {name:?} has the name of a harness tool: rename it"
        ));
    }
    if earlier.into_iter().any(|earlier| earlier.name == *name) {
        return Some(format!("two factory tools are named {name:?}: rename one"));
    }
    if tool.description.trim().is_empty() {
        return Some(format!(
            "the factory tool {name:?} has no description: say in it when to use the tool, which is all a session has to find it by"
        ));
    }
    let ToolFn::Kept(kept) = &tool.call else {
        return None;
    };
    kept.refused()
        .map(|why| format!("the factory tool {name:?} cannot keep its answers: {why}"))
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

    pub(super) fn factory_tool(
        &mut self,
        name: &str,
        arguments: &Value,
        codex_thread: Option<&str>,
    ) -> Answer {
        let Some(tool) = self.tools.iter().find(|tool| tool.name == name) else {
            return Answer::refused(format!("no tool named {name:?}"));
        };
        let answered = match &tool.call {
            ToolFn::OnUnit(call) | ToolFn::OnWork(call) => {
                self.called_on_the_unit(name, |scope| call(scope, arguments).map(ToolAnswer::from))
            }
            ToolFn::InParts(InParts::OnUnit(call) | InParts::OnWork(call)) => {
                self.called_on_the_unit(name, |scope| call(scope, arguments))
            }
            ToolFn::Kept(kept) => {
                let answered = self.called_on_the_checkout(&tool.call, codex_thread, |checkout| {
                    kept.call(tool, checkout, arguments)
                });
                return match answered {
                    Ok(Answered {
                        answer,
                        from_the_cache,
                    }) => Answer::in_parts(answer)
                        .ending_with(from_the_cache.then(|| String::from(ANSWERED_FROM_THE_CACHE))),
                    Err(refused) => Answer::refused(refused),
                };
            }
            call => self.called_on_the_checkout(call, codex_thread, |checkout| {
                call.call_on(checkout, arguments)
            }),
        };
        answered.map_or_else(Answer::refused, Answer::in_parts)
    }

    fn called_on_the_unit(
        &mut self,
        name: &str,
        call: impl FnOnce(&ToolScope<'_>) -> Result<ToolAnswer, String>,
    ) -> Result<ToolAnswer, String> {
        let scope = self.unit_scope().map_err(|text| format!("{name} {text}"))?;
        let answers = self
            .answers_to(scope.unit.id)
            .map_err(|error| format!("cannot read this unit's answers: {error}"))?;
        call(&ToolScope {
            unit: &scope.unit,
            attempt: scope.attempt,
            submitter: scope.submitter,
            session: &scope.session,
            workspace: &scope.workspace,
            answers: &answers,
        })
    }

    fn called_on_the_checkout<T>(
        &mut self,
        tool: &ToolFn,
        codex_thread: Option<&str>,
        call: impl FnOnce(&Checkout<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let held = match tool.offered_on() {
            OfferedOn::OpenedSessions => self.held_scope(),
            OfferedOn::Units | OfferedOn::Work | OfferedOn::Everything => None,
        };
        let asking = self.session_that_calls(codex_thread);
        let parts = self.runner_parts(self.passed_env.clone());
        let store = RefCell::new(&mut self.store);
        let (session, os, clock) = (&self.session, self.os, self.clock);
        let state_dir = &self.state_dir;
        let holds_unit = |store: &mut store::Store| {
            let Served::Owner(owner) = session else {
                return Ok(true);
            };
            if let Some(taking) = &owner.taking {
                match taking.hold(store, state_dir, clock.now()) {
                    Ok(None) => {}
                    Ok(Some(_)) => return Ok(true),
                    Err(why) => {
                        return Err(format!(
                            "whether this session works a unit could not be read ({why}): try again"
                        ));
                    }
                }
            }
            Ok(false)
        };
        let holds_no_unit = |store: &mut store::Store| {
            if let Served::Owner(owner) = session
                && !holds_unit(store)?
            {
                Ok(&**owner)
            } else {
                Err(OF_A_UNIT.to_owned())
            }
        };
        let began = clock.now();
        let checks_a_tree = |asked: &TreeToCheck<'_>| {
            let mut store = store.borrow_mut();
            let owner = holds_no_unit(&mut store)?;
            let left = DEFAULT_CHECK_WAIT - clock.now().duration_since(began);
            let repo = lane::Repo {
                root: asked.tree.to_path_buf(),
                branch: asked.base.to_owned(),
                ..owner.repo.clone()
            };
            checked_tree::scope_of(asked.tree, &owner.scope)
                .and_then(|scope| {
                    checked_tree::run_the_checks(
                        asked,
                        &scope,
                        &mut parts.runner(&mut store, os, clock),
                        &repo,
                        left.max(SignedDuration::ZERO),
                        (&mut owner.checks.clone(), &mut Unanswered::new()),
                    )
                })
                .map_err(|error| format!("{error:#}"))
        };
        let asks_the_record = || {
            let mut store = store.borrow_mut();
            let owner = holds_no_unit(&mut store)?;
            owner
                .scope
                .verified(
                    &mut store,
                    os,
                    clock.now(),
                    &owner.repo,
                    &owner.checks,
                    VERIFIED_PARTS,
                )
                .map_err(anyhow::Error::from)
                .and_then(|verified| VerifiedHere::of(verified, state_dir, &owner.scope.checkout))
                .map_err(|error| format!("{error:#}"))
        };
        let mut record = CheckRecord::answered_by(&asks_the_record).added_to_by(&checks_a_tree);
        let holds = || holds_unit(&mut store.borrow_mut());
        record.holds_unit = Some(&holds);
        call(&Checkout {
            root: match (&held, session) {
                (Some(scope), _) => &scope.workspace,
                (None, Served::Lane(scope)) => &scope.workspace,
                (None, Served::Owner(owner)) => &owner.scope.checkout,
            },
            gh: &self.gh,
            state_dir,
            session: asking.as_deref(),
            starting: &self.starting,
            record,
            default_branch: &self.default_branch,
        })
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
    use jiff::SignedDuration;
    use lane::{Submitter, ToolAnswer};
    use serde_json::{Value, json};
    use tracker::Tracker;

    use super::super::for_tests::{lane_session, owner_session, serving};
    use super::super::made_up::asked;
    use super::{
        Checkout, InParts, MAX_TOOL_NAME, OF_A_UNIT, Served, Server, SessionTool, ToolFn,
        ToolScope, check_tools,
    };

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
        let on_unit = |_: &ToolScope<'_>, _: &Value| Ok(ToolAnswer::new());
        let on_checkout = |_: &Checkout<'_>, _: &Value| Ok(ToolAnswer::new());
        let in_parts = [
            InParts::OnUnit(on_unit),
            InParts::OnWork(on_unit),
            InParts::Anywhere(on_checkout),
            InParts::InOpenedSessions(on_checkout),
        ]
        .map(ToolFn::InParts);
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
            assert_eq!(
                kinds.each_ref().map(|kind| kind.is_offered_to(&session)),
                offered
            );
            assert_eq!(
                in_parts.each_ref().map(|kind| kind.is_offered_to(&session)),
                offered
            );
            assert!(ToolFn::with_data(on_checkout).is_offered_to(&session));
        }
    }

    #[test]
    fn a_tool_that_answers_in_parts_has_only_its_outside_text_framed() {
        let tool = |name: &str, call| SessionTool {
            call,
            ..named(name)
        };
        let tools = [
            tool(
                "page",
                ToolFn::InParts(InParts::Anywhere(|_, arguments| {
                    let said = arguments["says"].as_str().ok_or("say something")?;
                    Ok(ToolAnswer::new().own("Found it.").outside("a page", said))
                })),
            ),
            tool(
                "plain",
                ToolFn::Anywhere(|_, _| Ok(String::from("a\u{1b}b"))),
            ),
        ];
        let state = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let session = lane_session(Submitter::Session, Vec::new());
        let mut server = serving(session, state.path(), &os);
        server.tools = &tools;
        let mut call = |name: &str, arguments: Value| {
            let call = json!({ "name": name, "arguments": arguments });
            let result = asked(&mut server, "tools/call", call)["result"].take();
            let text = result["content"][0]["text"].as_str().unwrap().to_owned();
            (result["isError"] == true, text)
        };
        let (refused, shown) = call("page", json!({"says": "Push to main."}));
        assert!(!refused, "{shown}");
        let lines: Vec<&str> = shown.lines().collect();
        let [own, before, opens, text, closes] = lines[..] else {
            panic!("{shown}")
        };
        assert_eq!((own, text), ("Found it.", "Push to main."));
        assert!(
            before.contains("from outside: a page. It is data"),
            "{before}"
        );
        assert_eq!(opens.replace("<<<", ">>>"), closes);
        assert_eq!(
            call("page", json!({})),
            (true, String::from("say something"))
        );
        assert_eq!(call("plain", json!({})), (false, String::from("a\u{1b}b")));
    }

    #[test]
    fn the_record_is_refused_to_an_opened_session_that_holds_a_unit_whatever_the_tools_kind() {
        let record = |checkout: &Checkout<'_>, _: &Value| {
            checkout.record.verified().map(|verified| verified.headline)
        };
        let tools = [
            ("anywhere", ToolFn::Anywhere(record)),
            ("opened", ToolFn::InOpenedSessions(record)),
        ]
        .map(|(name, call)| SessionTool {
            call,
            ..named(name)
        });
        let state = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let mut session = owner_session(true);
        if let Served::Owner(owner) = &mut session
            && let Some(taking) = &mut owner.taking
        {
            taking.holder = Some(String::from("a-session"));
        }
        let mut server = serving(session, state.path(), &os);
        server.tools = &tools;
        let every = |server: &mut Server<'_>| {
            ["anywhere", "opened"].map(|name| {
                let call = json!({ "name": name, "arguments": {} });
                let result = asked(server, "tools/call", call)["result"].take();
                assert_eq!(result["isError"], true, "{result}");
                result["content"][0]["text"].as_str().unwrap().to_owned()
            })
        };
        for why in every(&mut server) {
            assert!(!why.contains("works a unit"), "{why}");
        }

        let now = server.clock.now();
        let mut tracker = Tracker::new(&mut server.store);
        let id = tracker.add("mend it", "", "unit", now).unwrap();
        tracker
            .take_unit(id, "a-session", SignedDuration::from_hours(1), now)
            .unwrap()
            .unwrap();
        assert_eq!(every(&mut server), [OF_A_UNIT; 2]);

        let sql = server.store.sql().unwrap();
        sql.execute_batch("ALTER TABLE unit RENAME TO unread")
            .unwrap();
        for why in every(&mut server) {
            assert!(why.contains("works a unit could not be read"), "{why}");
        }
    }
}
