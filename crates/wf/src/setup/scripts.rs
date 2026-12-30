use std::path::Path;

use repo_checks::StandaloneScript;
use serde::Serialize;

use crate::install::is_a_launcher_wf_wrote;

#[derive(Debug, Serialize)]
pub struct ToInspect {
    scripts_to_inspect: Vec<StandaloneScript>,
    scripts_to_inspect_not_shown: usize,
}

impl ToInspect {
    pub fn of(mut scripts: Vec<StandaloneScript>, top: &Path) -> ToInspect {
        scripts.retain(|script| {
            script.shebang.is_none()
                || !std::fs::read_to_string(top.join(&script.file))
                    .is_ok_and(|text| is_a_launcher_wf_wrote(&text))
        });
        ToInspect {
            scripts_to_inspect: scripts,
            scripts_to_inspect_not_shown: 0,
        }
    }

    pub fn at_most(mut self, limit: usize) -> ToInspect {
        self.scripts_to_inspect_not_shown = self.scripts_to_inspect.len().saturating_sub(limit);
        self.scripts_to_inspect.truncate(limit);
        self
    }

    pub fn not_shown(&self) -> usize {
        self.scripts_to_inspect_not_shown
    }

    pub fn human(&self) -> Option<String> {
        if self.scripts_to_inspect.is_empty() {
            return None;
        }
        let lines: Vec<String> = self.scripts_to_inspect.iter().map(line).collect();
        Some(format!(
            "Scripts to inspect, which no recipe found here runs. Nothing here says what they do or whether they are safe, so read one before you run it or give it a command, a tool or a job:\n{}",
            lines.join("\n")
        ))
    }
}

fn line(script: &StandaloneScript) -> String {
    let executable = script.executable.then(|| String::from("executable"));
    let shebang = script.shebang.as_ref();
    let entry_point = script.entry_point.as_ref();
    let signs: Vec<String> = [
        executable,
        shebang.map(|shebang| format!("starts with {shebang}")),
        entry_point.map(|entry| format!("entry point on line {}: {}", entry.line, entry.text)),
    ]
    .into_iter()
    .flatten()
    .collect();
    format!("{}: {}", script.file, signs.join(", "))
}
