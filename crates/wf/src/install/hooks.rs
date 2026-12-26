use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::json_in_place::{Form, Unfit};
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

pub(super) const CURSOR_HOOKS: &str = ".cursor/hooks.json";
const CURSOR_BEFORE_A_TOOL: &str = "preToolUse";
const CURSOR_EVENTS: [&str; 7] = [
    "sessionStart",
    "beforeSubmitPrompt",
    CURSOR_BEFORE_A_TOOL,
    "postToolUse",
    "postToolUseFailure",
    "stop",
    "sessionEnd",
];
const CURSOR_FORMAT_VERSION: u32 = 1;
pub(super) const GEMINI_SETTINGS: &str = ".gemini/settings.json";
const GEMINI_BEFORE_A_TOOL: &str = "BeforeTool";
const GEMINI_EVENTS: [&str; 6] = [
    "SessionStart",
    "BeforeAgent",
    GEMINI_BEFORE_A_TOOL,
    "AfterTool",
    "AfterAgent",
    "SessionEnd",
];

pub(super) struct HookFile {
    pub(super) path: &'static str,
    launchers: Vec<String>,
    listed: Listed,
    hooks: Vec<(&'static str, Value)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Listed {
    InGroups,
    Directly { version: u32 },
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
            "\"${{CLAUDE_PROJECT_DIR:-$(git rev-parse --show-toplevel)}}\"/{}",
            self.hook_launcher_path().display()
        )
    }

    fn claude_launcher_that_needs_the_variable(&self) -> String {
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
            launchers: vec![
                self.claude_launcher(),
                self.claude_launcher_that_needs_the_variable(),
            ],
            listed: Listed::InGroups,
            hooks: CLAUDE_EVENTS
                .map(|event| (event, self.claude_hook()))
                .to_vec(),
        }
    }

    fn launcher_found_by_git(&self) -> String {
        format!(
            "\"$(git rev-parse --show-toplevel)/{}\"",
            self.hook_launcher_path().display()
        )
    }

    pub(crate) fn apps_asked_before_a_tool(&self, top: &Path) -> Vec<App> {
        let that_copilot_can_run = HookFile {
            launchers: vec![self.claude_launcher()],
            ..self.claude_hooks()
        };
        [
            (App::ClaudeCode, self.claude_hooks(), BEFORE_A_TOOL),
            (App::Codex, self.codex_hooks(), BEFORE_A_TOOL),
            (App::Copilot, that_copilot_can_run, BEFORE_A_TOOL),
            (App::Cursor, self.cursor_hooks(), CURSOR_BEFORE_A_TOOL),
            (App::Gemini, self.gemini_hooks(), GEMINI_BEFORE_A_TOOL),
        ]
        .into_iter()
        .filter(|(_, file, event)| file.is_asked_at(event, top))
        .map(|(app, _, _)| app)
        .collect()
    }

    pub(super) fn codex_hook(&self) -> Value {
        json!({
            "type": "command",
            "command": format!("sh {} codex || echo '{{}}'", self.launcher_found_by_git()),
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
            launchers: vec![self.launcher_found_by_git()],
            listed: Listed::InGroups,
            hooks: lane::CODEX_HOOK_EVENTS.map(hook_at).to_vec(),
        }
    }

    pub(super) fn gemini_hook(&self) -> Value {
        json!({
            "type": "command",
            "command": format!("sh {} gemini || echo '{{}}'", self.launcher_found_by_git()),
        })
    }

    pub(super) fn gemini_hooks(&self) -> HookFile {
        HookFile {
            path: GEMINI_SETTINGS,
            launchers: vec![self.launcher_found_by_git()],
            listed: Listed::InGroups,
            hooks: GEMINI_EVENTS
                .map(|event| (event, self.gemini_hook()))
                .to_vec(),
        }
    }

    fn launcher_from_the_top(&self) -> String {
        format!("sh {} ", self.hook_launcher_path().display())
    }

    pub(super) fn cursor_hook(&self) -> Value {
        json!({ "command": format!("{}cursor || :", self.launcher_from_the_top()) })
    }

    pub(super) fn cursor_hooks(&self) -> HookFile {
        HookFile {
            path: CURSOR_HOOKS,
            launchers: vec![self.launcher_from_the_top()],
            listed: Listed::Directly {
                version: CURSOR_FORMAT_VERSION,
            },
            hooks: CURSOR_EVENTS
                .map(|event| (event, self.cursor_hook()))
                .to_vec(),
        }
    }

    pub(crate) fn has_cursors_own_hooks(&self, top: &Path) -> bool {
        std::fs::read_to_string(top.join(CURSOR_HOOKS))
            .is_ok_and(|text| text.contains(&self.launcher_from_the_top()))
    }
}

