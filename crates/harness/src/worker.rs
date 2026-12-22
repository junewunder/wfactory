use wf::{ClaudeCode, json};

use crate::CLAUDE_MODEL;

const LEFT_TO_WF: [&str; 10] = [
    "git push",
    "gh pr create",
    "gh pr new",
    "gh pr edit",
    "gh pr merge",
    "gh pr close",
    "gh issue create",
    "gh issue new",
    "gh issue edit",
    "gh issue close",
];

const ORDERED_BY_RULES: [&str; 5] = [
    "cargo fmt",
    "rustfmt",
    "cargo xtask machines",
    "git add",
    "git commit",
];

pub fn claude() -> ClaudeCode {
    let rule = |prefix| format!("Bash({prefix}:*)");
    let settings = json!({ "permissions": {
        "allow": ORDERED_BY_RULES.map(rule),
        "deny": LEFT_TO_WF.map(rule),
    } });
    ClaudeCode::new(CLAUDE_MODEL).settings(&settings.to_string())
}

#[cfg(test)]
mod tests {
    use wf::{SessionEnv, SessionStart, Worker, WorkerChoice};

    use super::*;
    use crate::RULES;

    fn command_line(choice: WorkerChoice) -> Vec<String> {
        claude().command(
            "Fix it.",
            &SessionEnv {
                submit_command: ["wf", "submit"].map(String::from).into(),
                may_run: Vec::new(),
                workspace: "/work".into(),
                tools_command: Some(["wf", "mcp"].map(String::from).into()),
                choice,
                session: SessionStart::Fresh { id: "s1".into() },
            },
        )
    }

    fn matches_one(prefixes: &[String], command: &str) -> bool {
        prefixes.iter().any(|prefix| {
            command
                .strip_prefix(prefix.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        })
    }

    fn prefixes(permission: &str) -> wf::anyhow::Result<Vec<String>> {
        let argv = command_line(WorkerChoice::default());
        let settings = argv
            .iter()
            .skip_while(|arg| *arg != "--settings")
            .nth(1)
            .ok_or_else(|| wf::anyhow::anyhow!("Pass --settings to work sessions: {argv:?}"))?;
        let settings: wf::Value = serde_json::from_str(settings)?;
        let rules: Vec<String> =
            serde_json::from_value(settings["permissions"][permission].clone())?;
        rules
            .iter()
            .map(|rule| {
                rule.strip_prefix("Bash(")
                    .and_then(|rest| rest.strip_suffix(":*)"))
                    .map(String::from)
                    .ok_or_else(|| wf::anyhow::anyhow!("Write {rule} as Bash(<prefix>:*)"))
            })
            .collect()
    }

    #[test]
    fn a_work_session_is_denied_every_command_left_to_wf() -> wf::anyhow::Result<()> {
        assert_eq!(prefixes("deny")?, LEFT_TO_WF);
        Ok(())
    }

    #[test]
    fn a_work_session_may_run_each_shell_command_the_rules_order_and_no_other()
    -> wf::anyhow::Result<()> {
        let allowed = prefixes("allow")?;
        let quoted: Vec<&str> = RULES.split('`').skip(1).step_by(2).collect();
        for command in &quoted {
            assert!(
                matches_one(&allowed, command),
                "RULES orders `{command}`, which a session is refused: add it to ORDERED_BY_RULES, or take it out of RULES"
            );
        }
        for prefix in &allowed {
            assert!(
                quoted
                    .iter()
                    .any(|command| matches_one(std::slice::from_ref(prefix), command)),
                "ORDERED_BY_RULES allows {prefix:?}, which RULES does not order in backticks: take it out, since issue text reaches a session that holds the owner's credentials"
            );
        }
        let unquoted: String = RULES.split('`').step_by(2).collect();
        for program in ["cargo ", "rustfmt", "git ", "gh "] {
            assert!(
                !unquoted.contains(program),
                "Put the command RULES names with {program:?} in backticks, so this test sees that a session may run it"
            );
        }
        for command in [
            "git",
            "git push",
            "git config user.name x",
            "gh api repos",
            "cargo xtask check",
            "cargo test --workspace",
            "python3 -c 'print(1)'",
            "sh -c 'git push'",
        ] {
            assert!(!matches_one(&allowed, command), "{command} is allowed");
        }
        Ok(())
    }

    #[test]
    fn a_work_session_runs_the_pinned_model() {
        let argv = command_line(WorkerChoice::default());
        assert!(
            argv.windows(2)
                .any(|pair| pair == ["--model", CLAUDE_MODEL]),
            "Build the worker with CLAUDE_MODEL: {argv:?}"
        );
    }

    #[test]
    fn a_reviewer_carries_no_settings() {
        let argv = command_line(WorkerChoice::default().read_only());
        assert!(!argv.iter().any(|arg| arg == "--settings"), "{argv:?}");
    }

    #[test]
    fn writes_match_a_denied_prefix_and_reads_match_none() -> wf::anyhow::Result<()> {
        let denied = prefixes("deny")?;
        for (command, is_denied) in [
            ("git push", true),
            ("git push origin HEAD", true),
            ("gh pr create", true),
            ("gh pr edit 12 --title new", true),
            ("gh pr merge 12", true),
            ("gh pr close 12", true),
            ("gh issue create", true),
            ("gh issue edit 3 --add-label bug", true),
            ("gh issue close 3", true),
            ("git fetch", false),
            ("git log origin/main", false),
            ("gh pr view 12", false),
            ("gh issue list", false),
        ] {
            assert_eq!(matches_one(&denied, command), is_denied, "{command}");
        }
        Ok(())
    }
}
