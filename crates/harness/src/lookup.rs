use std::path::Path;
use std::process::Command;

use wf::{Checkout, SessionTool, ToolFn, Value, json};

pub fn rust_items() -> SessionTool {
    SessionTool {
        name: "rust_items".into(),
        description: "Find Rust declarations by exact name across the checkout, including tests and new files. Give a file or directory to narrow the search or omit name to outline that path. Includes line numbers and optional following lines.".into(),
        input_schema: json!({
            "type":"object",
            "properties":{
                "name":{"type":"string","pattern":"^[A-Za-z_][A-Za-z_0-9]*$"},
                "path":{"type":"string","description":"Repo-relative file or directory under crates, examples or xtask"},
                "after":{"type":"integer","minimum":0,"maximum":100,"default":0}
            },
            "additionalProperties":false
        }),
        call: ToolFn::Anywhere(|checkout, args| declarations(checkout.root,args)),
    }
}

fn declarations(root: &Path, args: &Value) -> Result<String, String> {
    let name = args
        .get("name")
        .map(|value| value.as_str().unwrap_or_default());
    let path = args
        .get("path")
        .map(|value| value.as_str().unwrap_or_default());
    if name.is_none() && path.is_none() {
        return Err("Give a Rust name or a source path to outline".into());
    }
    let after = match args.get("after") {
        None => 0,
        Some(n) => n
            .as_u64()
            .filter(|n| *n <= 100)
            .ok_or("Use after from 0 to 100")?,
    };
    let mut git = Command::new("git");
    git.current_dir(root).args([
        "grep",
        "--no-color",
        "--untracked",
        "-n",
        "-E",
        "-A",
        &after.to_string(),
        "-e",
    ]);
    let item = r"^[[:space:]]*(pub(\([^)]*\))? )?(async |unsafe |const )*(fn|struct|enum|trait|type|mod|union|const|static|macro_rules!) +";
    if let Some(name) = name {
        if name.is_empty()
            || name.starts_with(|c: char| c.is_ascii_digit())
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err("Give one Rust identifier such as take_issue".into());
        }
        git.arg(format!(
            r"({item}(r#)?{name}\b|^[[:space:]]*impl(<[^>]*>)? .*\b{name}\b)"
        ));
    } else {
        git.arg(format!(r"({item}|^[[:space:]]*impl[ <])"));
    }
    git.arg("--");
    if let Some(path) = path {
        let path = path.trim_end_matches('/');
        if !matches!(
            path.split('/').next(),
            Some("crates" | "examples" | "xtask")
        ) || path.split('/').any(|s| matches!(s, "" | "." | ".."))
            || !path
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-./".contains(c))
        {
            return Err(
                "Use a relative path under crates, examples or xtask without wildcards or .."
                    .into(),
            );
        }
        if path.ends_with(".rs") {
            git.arg(path);
        } else {
            git.arg(format!(":(glob){path}/**/*.rs"));
        }
    } else {
        git.args(["crates/*.rs", "examples/*.rs", "xtask/*.rs"]);
    }
    let output = git.output().map_err(|err| err.to_string())?;
    match output.status.code() {
        Some(0) => Ok(limited(&String::from_utf8_lossy(&output.stdout))),
        Some(1) => Ok("No matching declaration. Check the spelling or widen the path.".into()),
        _ => Err(String::from_utf8_lossy(&output.stderr).into_owned()),
    }
}

fn limited(text: &str) -> String {
    const LIMIT: usize = 12000;
    match text.char_indices().nth(LIMIT) {
        Some((end, _)) => format!(
            "{}\n… Narrow the search for the remaining matches.",
            &text[..end]
        ),
        None => text.to_owned(),
    }
}

pub fn decisions() -> SessionTool {
    SessionTool {
        name: "decisions".into(),
        description: "Find the reasons for a design choice in docs/decisions.md. Returns whole entries containing the phrase, ignoring case. Omit query to list headings.".into(),
        input_schema: json!({"type":"object","properties":{"query":{"type":"string"}},"additionalProperties":false}),
        call: ToolFn::Anywhere(find_decisions),
    }
}

