#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use support::{answers, git, succeeds, wfactory};
use wf::{Value, json};

const THIS_WEEK: i64 = 2;
const WEEK_BEFORE: i64 = 9;
const LONG_BEFORE: i64 = 30;
const SECRET: &str = "private words";

struct Checkout {
    dir: tempfile::TempDir,
    config: tempfile::TempDir,
}

#[expect(
    clippy::disallowed_methods,
    reason = "the binary counts --since back from its own clock, so the test dates its rows by it too"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

fn days_ago(days: i64, second: i64) -> Value {
    let ago = SignedDuration::from_hours(24 * days) - SignedDuration::from_secs(second);
    json!(now() - ago)
}

fn attached(attachment: Value) -> Value {
    json!({"type": "attachment", "attachment": attachment})
}

fn reply(tokens: u64) -> Value {
    json!({"type": "assistant", "message": {
        "id": "r", "model": "a-model", "stop_reason": "end_turn",
        "content": [{"type": "text", "text": SECRET}],
        "usage": {
            "input_tokens": 1, "cache_creation_input_tokens": 9,
            "cache_read_input_tokens": tokens - 10, "output_tokens": 5,
        },
    }})
}

fn typed(bytes: usize) -> Value {
    json!({"type": "user", "message": {"content": "m".repeat(bytes)}})
}

fn skills(named: &[(&str, usize)]) -> Value {
    let entries: Vec<String> = named
        .iter()
        .map(|(name, bytes)| {
            let start = format!("- {name}: {SECRET}\n");
            format!("{start}{}\n", "s".repeat(bytes - start.len() - 1))
        })
        .collect();
    let names: Vec<&str> = named.iter().map(|(name, _)| *name).collect();
    attached(json!({
        "type": "skill_listing", "isInitial": true,
        "content": entries.concat(), "names": names,
    }))
}

fn instructions(files: &[(PathBuf, &str, usize)]) -> Value {
    let files: Vec<Value> = files
        .iter()
        .map(|(path, scope, bytes)| json!({"path": path, "type": scope, "content": "i".repeat(*bytes)}))
        .collect();
    attached(json!({"type": "instructions", "files": files}))
}

fn hook(event: &str, kind: &str, bytes: usize) -> Value {
    attached(json!({
        "type": "hook_additional_context", "hookEvent": event, "hookName": event,
        "hookKinds": [kind], "content": ["h".repeat(bytes)],
    }))
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            config: tempfile::tempdir().unwrap(),
        };
        git(&checkout.root(), &["init", "-q", "-b", "main"]);
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn write(folder: &Path, file: &str) {
        let path = folder.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "words").unwrap();
    }

    fn here(&self, file: &str) {
        Checkout::write(&self.root(), file);
    }

    fn of_the_person(&self, file: &str) {
        Checkout::write(self.config.path(), file);
    }

    fn opens(&self, file: &str, day: i64, lines: &[Value]) {
        self.opens_in(&self.root(), file, day, lines);
    }

    fn opens_in(&self, folder: &Path, file: &str, day: i64, lines: &[Value]) {
        let text: String = lines
            .iter()
            .enumerate()
            .map(|(n, line)| {
                let mut line = line.clone();
                line["uuid"] = json!(format!("line-{n}"));
                line["sessionId"] = json!("a-session");
                line["cwd"] = json!(folder);
                if line["timestamp"].is_null() {
                    line["timestamp"] = days_ago(day, i64::try_from(n).unwrap());
                }
                format!("{line}\n")
            })
            .collect();
        let path = self
            .config
            .path()
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.root()))
            .join(file)
            .with_extension("jsonl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn start(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .args(["facts", "start"])
            .args(args)
            .current_dir(self.dir.path())
            .env("CODEX_HOME", self.config.path().join("no-codex"))
            .env(lane::CONFIG_DIR_VAR, self.config.path());
        command
    }

    fn found(&self) -> Value {
        answers(self.start(&["--json"]))
    }

    fn words(&self) -> String {
        String::from_utf8(succeeds(self.start(&[])).stdout).unwrap()
    }
}

fn bytes(found: &Value, owner: &str, part: &str) -> u64 {
    let shares = found["sessions"]["now"]["shares"].as_array().unwrap();
    let share = shares.iter().find(|share| share["owner"] == owner).unwrap();
    let parts = share["parts"].as_array().unwrap();
    parts
        .iter()
        .find(|size| size["part"] == part)
        .map_or(0, |size| size["average_bytes"].as_u64().unwrap())
}

