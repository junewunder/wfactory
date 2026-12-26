use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::super::asks::{self, Asks};
use super::super::codex_entry::{longer_than_any_wait, passed_on};
use super::super::hooks::{GEMINI_SETTINGS, HookFile};
use super::{AgentApp, App, Install, Shape, Variable};

const LEFT_OUT_UNLESS_NAMED: [&str; 10] = [
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "KEY",
    "AUTH",
    "CREDENTIAL",
    "CREDS",
    "PRIVATE",
    "CERT",
];

pub(super) struct GeminiCli;

impl AgentApp for GeminiCli {
    fn app(&self) -> App {
        App::Gemini
    }

    fn name(&self) -> &'static str {
        "Gemini CLI"
    }

    fn settings(&self, _top: &Path) -> &'static str {
        GEMINI_SETTINGS
    }

    fn signs_of_use(&self) -> &'static [&'static str] {
        &[".gemini", "GEMINI.md", ".geminiignore"]
    }

    fn a_persons_own_folders(&self, variable: Variable) -> Vec<PathBuf> {
        ["HOME", "GEMINI_CLI_HOME"]
            .into_iter()
            .filter_map(variable)
            .map(|home| home.join(".gemini"))
            .collect()
    }

    fn shapes(&self, install: &Install, _file: &Value) -> Vec<Shape> {
        let named: Value = passed_on(&[])
            .into_iter()
            .filter(|name| LEFT_OUT_UNLESS_NAMED.iter().any(|part| name.contains(part)))
            .chain(install.job_variables.iter().map(String::as_str))
            .map(|name| (name.to_owned(), json!(format!("${name}"))))
            .collect();
        vec![Shape {
            servers: &["mcpServers"],
            entry: json!({
                "command": "sh",
                "args": [install.launcher_path()],
                "env": named,
                "timeout": longer_than_any_wait().as_secs() * 1000,
            }),
        }]
    }

    fn as_in_mcp_json(&self, entry: &Value) -> Value {
        entry.clone()
    }

    fn to_know(&self) -> &'static str {
        "Gemini CLI reads this file in a session started at the top of the checkout. The entry lets a call run longer than any of wf's tools waits"
    }

    fn hooks(&self, install: &Install) -> Option<HookFile> {
        Some(install.gemini_hooks())
    }

    fn to_know_of_its_hooks(&self) -> &'static str {
        "Gemini CLI gives the agent no text before a call: that is left out, and the log says so once a session"
    }

    fn tried_in_a_real_session(&self) -> bool {
        false
    }

    fn asks(&self) -> Asks {
        asks::GEMINI
    }
}
