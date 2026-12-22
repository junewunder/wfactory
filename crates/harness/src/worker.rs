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

const WHOLE_SUITE_IN_THE_SHELL: [&str; 5] = [
    "Bash(cargo xtask check:*)",
    "Bash(cargo test)",
    "Bash(cargo test *--workspace*)",
    "Bash(cargo test *--all)",
    "Bash(cargo test *--all *)",
];

pub fn claude() -> ClaudeCode {
    let mut denied: Vec<String> = LEFT_TO_WF
        .iter()
        .map(|prefix| format!("Bash({prefix}:*)"))
        .collect();
    denied.extend(WHOLE_SUITE_IN_THE_SHELL.map(String::from));
    let settings = json!({ "permissions": { "allow": ["Bash"], "deny": denied } });
    ClaudeCode::new(CLAUDE_MODEL).settings(&settings.to_string())
}

#[cfg(test)]
mod tests {
    use wf::{SessionEnv, SessionStart, Worker, WorkerChoice};

    use super::*;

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

    fn rules(permission: &str) -> wf::anyhow::Result<Vec<String>> {
        let argv = command_line(WorkerChoice::default());
        let settings = argv
            .iter()
            .skip_while(|arg| *arg != "--settings")
            .nth(1)
            .ok_or_else(|| wf::anyhow::anyhow!("Pass --settings to work sessions: {argv:?}"))?;
        let settings: wf::Value = serde_json::from_str(settings)?;
        Ok(serde_json::from_value(
            settings["permissions"][permission].clone(),
        )?)
    }

    fn glob(pattern: &str, text: &str) -> bool {
        match pattern.split_once('*') {
            None => pattern == text,
            Some((head, rest)) => text.strip_prefix(head).is_some_and(|text| {
                (0..=text.len())
                    .filter_map(|at| text.get(at..))
                    .any(|tail| glob(rest, tail))
            }),
        }
    }

    fn matches(rule: &str, command: &str) -> wf::anyhow::Result<bool> {
        let pattern = rule
            .strip_prefix("Bash(")
            .and_then(|rest| rest.strip_suffix(')'))
            .ok_or_else(|| wf::anyhow::anyhow!("Write {rule} as Bash(<pattern>)"))?;
        Ok(match pattern.strip_suffix(":*") {
            Some(prefix) => command == prefix || glob(&format!("{prefix} *"), command),
            None => glob(pattern, command),
        })
    }

    #[test]
    fn a_work_session_may_run_any_shell_command_it_is_not_denied() -> wf::anyhow::Result<()> {
        assert_eq!(
            rules("allow")?,
            ["Bash"],
            "Allow Bash as a whole: a list of prefixes refuses every edit script, and the gate then runs on files without the edit"
        );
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
    fn writes_left_to_wf_and_whole_suite_runs_are_denied_and_nothing_near_them_is()
    -> wf::anyhow::Result<()> {
        let denied = rules("deny")?;
        for (command, is_denied) in [
            ("git push", true),
            ("git push origin HEAD", true),
            ("gh pr create", true),
            ("gh pr new", true),
            ("gh pr edit 12 --title new", true),
            ("gh pr merge 12", true),
            ("gh pr close 12", true),
            ("gh issue create", true),
            ("gh issue new", true),
            ("gh issue edit 3 --add-label bug", true),
            ("gh issue close 3", true),
            ("cargo xtask check", true),
            ("cargo test", true),
            ("cargo test --workspace", true),
            ("cargo test -q --workspace --no-fail-fast", true),
            ("cargo test --all", true),
            ("cargo test --all --lib", true),
            ("cargo test -q --all", true),
            ("git fetch", false),
            ("git log origin/main", false),
            ("gh pr view 12", false),
            ("gh issue list", false),
            ("cargo xtask machines", false),
            ("cargo fmt --all", false),
            ("cargo test -p lane --test check_runs", false),
            ("cargo test -p lane --all-targets", false),
            ("cargo test --all-features -p lane one_test", false),
        ] {
            let mut matched = false;
            for rule in &denied {
                matched |= matches(rule, command)?;
            }
            assert_eq!(matched, is_denied, "{command}");
        }
        Ok(())
    }
}