fn find_decisions(checkout: &Checkout<'_>, args: &Value) -> Result<String, String> {
    let query = args["query"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let text = std::fs::read_to_string(checkout.root.join("docs/decisions.md"))
        .map_err(|err| err.to_string())?;
    let entries = text
        .split("\n## ")
        .skip(1)
        .filter(|entry| entry.to_lowercase().contains(&query))
        .map(|entry| {
            let found = if query.is_empty() {
                entry.lines().next().unwrap_or_default()
            } else {
                entry.trim_end()
            };
            format!("## {found}")
        })
        .collect::<Vec<_>>();
    if entries.is_empty() {
        return Ok("No matching decision. Omit query to list headings.".into());
    }
    let mut answer = String::new();
    for entry in entries {
        if answer.len() + entry.len() > 12000 {
            answer.push_str("More decisions match. Narrow the query.");
            break;
        }
        answer.push_str(&entry);
        answer.push_str("\n\n");
    }
    Ok(answer)
}

pub fn changes() -> SessionTool {
    SessionTool {
        name: "changes".into(),
        description: "Show branch and working tree status, the last five commits, and diff stats for the branch since origin/main and for uncommitted edits. Uses local refs only.".into(),
        input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
        call: ToolFn::Anywhere(|checkout,_| change_summary(checkout.root)),
    }
}

fn change_summary(root: &Path) -> Result<String, String> {
    let mut report = String::new();
    for args in [
        &["status", "--short", "--branch"][..],
        &["log", "--oneline", "-5"],
        &["diff", "--stat", "origin/main...HEAD"],
        &["diff", "--stat", "HEAD"],
    ] {
        let output = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .map_err(|e| e.to_string())?;
        let result = if output.status.success() {
            output.stdout
        } else {
            output.stderr
        };
        report.push_str(&format!(
            "git {}\n{}\n",
            args.join(" "),
            String::from_utf8_lossy(&result)
        ));
    }
    Ok(limited(&report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn outline_and_lookup_see_uncommitted_source() -> wf::anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(["init", "-q"])
                .status()?
                .success()
        );
        fs::create_dir_all(root.join("crates/demo/src"))?;
        let file = "crates/demo/src/lib.rs";
        fs::write(
            root.join(file),
            "pub struct Demo;\nimpl Demo {\n    pub(crate) fn work() {\n        todo_later();\n    }\n    fn worker() {}\n}\n",
        )?;
        let lookup = |args| declarations(root, &args).map_err(wf::anyhow::Error::msg);
        let found = lookup(json!({"name":"work","after":1}))?;
        assert!(found.contains("lib.rs:3:") && found.contains("todo_later()"));
        assert!(!found.contains("worker"));
        let outline = lookup(json!({"path":"crates/demo"}))?;
        assert!(outline.contains("impl Demo") && outline.contains("worker"));
        assert!(!outline.contains("todo_later()"));
        assert!(lookup(json!({"path":file,"name":"Demo"}))?.contains("struct Demo"));
        assert!(lookup(json!({"path":"crates/../private"})).is_err());
        assert!(lookup(json!({"name":".*"})).is_err());
        assert!(lookup(json!({"name":"work","after":101})).is_err());
        assert!(
            change_summary(root)
                .map_err(wf::anyhow::Error::msg)?
                .contains("?? crates/")
        );
        Ok(())
    }

    #[test]
    fn decisions_include_the_reason_for_a_matching_heading_or_body() -> wf::anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir(root.join("docs"))?;
        fs::write(
            root.join("docs/decisions.md"),
            "# Decisions\n\n## First\n\nBecause A.\n\n## Next\n\nBecause B.",
        )?;
        let find = |args| find_decisions(&Checkout { root }, &args).map_err(wf::anyhow::Error::msg);
        assert_eq!(find(json!({}))?.trim(), "## First\n\n## Next");
        assert_eq!(
            find(json!({"query":"because a"}))?.trim(),
            "## First\n\nBecause A."
        );
        assert!(find(json!({"query":"next"}))?.contains("Because B."));
        Ok(())
    }
}
