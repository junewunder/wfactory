use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::super::asks::{self, Asks};
use super::super::hooks::HookFile;
use super::{AgentApp, App, Install, Shape, Variable};

const TOP: &str = "${workspaceFolder}/";

pub(super) struct Cursor;

impl AgentApp for Cursor {
    fn app(&self) -> App {
        App::Cursor
    }

    fn name(&self) -> &'static str {
        "Cursor"
    }

    fn settings(&self, _top: &Path) -> &'static str {
        ".cursor/mcp.json"
    }

    fn signs_of_use(&self) -> &'static [&'static str] {
        &[".cursor", ".cursorrules", ".cursorignore"]
    }

    fn a_persons_own_folders(&self, variable: Variable) -> Vec<PathBuf> {
        variable("HOME")
            .map(|home| home.join(".cursor"))
            .into_iter()
            .collect()
    }

    fn shapes(&self, install: &Install, _file: &Value) -> Vec<Shape> {
        let launcher = install.launcher_path();
        vec![Shape {
            servers: &["mcpServers"],
            entry: json!({
                "type": "stdio",
                "command": "sh",
                "args": [format!("{TOP}{}", launcher.display())],
            }),
        }]
    }

    fn as_in_mcp_json(&self, entry: &Value) -> Value {
        let mut entry = entry.clone();
        for arg in entry["args"].as_array_mut().into_iter().flatten() {
            if let Some(below) = arg.as_str().and_then(|arg| arg.strip_prefix(TOP)) {
                *arg = json!(below);
            }
        }
        entry
    }

    fn to_know(&self) -> &'static str {
        "Cursor's documentation names no limit on a tool call and no setting for one, and some of its users report 60 seconds: a call that waits longer is cut, such as run_check, which waits 540 seconds unless told otherwise and 1200 at most. The check goes on: call run_check again, with a wait_seconds below the limit"
    }

    fn hooks(&self, install: &Install) -> Option<HookFile> {
        Some(install.cursor_hooks())
    }

    fn to_know_of_its_hooks(&self) -> &'static str {
        "Cursor shows the person no line of a handler's, except beside a refusal, and gives the agent no text at a prompt or before a call: those are left out, and the log says so once a session. So no session there hears where an issue its prompt names stands. Cursor names an MCP tool without its server, as MCP:submit, so a handler that looks for mcp__wf__submit does not know the call"
    }

    fn tried_in_a_real_session(&self) -> bool {
        false
    }

    fn asks(&self) -> Asks {
        asks::CURSOR
    }
}