#[test]
fn a_skill_of_the_repository_one_of_the_person_and_one_of_the_app_are_in_different_groups() {
    let checkout = Checkout::new();
    checkout.here(".claude/skills/release/SKILL.md");
    checkout.here(".claude/skills/both/SKILL.md");
    checkout.here("web/.claude/skills/deploy/SKILL.md");
    checkout.of_the_person("skills/notes/SKILL.md");
    checkout.of_the_person("skills/both/SKILL.md");
    checkout.opens(
        "one",
        THIS_WEEK,
        &[
            skills(&[
                ("release", 300),
                ("web:deploy", 100),
                ("notes", 70),
                ("both", 50),
                ("a-plugin:draw", 60),
                ("review", 90),
            ]),
            reply(1000),
        ],
    );
    let found = checkout.found();
    let of = |owner| bytes(&found, owner, "skills");
    assert_eq!(
        [of("repository"), of("person"), of("app"), of("factory")],
        [400, 180, 90, 0]
    );
    let named = &found["sessions"]["now"]["pieces_of_the_repository"];
    assert_eq!(
        *named,
        json!([
            {"part": "skills", "name": "release", "sessions": 1, "average_bytes_where_loaded": 300},
            {"part": "skills", "name": "web:deploy", "sessions": 1, "average_bytes_where_loaded": 100},
        ])
    );
}

#[test]
fn a_skill_the_repository_has_since_removed_is_still_its_own() {
    let checkout = Checkout::new();
    checkout.here(".claude/skills/release/SKILL.md");
    let root = checkout.root();
    git(&root, &["add", "--all"]);
    git(&root, &["commit", "-q", "-m", "add"]);
    git(&root, &["rm", "-q", "-r", ".claude"]);
    git(&root, &["commit", "-q", "-m", "remove"]);
    checkout.opens(
        "one",
        THIS_WEEK,
        &[skills(&[("release", 300)]), reply(1000)],
    );
    assert_eq!(bytes(&checkout.found(), "repository", "skills"), 300);
}

#[test]
fn each_part_is_counted_for_whoever_controls_it() {
    let checkout = Checkout::new();
    let root = checkout.root();
    checkout.here(".claude/agents/tester.md");
    std::fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers": {"wf": {}, "our docs": {}}}"#,
    )
    .unwrap();
    let tool = |name: &str| json!({"name": name, "description": "d".repeat(500)});
    checkout.opens(
        "one",
        THIS_WEEK,
        &[
            hook("SessionStart", "ProjectHookText", 11),
            hook("SessionStart", "SettingsHookText", 13),
            attached(json!({
                "type": "agent_listing_delta", "addedTypes": ["general", "tester", "driver"],
                "addedLines": ["a".repeat(17), "a".repeat(19), "a".repeat(23)],
                "builtInTypes": ["general"],
            })),
            attached(json!({
                "type": "deferred_tools_delta",
                "addedNames": ["Later", "mcp__our_docs__find", "mcp__mail__send", "Hidden"],
                "addedLines": ["Later", "mcp__our_docs__find", "mcp__mail__send", "Hidden"],
                "wireHiddenNames": ["Hidden"],
            })),
            attached(json!({
                "type": "mcp_instructions_delta", "addedNames": ["wf", "our docs"],
                "addedBlocks": ["w".repeat(29), "o".repeat(31)],
            })),
            instructions(&[
                (root.join("CLAUDE.md"), "Project", 37),
                (root.join("CLAUDE.local.md"), "Local", 41),
                (checkout.config.path().join("CLAUDE.md"), "User", 43),
                (PathBuf::from("/above/CLAUDE.md"), "Project", 47),
            ]),
            attached(json!({
                "type": "prompt_snapshot",
                "systemPrompt": ["p".repeat(53), "__SYSTEM_PROMPT_DYNAMIC_BOUNDARY__"],
            })),
            json!({"type": "api-request-shape", "shape": {"tools": [
                tool("Bash"), tool("mcp__wf__submit"),
                {"name": "NotSent", "defer_loading": true},
            ]}}),
            reply(1000),
        ],
    );
    let found = checkout.found();
    let sent = |name: &str| tool(name).to_string().len() as u64;
    for (owner, part, expected) in [
        ("repository", "hooks", 11),
        ("person", "hooks", 13),
        ("app", "agents", 17),
        ("repository", "agents", 19),
        ("person", "agents", 23),
        ("app", "tool_names", 5),
        ("repository", "tool_names", 19),
        ("person", "tool_names", 15),
        ("factory", "server_instructions", 29),
        ("repository", "server_instructions", 31),
        ("repository", "instruction_files", 37),
        ("person", "instruction_files", 41 + 43 + 47),
        ("app", "prompt", 53),
        ("app", "tools", sent("Bash")),
        ("factory", "tools", sent("mcp__wf__submit")),
    ] {
        assert_eq!(bytes(&found, owner, part), expected, "{owner} {part}");
    }
}

