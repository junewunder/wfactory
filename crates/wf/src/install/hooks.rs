use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value, json};

use super::{HOOK_LAUNCHER, HOOK_LAUNCHER_MARK, Install, Planned, Written, read_json_object};

pub const CLAUDE_SETTINGS: &str = ".claude/settings.json";
const CLAUDE_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "SessionEnd",
];

impl Install {
    pub(super) fn hook_launcher_path(&self) -> PathBuf {
        Path::new(&self.manifest).with_file_name(HOOK_LAUNCHER)
    }

    pub(super) fn hook_launcher(&self) -> String {
        let to_top: String = self
            .hook_launcher_path()
            .parent()
            .into_iter()
            .flat_map(Path::components)
            .filter(|part| matches!(part, Component::Normal(_)))
            .map(|_| "/..")
            .collect();
        format!(
            "#!/bin/sh\n\
             {HOOK_LAUNCHER_MARK} {}\n\
             # Answers an agent app's hook with a build that is there and never builds one: in a lane's\n\
             # session the run's own program, else this checkout's release build, else the main\n\
             # checkout's, else a run's copy, passing over any from before the hook command. Whatever\n\
             # fails, it prints nothing and exits 0, since an app takes an exit status of 2 as a refusal.\n\
             exec 2>/dev/null\n\
             app=$1\n\
             answers() {{\n  \
             said=$(\"$1\" hook \"$app\") || return 1\n  \
             [ -z \"$said\" ] || printf '%s\\n' \"$said\"\n\
             }}\n\
             cd \"$(dirname \"$0\"){to_top}\" || exit 0\n\
             if [ -n \"$WF_SUBMIT\" ]; then\n  \
             answers \"$(eval \"set -- $WF_SUBMIT\" && printf '%s' \"$1\")\"\n\
             else\n\
             {}  \
             answers \"$built\" && break\n\
             done\n\
             fi\n\
             cat >/dev/null\n\
             exit 0\n",
            self.name,
            self.for_each_build(),
        )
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

    pub(super) fn plan_hook_settings(&self, top: &Path) -> anyhow::Result<Planned> {
        let path = top.join(CLAUDE_SETTINGS);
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
        for event in CLAUDE_EVENTS {
            let groups = events
                .entry(event)
                .or_insert_with(|| Value::Array(Vec::new()));
            let Value::Array(groups) = groups else {
                anyhow::bail!(
                    "{}'s hooks.{event} is not a list, so mcp --install leaves it: make it one",
                    path.display()
                );
            };
            done.push(self.put_hook_in(groups));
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

    fn put_hook_in(&self, groups: &mut Vec<Value>) -> Written {
        let group = json!({ "hooks": [self.claude_hook()] });
        let launcher = self.claude_launcher();
        let is_own = |hook: &Value| {
            hook["command"]
                .as_str()
                .is_some_and(|command| command.contains(&launcher))
        };
        let own = groups
            .iter()
            .filter_map(|group| group["hooks"].as_array())
            .flatten()
            .filter(|hook| is_own(hook))
            .count();
        if own == 1 && groups.contains(&group) {
            return Written::Unchanged;
        }
        groups.retain_mut(|group| {
            let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let before = hooks.len();
            hooks.retain(|hook| !is_own(hook));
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
