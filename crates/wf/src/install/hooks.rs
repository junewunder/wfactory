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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HooksFound {
    All,
    None,
    NothingAsks,
    NoLauncher,
    Differ,
}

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

    fn asks_on_the_path(&self, app: &str) -> Option<String> {
        self.is_on_the_path()
            .then(|| format!("{} hook {app}", self.name))
    }

    fn hook_line(&self, app: &str, by_its_launcher: String, if_it_fails: &str) -> String {
        match self.asks_on_the_path(app) {
            Some(asks) => format!("{asks} 2>/dev/null || {if_it_fails}"),
            None => format!("{by_its_launcher} || {if_it_fails}"),
        }
    }

    fn known_by(&self, app: &str, by_its_launcher: Vec<String>) -> Vec<String> {
        match self.asks_on_the_path(app) {
            Some(asks) => vec![asks],
            None => by_its_launcher,
        }
    }

    pub(super) fn claude_hook(&self) -> Value {
        let launched = format!("sh {} claude-code", self.claude_launcher());
        json!({
            "type": "command",
            "command": self.hook_line("claude-code", launched, ":"),
        })
    }

    pub(super) fn claude_hooks(&self) -> HookFile {
        HookFile {
            path: CLAUDE_SETTINGS,
            launchers: self.known_by(
                "claude-code",
                vec![
                    self.claude_launcher(),
                    self.claude_launcher_that_needs_the_variable(),
                ],
            ),
            listed: Listed::InGroups,
            hooks: CLAUDE_EVENTS
                .map(|event| (event, self.claude_hook()))
                .to_vec(),
        }
    }

    pub(crate) fn hooks_in(&self, top: &Path) -> HooksFound {
        let claude = self.claude_hooks();
        let asked = CLAUDE_EVENTS
            .iter()
            .filter(|event| claude.is_asked_at(event, top))
            .count();
        if self.is_on_the_path() {
            return match asked {
                0 => HooksFound::None,
                asked if asked == CLAUDE_EVENTS.len() => HooksFound::All,
                _ => HooksFound::Differ,
            };
        }
        let launcher = std::fs::read(top.join(self.hook_launcher_path())).ok();
        let as_written = launcher.as_deref() == Some(self.hook_launcher().as_bytes());
        match (asked, launcher) {
            (0, None) => HooksFound::None,
            (asked, Some(_)) if asked == CLAUDE_EVENTS.len() && as_written => HooksFound::All,
            (0, Some(_)) => HooksFound::NothingAsks,
            (_, None) => HooksFound::NoLauncher,
            _ => HooksFound::Differ,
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
        let command = match self.asks_on_the_path("codex") {
            Some(asks) => format!(
                "said=$({asks} 2>/dev/null) || said=; [ -n \"$said\" ] || said='{{}}'; printf '%s\\n' \"$said\""
            ),
            None => format!("sh {} codex || echo '{{}}'", self.launcher_found_by_git()),
        };
        json!({ "type": "command", "command": command })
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
            launchers: self.known_by("codex", vec![self.launcher_found_by_git()]),
            listed: Listed::InGroups,
            hooks: lane::CODEX_HOOK_EVENTS.map(hook_at).to_vec(),
        }
    }

    pub(super) fn gemini_hook(&self) -> Value {
        let launched = format!("sh {} gemini", self.launcher_found_by_git());
        json!({
            "type": "command",
            "command": self.hook_line("gemini", launched, "echo '{}'"),
        })
    }

    pub(super) fn gemini_hooks(&self) -> HookFile {
        HookFile {
            path: GEMINI_SETTINGS,
            launchers: self.known_by("gemini", vec![self.launcher_found_by_git()]),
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
        let launched = format!("{}cursor", self.launcher_from_the_top());
        json!({ "command": self.hook_line("cursor", launched, ":") })
    }

    pub(super) fn cursor_hooks(&self) -> HookFile {
        HookFile {
            path: CURSOR_HOOKS,
            launchers: self.known_by("cursor", vec![self.launcher_from_the_top()]),
            listed: Listed::Directly {
                version: CURSOR_FORMAT_VERSION,
            },
            hooks: CURSOR_EVENTS
                .map(|event| (event, self.cursor_hook()))
                .to_vec(),
        }
    }

    pub(crate) fn has_cursors_own_hooks(&self, top: &Path) -> bool {
        let known_by = self.cursor_hooks().launchers;
        std::fs::read_to_string(top.join(CURSOR_HOOKS))
            .is_ok_and(|text| known_by.iter().any(|known| text.contains(known)))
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
        self.put_once(listed, hook.clone(), own)
    }

    fn put_in_groups(&self, groups: &mut Vec<Value>, hook: &Value) -> Written {
        let own = groups
            .iter()
            .filter_map(|group| group["hooks"].as_array())
            .flatten()
            .filter(|hook| self.is_own(hook))
            .count();
        self.put_once(groups, json!({ "hooks": [hook] }), own)
    }

    fn put_once(&self, listed: &mut Vec<Value>, entry: Value, own: usize) -> Written {
        if own == 1 && listed.contains(&entry) {
            return Written::Unchanged;
        }
        self.take_own_out(listed);
        listed.push(entry);
        if own == 0 {
            Written::Added
        } else {
            Written::Updated
        }
    }

    fn take_own_out(&self, listed: &mut Vec<Value>) {
        listed.retain_mut(|held| match self.listed {
            Listed::Directly { .. } => !self.is_own(held),
            Listed::InGroups => {
                let Some(hooks) = held.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let before = hooks.len();
                hooks.retain(|hook| !self.is_own(hook));
                hooks.len() == before || !hooks.is_empty()
            }
        });
    }

    pub(super) fn without_these(&self, text: &str) -> Result<String, Unfit> {
        let form = Form::JsonWithComments;
        let Some(Value::Object(events)) = form.value_at(text, &["hooks"])? else {
            return Ok(text.to_owned());
        };
        let mut left = text.to_owned();
        for (event, held) in &events {
            let Value::Array(held) = held else {
                continue;
            };
            let mut others = held.clone();
            self.take_own_out(&mut others);
            let at = ["hooks", event.as_str()];
            if others.is_empty() && !held.is_empty() {
                left = form.without(&left, &at)?;
            } else if others != *held {
                left = form.with(&left, &at, &Value::Array(others))?;
            }
        }
        if left == text {
            return Ok(left);
        }
        if form.value_at(&left, &["hooks"])? == Some(json!({})) {
            left = form.without(&left, &["hooks"])?;
        }
        if let Listed::Directly { version } = self.listed
            && form.value(&left)? == json!({ "version": version })
        {
            left = form.without(&left, &["version"])?;
        }
        Ok(left)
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::json_in_place::Form;
    use crate::install::Install;

    #[test]
    fn hooks_taken_out_leave_those_of_another_tool_and_nothing_where_there_were_none() {
        let install = Install::new("toy", "harness/Cargo.toml", "toy").unwrap();
        let others =
            json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "other stop"}]}]}});
        for hooks in [
            install.claude_hooks(),
            install.codex_hooks(),
            install.gemini_hooks(),
            install.cursor_hooks(),
        ] {
            let (alone, _) = hooks.with_these("").unwrap();
            assert_eq!(hooks.without_these(&alone).unwrap().trim(), "{}");
            let beside = serde_json::to_string_pretty(&others).unwrap();
            let (both, _) = hooks.with_these(&beside).unwrap();
            let left = hooks.without_these(&both).unwrap();
            let mut left = Form::Json.value(&left).unwrap();
            if let Some(file) = left.as_object_mut() {
                file.shift_remove("version");
            }
            assert_eq!(left, others, "{}", hooks.path);
        }
    }

    #[test]
    fn a_hook_a_person_put_into_the_group_of_wfs_stays_in_it() {
        let install = Install::new("toy", "harness/Cargo.toml", "toy").unwrap();
        let hooks = install.claude_hooks();
        let mine = json!({"type": "command", "command": "mine"});
        let shared = json!({"hooks": {"Stop": [{"hooks": [install.claude_hook(), mine]}]}});
        let left = hooks.without_these(&shared.to_string()).unwrap();
        assert_eq!(
            Form::Json.value(&left).unwrap(),
            json!({"hooks": {"Stop": [{"hooks": [mine]}]}})
        );
    }
}