pub(crate) fn have_claude_ask(program: &str, top: &Path) -> anyhow::Result<()> {
    let asks = lane::shell_join(&[program, "hook", "claude-code"].map(String::from));
    let hook = json!({ "type": "command", "command": format!("{asks} || :") });
    HookFile {
        path: CLAUDE_SETTINGS,
        launchers: vec![asks],
        listed: Listed::InGroups,
        hooks: CLAUDE_EVENTS.map(|event| (event, hook.clone())).to_vec(),
    }
    .plan(top)?
    .write()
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
        Planned::json(path, all_told(&done), file)
    }

    pub(super) fn with_these(&self, text: &str) -> Result<(String, Written), Unfit> {
        let form = Form::JsonWithComments;
        let mut text = text.to_owned();
        let mut done = Vec::new();
        if let Listed::Directly { version } = self.listed
            && form.value_at(&text, &["version"])?.is_none()
        {
            text = form.with(&text, &["version"], &json!(version))?;
            done.push(Written::Added);
        }
        for (event, hook) in &self.hooks {
            let at = ["hooks", *event];
            let mut listed = match form.value_at(&text, &at)? {
                None => Vec::new(),
                Some(Value::Array(listed)) => listed,
                Some(_) => return Err(Unfit::NotAList { at: at.join(".") }),
            };
            let one = self.put_in(&mut listed, hook);
            if one != Written::Unchanged {
                text = form.with(&text, &at, &Value::Array(listed))?;
            }
            done.push(one);
        }
        Ok((text, all_told(&done)))
    }

    fn is_asked_at(&self, event: &str, top: &Path) -> bool {
        let text = std::fs::read_to_string(top.join(self.path)).unwrap_or_default();
        let Ok(Some(Value::Array(listed))) =
            Form::JsonWithComments.value_at(&text, &["hooks", event])
        else {
            return false;
        };
        match self.listed {
            Listed::Directly { .. } => listed.iter().any(|hook| self.is_own(hook)),
            Listed::InGroups => listed
                .iter()
                .filter_map(|group| group["hooks"].as_array())
                .flatten()
                .any(|hook| self.is_own(hook)),
        }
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
        hook["command"].as_str().is_some_and(|command| {
            self.launchers
                .iter()
                .any(|launcher| command.contains(launcher))
        })
    }

    fn put_in(&self, listed: &mut Vec<Value>, hook: &Value) -> Written {
        match self.listed {
            Listed::InGroups => self.put_in_groups(listed, hook),
            Listed::Directly { .. } => self.put_directly(listed, hook),
        }
    }

    fn put_directly(&self, listed: &mut Vec<Value>, hook: &Value) -> Written {
        let own = listed.iter().filter(|held| self.is_own(held)).count();
        if own == 1 && listed.contains(hook) {
            return Written::Unchanged;
        }
        listed.retain(|held| !self.is_own(held));
        listed.push(hook.clone());
        if own == 0 {
            Written::Added
        } else {
            Written::Updated
        }
    }

    fn put_in_groups(&self, groups: &mut Vec<Value>, hook: &Value) -> Written {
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

fn all_told(done: &[Written]) -> Written {
    if done.iter().all(|one| *one == Written::Unchanged) {
        Written::Unchanged
    } else if done.iter().all(|one| *one == Written::Added) {
        Written::Added
    } else {
        Written::Updated
    }
}
