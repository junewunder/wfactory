use repo_checks::{Evidence, Listing, Script};

use crate::commands::table;
use crate::output::Render;

fn from(evidence: &Evidence) -> String {
    format!("{}: {}", evidence.by, evidence.words.join(", "))
}

fn calls(script: &Script) -> String {
    if script.calls.is_empty() {
        return String::from("-");
    }
    let calls: Vec<String> = script
        .calls
        .iter()
        .map(|called| {
            if called.directory == script.directory {
                called.command.clone()
            } else {
                format!("{} in {}", called.command, called.directory)
            }
        })
        .collect();
    calls.join(", ")
}

fn row(script: &Script, said: String, from: String) -> [String; 6] {
    [
        script.command.clone(),
        script.directory.clone(),
        said,
        from,
        script.file.clone(),
        calls(script),
    ]
}

fn headed(said: &str, rows: impl Iterator<Item = [String; 6]>) -> String {
    let heads = ["COMMAND", "DIRECTORY", said, "FROM", "FILE", "CALLS"].map(String::from);
    table(&std::iter::once(heads).chain(rows).collect::<Vec<_>>())
}

impl Render for Listing {
    fn human(&self) -> String {
        let mut parts = Vec::new();
        if self.checks.is_empty() {
            parts.push(format!("No check is written down in {}.", self.top));
        } else {
            let rows = self.checks.iter().map(|check| {
                let from = check.from.as_ref().map_or(String::from("-"), from);
                row(&check.script, check.kind.to_string(), from)
            });
            parts.push(format!("Checks in {}:\n{}", self.top, headed("KIND", rows)));
        }
        if !self.not_checks.is_empty() {
            let rows = self
                .not_checks
                .iter()
                .map(|not| row(&not.script, not.does.to_string(), from(&not.from)));
            parts.push(format!("Not checks:\n{}", headed("DOES", rows)));
        }
        if !self.not_read.is_empty() {
            let lines: Vec<String> = self
                .not_read
                .iter()
                .map(|not| format!("{}: {}", not.file, not.error))
                .collect();
            parts.push(format!("Not read:\n{}", lines.join("\n")));
        }
        parts.join("\n\n")
    }
}
