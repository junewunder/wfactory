use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::super::asks::{self, Asks};
use super::super::codex_entry::longer_than_any_wait;
use super::super::hooks::HookFile;
use super::{AgentApp, App, Install, MCP_SERVER, Shape, Variable};

const WITH_COMMENTS: &str = "opencode.jsonc";

pub(super) struct OpenCode;

impl AgentApp for OpenCode {
    fn app(&self) -> App {
        App::OpenCode
    }

    fn name(&self) -> &'static str {
        "OpenCode"
    }

    fn settings(&self, top: &Path) -> &'static str {
        if top.join(WITH_COMMENTS).exists() {
            WITH_COMMENTS
        } else {
            "opencode.json"
        }
    }

    fn signs_of_use(&self) -> &'static [&'static str] {
        &["opencode.json", WITH_COMMENTS, ".opencode"]
    }

    fn a_persons_own_folders(&self, variable: Variable) -> Vec<PathBuf> {
        let home = variable("HOME");
        let of_home = |folder: &str| home.as_ref().map(|home| home.join(folder));
        let config = variable("XDG_CONFIG_HOME").or_else(|| of_home(".config"));
        [
            config.map(|config| config.join("opencode")),
            of_home(".opencode"),
            variable("OPENCODE_CONFIG_DIR"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn shapes(&self, install: &Install, file: &Value) -> Vec<Shape> {
        let mcp = &file["mcp"];
        let servers = mcp.get("servers").filter(|held| !is_a_server(held));
        let holds_wf = |held: &Value| held.get(MCP_SERVER).is_some();
        let (first, second) = (holds_wf(mcp), servers.is_some_and(holds_wf));
        let neither = !first && !second;
        [
            (first || neither && servers.is_none()).then(|| in_either_version(install)),
            (second || neither && servers.is_some()).then(|| in_version_2(install)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn as_in_mcp_json(&self, entry: &Value) -> Value {
        let words = entry["command"].as_array().map(Vec::as_slice);
        match words.and_then(<[Value]>::split_first) {
            Some((command, args)) => json!({ "command": command, "args": args }),
            None => json!({}),
        }
    }

    fn to_know(&self) -> &'static str {
        "By its published source, every OpenCode 1 and OpenCode 2 read a server directly under mcp, where this one goes. Only in a file that already has mcp.servers does it go there, which OpenCode 1 reads from 1.19 on. The entry lets a call run longer than any of wf's tools waits"
    }

    fn hooks(&self, _install: &Install) -> Option<HookFile> {
        None
    }

    fn to_know_of_its_hooks(&self) -> &'static str {
        ""
    }

    fn tried_in_a_real_session(&self) -> bool {
        false
    }

    fn asks(&self) -> Asks {
        asks::OPENCODE
    }
}

fn is_a_server(held: &Value) -> bool {
    ["type", "enabled"]
        .iter()
        .any(|key| held.get(key).is_some_and(|value| !value.is_object()))
}

fn in_either_version(install: &Install) -> Shape {
    Shape {
        servers: &["mcp"],
        entry: json!({
            "type": "local",
            "command": start(install),
            "timeout": longest_call_in_ms(),
        }),
    }
}

fn in_version_2(install: &Install) -> Shape {
    Shape {
        servers: &["mcp", "servers"],
        entry: json!({
            "type": "local",
            "command": start(install),
            "protocol": "legacy",
            "timeout": { "execution": longest_call_in_ms() },
        }),
    }
}

fn start(install: &Install) -> Vec<Value> {
    let start = install.mcp_entry();
    std::iter::once(&start["command"])
        .chain(start["args"].as_array().into_iter().flatten())
        .cloned()
        .collect()
}

fn longest_call_in_ms() -> i64 {
    longer_than_any_wait().as_secs() * 1000
}
