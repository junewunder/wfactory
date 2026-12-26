use lane::{DEV_SERVER_TOOL, DevServer, DevServers, HeldPort, SESSION_ACTOR, Submitter};
use serde::Deserialize;
use serde_json::{Value, json};

use super::harness_tool::{Beside, HarnessTool, Place};
use super::{Served, Server};
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: DEV_SERVER_TOOL,
    says: "Start, show or stop a dev server of this checkout by its name.",
    lanes_sessions: true,
    owners_sessions: |owners| owners.has_dev_servers,
    waits: true,
    beside: Beside::CallsThatWait,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| {
        let may_start = match &server.session {
            Served::Lane(scope) => scope.submitter == Submitter::Session,
            Served::Owner(_) => true,
        };
        (may_start && !server.dev_servers.is_empty()).then(|| dev_server_tool(server.dev_servers))
    },
    call: |server, arguments| server.dev_server(arguments),
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Start,
    Show,
    Stop,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DevServerArgs {
    action: Action,
    name: String,
    #[serde(default)]
    replace_held_port: bool,
}

fn names(servers: &[DevServer]) -> Vec<&str> {
    servers.iter().map(DevServer::name).collect()
}

impl Server<'_> {
    fn dev_server(&mut self, arguments: Value) -> Answer {
        let args: DevServerArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return Answer::refused(format!(
                    "{DEV_SERVER_TOOL} takes action (start, show or stop) and name, one of {}, and for start also replace_held_port: {error}",
                    names(self.dev_servers).join(", ")
                ));
            }
        };
        let held_port = if args.replace_held_port {
            HeldPort::Replace
        } else {
            HeldPort::Refuse
        };
        let held = self.held_scope();
        let checkout = match (&held, &self.session) {
            (Some(scope), _) => &scope.workspace,
            (None, Served::Lane(scope)) => &scope.workspace,
            (None, Served::Owner(owner)) => &owner.scope.checkout,
        };
        let mut servers = DevServers {
            named: self.dev_servers,
            checkout,
            store: &mut self.store,
            os: self.os,
            clock: self.clock,
            state_dir: &self.state_dir,
            env: &self.passed_env,
            stop_timeout: self.stop_timeout,
            actor: SESSION_ACTOR,
        };
        let answered = match args.action {
            Action::Start => servers
                .start(&args.name, held_port)
                .map(|started| (started.may_be_used(), started.in_words())),
            Action::Show => servers.show(&args.name).map(|now| (true, now.in_words())),
            Action::Stop => servers
                .stop(&args.name)
                .map(|stopped| (stopped.now.has_ended(), stopped.in_words())),
        };
        match answered {
            Ok((true, text)) => Answer::ok(text),
            Ok((false, text)) => Answer::refused(text),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}

fn dev_server_tool(servers: &[DevServer]) -> Value {
    let listed: Vec<String> = servers
        .iter()
        .map(|server| {
            let command = lane::shell_join(server.command());
            let readiness = match server.readiness() {
                Some((when, limit)) => {
                    format!("ready when {}, within {limit:#}", when.in_words())
                }
                None => String::from("start cannot tell when it is ready"),
            };
            let ports: Vec<String> = server
                .ports()
                .map(|(env, from)| format!("{env} from {} to {}", from.start(), from.end()))
                .collect();
            let given = match ports.as_slice() {
                [] => String::new(),
                ports => format!(", given {}", ports.join(" and ")),
            };
            format!("{}: `{command}`{given}, {readiness}", server.name())
        })
        .collect();
    json!({
        "name": DEV_SERVER_TOOL,
        "description": format!(
            "Start, show or stop a dev server of this checkout by its name. Use it instead of starting one in the background or killing processes by name. A checkout has at most one of each: start answers with the one that already runs, whichever session started it. start waits until the server is ready and says how long that took, or answers with the end of its log when it ended or is not ready in time, so do not sleep or search the log yourself. It has no time limit and runs on when this session ends, so stop it when nobody needs it. A server given a port gets one that this checkout keeps: read the address in the answer of start or show, and never assume one. show says whether it runs, since when, whether it has been ready since it started, where its log is and how the log ends. stop ends it with every process it started, and leaves the servers of other checkouts. Servers: {}.",
            listed.join("; ")
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["start", "show", "stop"]},
                "name": {"type": "string", "enum": names(servers), "description": "Which dev server"},
                "replace_held_port": {"type": "boolean", "description": "For start, when it was refused because another program holds the port kept here: give the server a new one. Leave false unless the port may change, since an open browser tab points at the old one"}
            },
            "required": ["action", "name"],
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
mod tests {
    use lane::Submitter;
    use serde_json::json;

    use super::super::for_tests::{every_job_runs, lane_session, owner_session, serving};

    #[test]
    fn the_tool_is_offered_to_a_session_that_works_and_only_when_a_dev_server_is_named() {
        let os = every_job_runs();
        for (session, offered) in [
            (lane_session(Submitter::Session, Vec::new()), true),
            (owner_session(false), true),
            (owner_session(true), true),
            (lane_session(Submitter::Review, Vec::new()), false),
        ] {
            let state = tempfile::tempdir().unwrap();
            let mut server = serving(session, state.path(), &os);
            let tool = (super::TOOL.offer)(&server);
            assert_eq!(tool.is_some(), offered);
            if let Some(tool) = tool {
                assert_eq!(
                    tool["inputSchema"]["properties"]["name"]["enum"],
                    json!(["web"])
                );
            }
            server.dev_servers = &[];
            assert!((super::TOOL.offer)(&server).is_none());
        }
    }
}
