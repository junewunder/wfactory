use std::path::Path;

use os::FoundProgram;

use super::{Finding, Here, Stands};

const APPS: [(&str, &[&str]); 5] = [
    ("Claude Code", &["claude"]),
    ("Codex", &["codex"]),
    ("Cursor", &["cursor-agent", "cursor"]),
    ("OpenCode", &["opencode"]),
    ("Gemini CLI", &["gemini"]),
];

pub(super) struct AgentApps;

impl Finding for AgentApps {
    fn about(&self) -> &'static str {
        "agent apps"
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        let is_here = |program: &&str| {
            os::find_program(Path::new(program), here.path.as_deref()) == FoundProgram::Runnable
        };
        let found: Vec<&str> = APPS
            .iter()
            .filter(|(_, programs)| programs.iter().any(&is_here))
            .map(|(app, _)| *app)
            .collect();
        vec![if found.is_empty() {
            let commands: Vec<&str> = APPS
                .iter()
                .flat_map(|(_, programs)| programs.iter().copied())
                .collect();
            Stands::unknown(format!(
                "none of {} is on the PATH, and an app without a command there cannot be seen from here",
                commands.join(", ")
            ))
        } else {
            Stands::working(format!("{} on the PATH", found.join(", ")))
        }]
    }
}
