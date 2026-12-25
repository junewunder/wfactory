use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::{HOOK_LAUNCHER, HOOK_LAUNCHER_MARK, Install, Planned, Written, read_json_object};
use crate::hook::App;

pub const CLAUDE_SETTINGS: &str = ".claude/settings.json";
pub const CODEX_HOOKS: &str = ".codex/hooks.json";
const BEFORE_A_TOOL: &str = "PreToolUse";
const CLAUDE_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    BEFORE_A_TOOL,
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "SessionEnd",
];

pub(super) struct HookFile {
    path: &'static str,
    launcher: String,
    hooks: Vec<(&'static str, Value)>,
}

impl Install {
    pub(super) fn hook_launcher_path(&self) -> PathBuf {
        Path::new(&self.manifest).with_file_name(HOOK_LAUNCHER)
    }

    pub(super) fn hook_launcher(&self) -> String {
        self.filled(include_str!("hook_launcher.sh"))
            .replace("@MARK@", HOOK_LAUNCHER_MARK)
            .replace("@TO_TOP@", &self.climb_from_launcher_to_top())
    }

    fn claude_launcher(&self) -> String {
        format!(
            "\"$CLAUDE_PROJECT_DIR\"/{}",
            self.hook_launcher_path().display()
        )
    }

    pub(super) fn claude_hook(&self) -> Value {
        json!({
            "type": "command",
            "command": format!("sh {} claude-code || :", self.claude_launcher()),
        })
    }

    pub(super) fn claude_hooks(&self) -> HookFile {
        HookFile {
            path: CLAUDE_SETTINGS,
            launcher: self.claude_launcher(),
            hooks: CLAUDE_EVENTS
                .map(|event| (event, self.claude_hook()))
                .to_vec(),
        }
    }

    pub(crate) fn apps_asked_before_a_tool(&self, top: &Path) -> Vec<App> {
        [
            (App::ClaudeCode, self.claude_hooks()),
            (App::Codex, self.codex_hooks()),
        ]
        .into_iter()
        .filter(|(_, file)| file.is_asked_before_a_tool(top))
        .map(|(app, _)| app)
        .collect()
    }

    fn codex_launcher(&self) -> String {
        format!(
            "\"$(git rev-parse --show-toplevel)/{}\"",
            self.hook_launcher_path().display()
        )
    }

    pub(super) fn codex_hook(&self) -> Value {
        json!({
            "type": "command",
            "command": format!("sh {} codex || echo '{{}}'", self.codex_launcher()),
        })
    }

    pub(super) fn codex_hooks(&self) -> HookFile {
        let hook_at = |(event, timeout): (_, Option<u64>)| {
            let mut hook = self.codex_hook();
            if let Some(timeout) = timeout {
                hook["timeout"] = json!(timeout);
            }
            (event, hook)
        };
        HookFile {
            path: CODEX_HOOKS,
            launcher: self.codex_launcher(),
            hooks: lane::CODEX_HOOK_EVENTS.map(hook_at).to_vec(),
        }
    }
}

impl HookFile {
    pub(super) fn plan(&self, top: &Path) -> anyhow::Result<Planned> {
        let path = top.join(self.path);
        let mut file = read_json_object(&path, "{\"hooks\": {}}")?;
        let events = file
            .entry("hooks")
            .or_insert_with(|| Value::Object(Map::new()));
        let Value::Object(events) = events else {
            anyhow::bail!(
                "{}'s hooks is not an object, so mcp --install leaves it: make it one",
                path.display()
            );
        };
        let mut done = Vec::new();
        for (event, hook) in &self.hooks {
            let groups = events
                .entry(*event)
                .or_insert_with(|| Value::Array(Vec::new()));
            let Value::Array(groups) = groups else {
                anyhow::bail!(
                    "{}'s hooks.{event} is not a list, so mcp --install leaves it: make it one",
                    path.display()
                );
            };
            done.push(self.put_in(groups, hook));
        }
        let done = if done.iter().all(|one| *one == Written::Unchanged) {
            Written::Unchanged
        } else if done.iter().all(|one| *one == Written::Added) {
            Written::Added
        } else {
            Written::Updated
        };
        Planned::json(path, done, file)
    }

    pub(super) fn is_asked_before_a_tool(&self, top: &Path) -> bool {
        let file = read_json_object(&top.join(self.path), "{}").unwrap_or_default();
        file.get("hooks")
            .and_then(|events| events.get(BEFORE_A_TOOL)?.as_array())
            .is_some_and(|groups| {
                groups
                    .iter()
                    .filter_map(|group| group["hooks"].as_array())
                    .flatten()
                    .any(|hook| self.is_own(hook))
            })
    }

    pub(super) fn are_all_there_are_in(&self, top: &Path) -> bool {
        let file = read_json_object(&top.join(self.path), "{}").unwrap_or_default();
        file.get("hooks")
            .and_then(Value::as_object)
            .is_some_and(|events| {
                events
                    .values()
                    .filter_map(Value::as_array)
                    .flatten()
                    .filter_map(|group| group["hooks"].as_array())
                    .flatten()
                    .all(|hook| self.is_own(hook))
            })
    }

    fn is_own(&self, hook: &Value) -> bool {
        hook["command"]
            .as_str()
            .is_some_and(|command| command.contains(&self.launcher))
    }

    fn put_in(&self, groups: &mut Vec<Value>, hook: &Value) -> Written {
        let group = json!({ "hooks": [hook] });
        let own = groups
            .iter()
            .filter_map(|group| group["hooks"].as_array())
            .flatten()
            .filter(|hook| self.is_own(hook))
            .count();
        if own == 1 && groups.contains(&group) {
            return Written::Unchanged;
        }
        groups.retain_mut(|group| {
            let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let before = hooks.len();
            hooks.retain(|hook| !self.is_own(hook));
            hooks.len() == before || !hooks.is_empty()
        });
        groups.push(group);
        if own == 0 {
            Written::Added
        } else {
            Written::Updated
        }
    }
}
