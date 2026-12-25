use std::path::Path;

use wf::{ClaudeCode, Factory, Script, SessionEnv, Transcript, Worker, json};

use crate::effort::Efforts;
use crate::{CLAUDE_MODEL, on_edit};

const ALLOWED_AS_A_WHOLE: [&str; 4] = ["Bash", "WebFetch", "WebSearch", "Workflow"];

const PUSHES: [&str; 3] = [
    "Bash(git push:*)",
    "Bash(git -* push)",
    "Bash(git -* push *)",
];

const PULL_REQUEST_WRITES: [&str; 13] = [
    "create",
    "new",
    "edit",
    "merge",
    "close",
    "reopen",
    "comment",
    "review",
    "ready",
    "revert",
    "update-branch",
    "lock",
    "unlock",
];

const ISSUE_WRITES: [&str; 13] = [
    "create", "new", "edit", "close", "reopen", "comment", "delete", "develop", "transfer", "pin",
    "unpin", "lock", "unlock",
];

const WHOLE_SUITE_IN_THE_SHELL: [&str; 7] = [
    "Bash(cargo xtask check:*)",
    "Bash(cargo --locked xtask check:*)",
    "Bash(cargo test)",
    "Bash(cargo test --locked)",
    "Bash(cargo test *--workspace*)",
    "Bash(cargo test *--all)",
    "Bash(cargo test *--all *)",
];

const SHELL_OUTPUT_SHOWN_WHOLE_UP_TO_CHARS: u32 = 64_000;

const NEVER_HIDDEN: &[&str] = &[
    lane::SUBMIT_TOOL,
    lane::TAKE_TOOL,
    lane::NEEDED_CHECKS_TOOL,
    lane::VERIFIED_TOOL,
    lane::HAND_OVER_TOOL,
];

pub fn hideable_tools() -> impl Iterator<Item = &'static str> {
    wf::harness_tools().filter(|tool| !NEVER_HIDDEN.contains(tool))
}

pub fn name_without(tool: &str) -> String {
    format!("claude-without-{tool}")
}

pub fn without(tool: &str, mut worker: ClaudeCode) -> ClaudeCode {
    worker
        .extra_args
        .extend(["--disallowedTools".to_owned(), lane::served_name(tool)]);
    worker
}

pub fn register(factory: Factory) -> Factory {
    register_each(factory, claude(), without)
}

pub fn register_stand_in(factory: Factory, program: String) -> Factory {
    let stand_in = StandIn(Script {
        command: vec![program],
    });
    register_each(factory, stand_in, |_, stand_in| stand_in)
}

#[derive(Debug, Clone)]
struct StandIn(Script);

impl Worker for StandIn {
    fn accepts_legacy_step(&self, command: Option<&[String]>, finished: bool) -> bool {
        self.0.accepts_legacy_step(command, finished)
    }

    fn provider(&self) -> &str {
        self.0.provider()
    }

    fn command(&self, prompt: &str, env: &SessionEnv) -> Vec<String> {
        self.0.command(prompt, env)
    }

    fn read(&self, output: &Path) -> Transcript {
        let printed = std::fs::read(output).unwrap_or_default();
        Transcript {
            tools: lane::parse_stream_json(&String::from_utf8_lossy(&printed)).tools,
            ..self.0.read(output)
        }
    }

    fn latest_call(&self, output: &Path) -> Option<lane::LatestCall> {
        lane::latest_stream_json_call(output)
    }
}

fn register_each<W: Worker + Clone + Send + Sync + 'static>(
    factory: Factory,
    default: W,
    without: fn(&str, W) -> W,
) -> Factory {
    hideable_tools().fold(factory.worker(default.clone()), |factory, tool| {
        factory.named_worker(&name_without(tool), without(tool, default.clone()))
    })
}

pub fn claude() -> ClaudeCode {
    claude_with(Efforts::from_env().unwrap_or_default())
}

fn writes_to_github() -> impl Iterator<Item = String> {
    let pull_requests = PULL_REQUEST_WRITES.map(|write| format!("Bash(gh pr {write}:*)"));
    let issues = ISSUE_WRITES.map(|write| format!("Bash(gh issue {write}:*)"));
    PUSHES
        .map(String::from)
        .into_iter()
        .chain(pull_requests)
        .chain(issues)
}

pub fn settings_without_cargo() -> serde_json::Value {
    let denied: Vec<String> = writes_to_github()
        .chain([String::from("Bash(cargo:*)")])
        .collect();
    json!({ "permissions": { "allow": ["Bash"], "deny": denied } })
}

