use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::super::codex_entry::longer_than_any_wait;
use super::{AgentApp, App, Install, Variable};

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

    fn servers(&self) -> &'static [&'static str] {
        &["mcp", "servers"]
    }

    fn entry(&self, install: &Install) -> Value {
        let start = install.mcp_entry();
        let command: Vec<&Value> = std::iter::once(&start["command"])
            .chain(start["args"].as_array().into_iter().flatten())
            .collect();
        json!({
            "type": "local",
            "command": command,
            "protocol": "legacy",
            "timeout": { "execution": longer_than_any_wait().as_secs() * 1000 },
        })
    }

    fn as_in_mcp_json(&self, entry: &Value) -> Value {
        let words = entry["command"].as_array().map(Vec::as_slice);
        match words.and_then(<[Value]>::split_first) {
            Some((command, args)) => json!({ "command": command, "args": args }),
            None => json!({}),
        }
    }

    fn to_know(&self) -> &'static str {
        "OpenCode 2 reads this form, with the server under mcp.servers; OpenCode 1 does not. The entry lets a call run longer than any of wf's tools waits"
    }

    fn tried_in_a_real_session(&self) -> bool {
        false
    }
}