#[test]
fn a_part_that_arrives_after_the_first_answer_is_not_counted_at_the_start() {
    let checkout = Checkout::new();
    let root = checkout.root();
    checkout.here(".claude/skills/late/SKILL.md");
    checkout.opens(
        "one",
        THIS_WEEK,
        &[
            instructions(&[(root.join("AGENTS.md"), "Project", 200)]),
            typed(10),
            reply(1000),
            attached(json!({
                "type": "nested_memory", "path": root.join("sub/AGENTS.md"),
                "content": {"content": "n".repeat(5000)},
            })),
            instructions(&[
                (root.join("AGENTS.md"), "Project", 200),
                (root.join("sub/AGENTS.md"), "Project", 5000),
            ]),
            skills(&[("late", 400)]),
            reply(9000),
        ],
    );
    let found = checkout.found();
    let now = &found["sessions"]["now"];
    assert_eq!(now["median_tokens"], 1000);
    assert_eq!(bytes(&found, "repository", "instruction_files"), 200);
    assert_eq!(bytes(&found, "repository", "skills"), 0);
    assert_eq!(now["pieces_of_the_repository"].as_array().unwrap().len(), 1);
}

#[test]
fn what_the_parts_leave_over_is_shown_as_not_explained() {
    let checkout = Checkout::new();
    let file = [(checkout.root().join("AGENTS.md"), "Project", 1400)];
    checkout.opens(
        "one",
        THIS_WEEK,
        &[instructions(&file), typed(280), reply(10_000)],
    );
    checkout.opens("explained", THIS_WEEK, &[instructions(&file), reply(400)]);
    let found = checkout.found();
    let now = &found["sessions"]["now"];
    assert_eq!(now["average_tokens"], 5200);
    assert_eq!(now["not_explained_average_tokens"], (10_000 - 600) / 2);
    let words = checkout.words();
    let row = words
        .lines()
        .find(|line| line.starts_with("not explained"))
        .unwrap();
    assert!(row.contains("4,700") && row.contains("90%"), "{words}");
}

#[test]
fn a_session_that_goes_on_is_no_fresh_start() {
    let checkout = Checkout::new();
    let mut resumed_later = reply(50_000);
    resumed_later["timestamp"] = days_ago(THIS_WEEK, 0);
    let resume = attached(json!({
        "type": "hook_success", "hookEvent": "SessionStart",
        "hookName": "SessionStart:resume", "content": "",
    }));
    checkout.opens(
        "resumed-in-place",
        LONG_BEFORE,
        &[typed(5), reply(700), resume.clone(), resumed_later],
    );
    let mut copied = reply(700);
    copied["forkedFrom"] = json!({"sessionId": "other"});
    checkout.opens("a-fork", THIS_WEEK, &[copied, typed(5), reply(60_000)]);
    checkout.opens("resumed-in-a-new-file", THIS_WEEK, &[resume, reply(70_000)]);
    checkout.opens("fresh", THIS_WEEK, &[typed(5), reply(1000)]);
    let found = checkout.found();
    assert_eq!(found["sessions"]["now"]["sessions"], 1);
    assert_eq!(found["sessions"]["now"]["median_tokens"], 1000);
    assert_eq!(found["sessions"]["before"]["sessions"], 0);
    assert_eq!(found["go_on_from_another_session"], 2);
}

#[test]
fn subagents_have_their_own_line_and_the_total_is_compared_with_the_period_before() {
    let checkout = Checkout::new();
    let file = [(checkout.root().join("AGENTS.md"), "Project", 280)];
    checkout.opens("old", WEEK_BEFORE, &[instructions(&file), reply(4000)]);
    for (session, tokens) in [("a", 5000), ("b", 5400), ("c", 9000)] {
        checkout.opens(session, THIS_WEEK, &[instructions(&file), reply(tokens)]);
    }
    let mut inside = reply(77);
    inside["isSidechain"] = json!(true);
    checkout.opens(
        "a/subagents/agent-one",
        THIS_WEEK,
        &[typed(5), inside.clone()],
    );
    let found = checkout.found();
    assert_eq!(found["sessions"]["now"]["sessions"], 3);
    assert_eq!(found["sessions"]["before"]["median_tokens"], 4000);
    assert_eq!(found["subagents"]["now"]["sessions"], 1);
    assert_eq!(found["subagents"]["now"]["median_tokens"], 77);
    let words = checkout.words();
    let mut lines = words.lines();
    assert!(
        lines
            .next()
            .unwrap()
            .starts_with("this repository adds about 100 tokens"),
        "{words}"
    );
    assert!(
        lines
            .next()
            .unwrap()
            .contains("5,400 tokens, 1,400 more than the 4,000"),
        "{words}"
    );
    assert!(words.contains("\nsubagents: 1 started"), "{words}");
    let first_group = words.lines().nth(4).unwrap();
    assert!(
        first_group.starts_with("this repository's files"),
        "{words}"
    );
    assert!(words.contains("instruction files  AGENTS.md"), "{words}");
    let all = format!("{words}{found}");
    assert!(!all.contains(SECRET), "{all}");
}