pub fn claude_with(efforts: Efforts) -> ClaudeCode {
    let denied: Vec<String> = writes_to_github()
        .chain(WHOLE_SUITE_IN_THE_SHELL.map(String::from))
        .collect();
    let settings = json!({
        "permissions": { "allow": ALLOWED_AS_A_WHOLE, "deny": denied },
        "hooks": {
            "PostToolUse": [{
                "matcher": on_edit::TOOLS.join("|"),
                "hooks": [{ "type": "command", "command": on_edit::hook() }],
            }],
        },
        "bashOutputMaxChars": SHELL_OUTPUT_SHOWN_WHOLE_UP_TO_CHARS,
        "env": { "CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR": "1" },
    });
    ClaudeCode::new(CLAUDE_MODEL)
        .pin_model()
        .effort(efforts.claude)
        .settings(&settings.to_string())
}

#[cfg(test)]
mod tests {
    use wf::{SessionStart, WorkerChoice};

    use super::*;
    use crate::effort::PINNED_FOR_CLAUDE;

    fn command_line(choice: WorkerChoice) -> Vec<String> {
        command_line_of(&claude_with(Efforts::default()), choice)
    }

    fn command_line_of(worker: &ClaudeCode, choice: WorkerChoice) -> Vec<String> {
        worker.command(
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

    fn settings() -> wf::anyhow::Result<wf::Value> {
        let argv = command_line(WorkerChoice::default());
        let settings = argv
            .iter()
            .skip_while(|arg| *arg != "--settings")
            .nth(1)
            .ok_or_else(|| wf::anyhow::anyhow!("Pass --settings to work sessions: {argv:?}"))?;
        Ok(serde_json::from_str(settings)?)
    }

    fn rules(permission: &str) -> wf::anyhow::Result<Vec<String>> {
        Ok(serde_json::from_value(
            settings()?["permissions"][permission].clone(),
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
    fn a_work_session_is_asked_about_no_tool_it_has() -> wf::anyhow::Result<()> {
        let allowed = rules("allow")?;
        for (tool, why) in [
            (
                "Bash",
                "a list of prefixes refuses every edit script, and the gate then runs on files without the edit",
            ),
            ("WebFetch", "the session may run curl anyway"),
            ("WebSearch", "the session may run curl anyway"),
            ("Workflow", "the session may start subagents anyway"),
        ] {
            assert!(
                allowed.iter().any(|rule| rule == tool),
                "Allow {tool} as a whole in ALLOWED_AS_A_WHOLE: nobody is there to answer, so the question is a refusal, and {why}: {allowed:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn edits_are_shown_to_the_factory_binary_wf_submit_names_and_calls_are_left_to_the_guards()
    -> wf::anyhow::Result<()> {
        let hooks = &settings()?["hooks"];
        assert!(
            hooks["PreToolUse"].is_null(),
            "Refuse a call with a guard (Factory::guard): the repository's .claude/settings.json asks the guards in a lane's session too, so a hook here refuses and logs a call twice"
        );
        let after = &hooks["PostToolUse"][0];
        assert_eq!(after["matcher"], "Edit|Write");
        let command = after["hooks"][0]["command"].as_str().unwrap_or_default();
        let dir = tempfile::tempdir()?;
        let factory = dir.path().join("the owner's build");
        os::write_program(&factory, "#!/bin/sh\necho \"$@\"\nexit 2\n")?;
        let submit = [factory.display().to_string(), "submit".into()];
        let ran = std::process::Command::new("sh")
            .args(["-c", command])
            .env(lane::WF_SUBMIT, lane::shell_join(&submit))
            .output()?;
        assert_eq!(ran.status.code(), Some(2), "{ran:?}");
        assert_eq!(
            String::from_utf8(ran.stdout)?.trim(),
            format!("{} --quiet", on_edit::COMMAND)
        );
        Ok(())
    }

    #[test]
    fn a_work_session_sees_a_read_of_several_files_whole() -> wf::anyhow::Result<()> {
        let settings = settings()?;
        assert_eq!(
            settings["bashOutputMaxChars"], 64_000,
            "Leave bashOutputMaxChars in the settings: at Claude Code's default of 30,000 a read of several files is shown as a short preview, and the session reads them again in pieces"
        );
        assert!(
            settings["env"]["BASH_MAX_OUTPUT_LENGTH"].is_null(),
            "Size the output with bashOutputMaxChars: BASH_MAX_OUTPUT_LENGTH alone sizes only what is read back"
        );
        Ok(())
    }

    #[test]
    fn each_command_of_a_work_session_starts_at_the_top_of_its_work_tree() -> wf::anyhow::Result<()>
    {
        assert_eq!(
            settings()?["env"]["CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR"],
            "1",
            "Set it as text under env: without it a cd lasts into the next command, whose paths from the top are then not found"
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
    fn work_and_review_sessions_run_at_the_pinned_effort() {
        for choice in [WorkerChoice::default(), WorkerChoice::default().read_only()] {
            let argv = command_line(choice);
            assert!(
                argv.windows(2)
                    .any(|pair| pair == ["--effort", PINNED_FOR_CLAUDE.name()]),
                "Name the effort: left out, Claude Code picks one and nothing here says which: {argv:?}"
            );
        }
    }

    #[test]
    fn hiding_a_tool_adds_only_its_served_name_to_the_default_command_line() {
        let default = command_line(WorkerChoice::default());
        for tool in hideable_tools() {
            let hiding = without(tool, claude_with(Efforts::default()));
            let mut argv = command_line_of(&hiding, WorkerChoice::named(&name_without(tool)));
            let at = argv
                .iter()
                .position(|arg| arg == "--disallowedTools")
                .unwrap_or_else(|| panic!("{tool} is not hidden: {argv:?}"));
            let added: Vec<String> = argv.drain(at..at + 2).collect();
            assert_eq!(added[1], format!("mcp__wf__{tool}"));
            assert!(
                argv[at].starts_with("--"),
                "--disallowedTools takes every word up to the next flag: {argv:?}"
            );
            assert_eq!(argv, default, "{tool}");
        }
    }

    #[test]
    fn every_tool_wf_serves_a_lanes_session_may_be_hidden_but_submit() {
        assert_eq!(
            hideable_tools().collect::<Vec<_>>(),
            [
                "run_check",
                "read_inputs",
                "past_answers",
                "ask_owner",
                "start_job",
                "job",
                "new_tests",
                "github_read"
            ],
            "Add a tool no lane's session is offered to NEVER_HIDDEN, or an arm that hides it changes nothing"
        );
    }

    #[test]
    fn a_reviewer_carries_no_settings() {
        let argv = command_line(WorkerChoice::default().read_only());
        assert!(!argv.iter().any(|arg| arg == "--settings"), "{argv:?}");
    }

    #[test]
    fn a_reviewer_is_started_with_the_read_tools_and_wfs_alone() {
        let served = json!({
            "mcpServers": { "wf": { "type": "stdio", "command": "wf", "args": ["mcp"], "alwaysLoad": true } }
        })
        .to_string();
        assert_eq!(
            command_line(WorkerChoice::default().read_only()),
            [
                "claude",
                "-p",
                "--model",
                CLAUDE_MODEL,
                "--output-format",
                "stream-json",
                "--verbose",
                "--permission-mode",
                "dontAsk",
                "--effort",
                PINNED_FOR_CLAUDE.name(),
                "--session-id",
                "s1",
                "--tools",
                "Read,Glob,Grep",
                "--strict-mcp-config",
                "--mcp-config",
                served.as_str(),
                "--allowedTools",
                "Read",
                "Glob",
                "Grep",
                "mcp__wf",
                "--",
                "Fix it.",
            ],
            "Keep what a work session is allowed out of the reviewer's command: it stays read-only"
        );
    }

    #[test]
    fn writes_left_to_wf_and_whole_suite_runs_are_denied_and_nothing_near_them_is()
    -> wf::anyhow::Result<()> {
        let denied = rules("deny")?;
        for (command, is_denied) in [
            ("git push", true),
            ("git push origin HEAD", true),
            ("git -C . push", true),
            ("git -C /work push origin HEAD", true),
            ("git -c a.b=c push", true),
            ("git --no-pager push --force", true),
            ("gh pr create", true),
            ("gh pr new", true),
            ("gh pr edit 12 --title new", true),
            ("gh pr merge 12", true),
            ("gh pr close 12", true),
            ("gh pr reopen 12", true),
            ("gh pr comment 12 --body done", true),
            ("gh pr review 12 --approve", true),
            ("gh pr ready 12", true),
            ("gh pr revert 12", true),
            ("gh pr update-branch 12", true),
            ("gh pr lock 12", true),
            ("gh pr unlock 12", true),
            ("gh issue create", true),
            ("gh issue new", true),
            ("gh issue edit 3 --add-label bug", true),
            ("gh issue close 3", true),
            ("gh issue reopen 3", true),
            ("gh issue comment 3 --body done", true),
            ("gh issue delete 3", true),
            ("gh issue develop 3", true),
            ("gh issue transfer 3 owner/other", true),
            ("gh issue pin 3", true),
            ("gh issue unpin 3", true),
            ("gh issue lock 3", true),
            ("gh issue unlock 3", true),
            ("cargo xtask check", true),
            ("cargo --locked xtask check", true),
            ("cargo test", true),
            ("cargo test --locked", true),
            ("cargo test --workspace", true),
            ("cargo test -q --workspace --no-fail-fast", true),
            ("cargo test --all", true),
            ("cargo test --all --lib", true),
            ("cargo test -q --all", true),
            ("git fetch", false),
            ("git log origin/main", false),
            ("git -C . log --oneline", false),
            ("git -C . status", false),
            ("git -C . log origin/pushes", false),
            ("git stash push", false),
            ("gh pr view 12 --comments", false),
            ("gh pr diff 12", false),
            ("gh pr checks 12", false),
            ("gh issue list", false),
            ("gh issue view 3 --comments", false),
            ("cargo xtask machines", false),
            ("cargo fmt --all", false),
            ("cargo test -p lane --test check_runs", false),
            ("cargo test --locked -p lane one_test", false),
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
