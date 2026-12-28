#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

fn listed(repo: &Path, world: &Path, args: &[&str]) -> Vec<u8> {
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), world)
        .args(["report", "instructions", "--checkout"])
        .arg(repo)
        .args(args)
        .current_dir(world)
        .env_remove("WF_STATE_DIR")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

#[test]
fn plain_wf_lists_instruction_files_as_text_and_json_and_leaves_nothing_behind() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join("api")).unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(made.success());
    let write = |name: &str, text: &str| std::fs::write(repo.join(name), text).unwrap();
    write("AGENTS.md", "one two three");
    write("CLAUDE.md", "@AGENTS.md");
    write("api/AGENTS.md", "one two three");

    let text = String::from_utf8(listed(&repo, temp.path(), &[])).unwrap();
    let (_, text) = text.split_once('\n').unwrap();
    assert_eq!(
        text,
        "\
Claude Code  4 words  from 2 files
Codex        3 words  from 1 file
Cursor       4 words  from 2 files

FILE           WORDS  APP                  READS  READ AS              WHEN
AGENTS.md      3      Claude Code          3      import of CLAUDE.md  in every session
                      Codex, Cursor        3      -                    in every session
CLAUDE.md      1      Claude Code, Cursor  1      -                    in every session
                      Codex                -      -                    not read
api/AGENTS.md  3      Claude Code          -      -                    not read: Claude Code reads CLAUDE.md and so not this
                      Codex                3      -                    started in api
                      Cursor               3      -                    working in api

Copies, the same text at:
3 words: AGENTS.md, api/AGENTS.md
"
    );

    let json: Value = serde_json::from_slice(&listed(&repo, temp.path(), &["--json"])).unwrap();
    assert_eq!(
        json["every_session"],
        json!([
            {"app": "claude_code", "words": 4, "files": 2},
            {"app": "codex", "words": 3, "files": 1},
            {"app": "cursor", "words": 4, "files": 2},
        ])
    );
    assert_eq!(
        json["copies"],
        json!([{"words": 3, "paths": ["AGENTS.md", "api/AGENTS.md"]}])
    );
    assert_eq!(json["files"][2]["path"], "api/AGENTS.md");
    assert_eq!(
        json["files"][2]["readings"][0]["when"],
        json!({"moment": "not_read", "why": "Claude Code reads CLAUDE.md and so not this"})
    );
    assert!(!repo.join(".wf").exists());
}

struct Past {
    _temp: tempfile::TempDir,
    world: PathBuf,
    repo: PathBuf,
}

fn bash(command: &str) -> (&'static str, Value) {
    ("Bash", json!({"command": command}))
}

fn read(path: impl AsRef<Path>) -> (&'static str, Value) {
    ("Read", json!({"file_path": path.as_ref()}))
}

impl Past {
    fn of(files: &[(&str, &str)]) -> Past {
        let temp = tempfile::tempdir().unwrap();
        let world = temp.path().canonicalize().unwrap();
        let repo = world.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let past = Past {
            _temp: temp,
            world,
            repo,
        };
        past.git(&["init", "-q"]);
        for (name, text) in files {
            let path = past.repo.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        past
    }

    fn git(&self, args: &[&str]) {
        let ran = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
    }

    fn session(&self, name: &str, cwd: &Path, calls: &[(&str, Value)]) {
        self.transcript(&self.repo, &format!("{name}.jsonl"), false, cwd, calls);
    }

    fn transcript(
        &self,
        started_in: &Path,
        file: &str,
        by_subagent: bool,
        cwd: &Path,
        calls: &[(&str, Value)],
    ) {
        let path = self
            .world
            .join("config/projects")
            .join(lane::project_dir_name(started_in))
            .join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let lines: Vec<String> = calls
            .iter()
            .enumerate()
            .flat_map(|(n, (tool, input))| {
                let id = format!("toolu_{n}");
                let made = json!({
                    "type": "assistant", "sessionId": "s", "cwd": cwd,
                    "timestamp": "2026-01-02T03:04:05.678Z", "isSidechain": by_subagent,
                    "message": {"role": "assistant", "content": [
                        {"type": "tool_use", "id": id, "name": tool, "input": input},
                    ]},
                });
                let answered = json!({
                    "type": "user", "sessionId": "s", "cwd": cwd,
                    "timestamp": "2026-01-02T03:04:06.678Z", "isSidechain": by_subagent,
                    "message": {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": id, "content": "infra/main.tf: found it"},
                    ]},
                });
                [made.to_string(), answered.to_string()]
            })
            .collect();
        std::fs::write(path, lines.join("\n")).unwrap();
    }

    fn needed(&self, args: &[&str]) -> String {
        let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), &self.world)
            .args(["report", "instructions", "--needed"])
            .args(args)
            .current_dir(&self.repo)
            .env("HOME", &self.world)
            .env("CLAUDE_CONFIG_DIR", self.world.join("config"))
            .env_remove("WF_STATE_DIR")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(!self.repo.join(".wf").exists());
        String::from_utf8(output.stdout).unwrap()
    }

    fn report(&self) -> Value {
        serde_json::from_str(&self.needed(&["--json"])).unwrap()
    }
}

fn needs(report: &Value) -> Vec<(String, Option<u64>)> {
    let parts = report["parts"].as_array().unwrap();
    parts
        .iter()
        .map(|part| {
            let begins = part["begins"].as_str().unwrap().to_owned();
            (begins, part["need"]["sessions"].as_u64())
        })
        .collect()
}

fn need(report: &Value, begins: &str) -> Option<u64> {
    let found = needs(report).into_iter().find(|(it, _)| it == begins);
    found.unwrap_or_else(|| panic!("{begins}: {report}")).1
}

const THREE_SECTIONS: &str = "\
# The API
Rules in `api/`.

# The servers
Before a change to anything in `infra/`, ask the person who runs it.

# How we write
Say what you mean, and keep it short enough that a tired reader can follow all of it.
";

#[test]
fn the_costliest_part_that_few_sessions_needed_comes_first_and_an_unknown_one_is_not_called_unused()
{
    let past = Past::of(&[
        ("AGENTS.md", THREE_SECTIONS),
        ("api/a.rs", ""),
        ("infra/main.tf", ""),
    ]);
    for n in 0..10 {
        let mut calls = vec![
            bash("grep -rn found . && ls infra"),
            bash("echo infra/main.tf"),
        ];
        if n < 9 {
            calls.push(read(past.repo.join("api/a.rs")));
        }
        if n == 0 {
            calls.push(read(past.repo.join("infra/main.tf")));
        }
        if n == 1 {
            calls.push(bash("cd infra && sed -i s/a/b/ main.tf"));
        }
        past.session(&format!("s{n}"), &past.repo, &calls);
    }
    let text = past.needed(&[]);
    let (_, table) = text.split_once("NEEDED").unwrap();
    assert_eq!(
        format!("NEEDED{table}"),
        "\
NEEDED       WORDS  WHERE        ALREADY HELD  PART
2 of 10      16     AGENTS.md:4  -             # The servers
9 of 10      6      AGENTS.md:1  -             # The API
cannot tell  22     AGENTS.md:7  -             # How we write

cannot tell: no code span of the part was recognised as a path or a command, so past sessions do not show whether it was needed.
"
    );
    assert!(text.contains("costliest first"), "{text}");
    assert!(!text.contains("unused"), "{text}");

    let report = past.report();
    assert_eq!(report["sessions"], 10);
    assert_eq!(report["ranked"], true);
    assert_eq!(report["parts"][0]["words_times_sessions_without_need"], 128);
    assert_eq!(
        report["parts"][2]["need"],
        json!({"told_by": "cannot_tell"})
    );
    assert_eq!(
        report["parts"][2]["words_times_sessions_without_need"],
        Value::Null
    );
}

#[test]
fn a_name_that_only_stood_in_a_search_or_its_result_does_not_count() {
    let past = Past::of(&[("AGENTS.md", "Ask about `infra/`."), ("infra/main.tf", "")]);
    let sessions = [
        ("grep", bash("grep -rn infra/ . | head")),
        ("list", bash("ls -la infra && find infra -name '*.tf'")),
        ("tool", ("Grep", json!({"pattern": "infra/"}))),
        ("glob", ("Glob", json!({"pattern": "infra/**"}))),
        ("said", bash("git commit -m 'infra/ is next'")),
        ("said-short", bash("git commit -am infra/")),
        ("git-list", bash("git ls-files infra/")),
        ("git-tree", bash("git ls-tree -r HEAD infra/")),
        ("git-show-tree", bash("git show HEAD:infra/")),
        ("git-show-folder", bash("git show HEAD:infra")),
        (
            "git-show-relative-folder",
            bash("git -C infra show HEAD:../infra"),
        ),
        ("git-show-old-folder", bash("git show HEAD~1:infra/gone/")),
        ("git-status", bash("git status --short infra/")),
        ("git-names", bash("git diff --name-only main -- infra/")),
        (
            "git-show-names",
            bash("git show --name-only HEAD -- infra/"),
        ),
        ("git-message", bash("git show --grep HEAD:infra/main.tf")),
        ("git-pathspec", bash("git show -- HEAD:infra/main.tf")),
        ("rg-list", bash("rg --files infra/ | head")),
        ("rg-elsewhere", bash("rg -g 'infra/*.tf' vpc AGENTS.md")),
        ("rg-exclude", bash("rg -g '!infra/*.tf' vpc ./")),
        ("branch", bash("git checkout -b infra/new-vpc")),
        ("switch", bash("git switch -c infra/new-vpc")),
        ("back", bash("git checkout infra/new-vpc")),
        ("push", bash("git push -u origin infra/new-vpc")),
        ("compare", bash("git diff infra/new-vpc")),
        ("from", bash("git restore -s infra/new-vpc a.rs")),
        ("request", bash("gh pr create --head infra/new-vpc")),
    ];
    for (name, call) in &sessions {
        past.session(name, &past.repo, std::slice::from_ref(call));
    }
    let report = past.report();
    assert_eq!(report["sessions"], sessions.len());
    assert_eq!(
        needs(&report),
        [(String::from("Ask about `infra/`."), Some(0))]
    );
}

#[test]
fn a_git_or_search_command_that_opens_or_changes_a_named_file_counts() {
    let past = Past::of(&[("AGENTS.md", "Ask about `infra/`."), ("infra/main.tf", "")]);
    let commands = [
        "rg vpc infra/",
        "rg -g 'infra/*.tf' vpc",
        "rg -g 'infra/*.tf' vpc .",
        "rg -g 'infra/*.tf' vpc ./",
        "ag vpc infra/",
        "ag -C 3 vpc infra/",
        "ag -C vpc infra/",
        "ag -A vpc infra/",
        "ag -B vpc infra/",
        "ag --after vpc infra/",
        "ag --before vpc infra/",
        "ag --context 3 infra/",
        "ag --context=3 vpc infra/",
        "git grep vpc -- infra/",
        "git show HEAD:infra/main.tf",
        "git show --name-only HEAD:infra/main.tf",
        "git show HEAD~1:infra/gone.tf",
        "git -C infra show HEAD:./main.tf",
        "git add infra/main.tf",
        "git rm infra/gone.tf",
        "git checkout infra/main.tf",
        "git checkout main -- infra/gone.tf",
        "git restore -s main infra/main.tf",
        "git diff infra/",
        "git diff --stat -p infra/",
        "git -C infra add main.tf",
        "git commit -m next infra/main.tf",
    ];
    for (n, command) in commands.iter().enumerate() {
        past.session(&format!("s{n}"), &past.repo, &[bash(command)]);
    }
    assert_eq!(
        need(&past.report(), "Ask about `infra/`."),
        Some(commands.len() as u64)
    );
}

#[test]
fn ripgrep_globs_count_only_under_a_searched_path() {
    let past = Past::of(&[
        ("AGENTS.md", "Read `crates/wf/`."),
        ("crates/wf/lib.rs", ""),
        ("crate/lib.rs", ""),
    ]);
    let crates = past.repo.join("crates");
    let searches = [
        "rg vpc crates -g 'crates/wf/**'".to_owned(),
        "rg vpc crate ./crate/../crates -g 'crates/wf/**'".to_owned(),
        format!("rg vpc {} -g 'crates/wf/**'", crates.display()),
        "rg vpc ~/repo/crates -g 'crates/wf/**'".to_owned(),
    ];
    for (n, command) in searches.iter().enumerate() {
        past.session(&format!("s{n}"), &past.repo, &[bash(command)]);
    }
    assert_eq!(
        need(&past.report(), "Read `crates/wf/`."),
        Some(searches.len() as u64)
    );
    past.session(
        "elsewhere",
        &past.repo,
        &[bash("rg vpc crate -g 'crates/wf/**'")],
    );
    assert_eq!(
        need(&past.report(), "Read `crates/wf/`."),
        Some(searches.len() as u64)
    );
}

#[test]
fn git_show_reads_a_revision_path_from_the_top_even_in_a_subfolder() {
    let past = Past::of(&[
        ("AGENTS.md", "- Read `infra/main.tf`.\n- Check `api/`."),
        ("infra/main.tf", ""),
        ("api/index", ""),
    ]);
    past.session(
        "one",
        &past.repo,
        &[bash("cd api && git show HEAD:infra/main.tf")],
    );
    let report = past.report();
    assert_eq!(need(&report, "- Read `infra/main.tf`."), Some(1));
    assert_eq!(need(&report, "- Check `api/`."), Some(0));
}

#[test]
fn git_grep_counts_a_root_pathspec_for_the_file_even_from_a_subfolder() {
    let past = Past::of(&[
        ("AGENTS.md", "- Read `AGENTS.md`.\n- Check `infra/`."),
        ("infra/main.tf", ""),
    ]);
    let searches = [
        "cd infra && git grep vpc :/AGENTS.md",
        "cd infra && git grep vpc -- :/AGENTS.md",
        "git -C infra grep -e vpc ':(top)AGENTS.md' ':!*.lock'",
    ];
    for (n, command) in searches.iter().enumerate() {
        past.session(&format!("s{n}"), &past.repo, &[bash(command)]);
    }
    let report = past.report();
    assert_eq!(need(&report, "- Check `infra/`."), Some(0));
    assert_eq!(
        need(&report, "- Read `AGENTS.md`."),
        Some(searches.len() as u64)
    );
}

#[test]
fn recursive_searches_without_a_path_use_the_folder_they_ran_in() {
    let past = Past::of(&[("AGENTS.md", "Ask about `infra/`."), ("infra/main.tf", "")]);
    let searches = [
        "cd infra && rg vpc",
        "cd infra && ag vpc",
        "cd infra && ag -C vpc",
        "cd infra && ag -C 3 vpc",
        "cd infra && ag -A3 vpc",
        "cd infra && ag -iB 3 vpc",
        "cd infra && ag --context 3",
        "cd infra && ag -G '.*tf' vpc",
        "cd infra && git grep vpc",
        "cd infra && git grep vpc ':!*.lock'",
        "cd infra && git grep vpc ':(exclude,glob)*.lock'",
        "cd infra && git grep vpc -- ':!*.lock'",
        "cd infra && git grep vpc -- ':^*.lock'",
        "cd infra && git grep vpc -- ':(exclude)*.lock'",
        "cd infra && git grep vpc -- ':(exclude,glob)*.lock' ':!*.md'",
        "git -C infra grep -n -e vpc",
        "git -C infra grep --name-only vpc",
        "git -C infra grep -f ../AGENTS.md",
        "git -C infra grep -f../AGENTS.md",
        "git -C infra grep -nevpc",
        "cd infra && git grep -- -vpc",
        "cd infra && rg -f ../AGENTS.md",
        "cd infra && rg -f - <<< vpc",
        "cd infra && rg --file - < ../AGENTS.md",
        "cd infra && echo vpc | rg -f -",
        "cd infra && echo vpc | rg --file=-",
        "cd infra && echo vpc | grep -rf -",
        "cd infra && rg -n -e vpc",
        "cd infra && rg -g '*.tf' vpc | head",
        "cd infra && grep -rn vpc",
    ];
    for (n, command) in searches.iter().enumerate() {
        past.session(&format!("s{n}"), &past.repo, &[bash(command)]);
    }
    assert_eq!(
        need(&past.report(), "Ask about `infra/`."),
        Some(searches.len() as u64)
    );
}

#[test]
fn listing_files_or_searching_input_or_another_path_does_not_search_here() {
    let past = Past::of(&[("AGENTS.md", "Ask about `infra/`."), ("infra/main.tf", "")]);
    for (n, command) in [
        "rg --files",
        "rg --help",
        "rg vpc -",
        "rg -f - -",
        "grep -r vpc -",
        "ag -g '.*tf'",
        "echo vpc | ag vpc",
        "ag vpc ../AGENTS.md",
        "ag -C vpc ../AGENTS.md",
        "ag --context 3 ../AGENTS.md",
        "rg -g '!*' vpc -",
        "rg -g '*.md' vpc ../AGENTS.md",
        "rg -e vpc ../AGENTS.md",
        "rg -f ../AGENTS.md ../AGENTS.md",
        "git grep -h",
        "git grep -e",
        "git grep -f../AGENTS.md -- ../AGENTS.md",
        "git grep -e vpc -- ../AGENTS.md",
        "grep vpc",
        "echo vpc | rg vpc",
        "rg vpc < ../AGENTS.md",
        "rg vpc <<< vpc",
        "rg vpc ../AGENTS.md",
        "git grep vpc -- ../AGENTS.md",
        "git grep vpc -- :/AGENTS.md",
        "git grep vpc -- :/AGENTS.md ':!*.lock'",
    ]
    .iter()
    .enumerate()
    {
        past.session(&format!("s{n}"), &past.repo.join("infra"), &[bash(command)]);
    }
    assert_eq!(need(&past.report(), "Ask about `infra/`."), Some(0));
}

#[test]
fn a_command_that_no_session_ran_and_nobody_knows_is_named_as_not_recognised() {
    let past = Past::of(&[(
        "AGENTS.md",
        "- Deploy with `wrangler deploy`.\n- Be kind.\n",
    )]);
    past.session("one", &past.repo, &[bash("git status")]);
    let report = past.report();
    let part = &report["parts"][0];
    assert_eq!(part["need"], json!({"told_by": "cannot_tell"}));
    assert_eq!(
        part["code_spans_not_recognised"],
        json!(["wrangler deploy"])
    );
    let text = past.needed(&[]);
    let (_, below) = text.split_once("Code spans of those parts").unwrap();
    assert!(
        below.ends_with(":\nAGENTS.md:1: `wrangler deploy`\n"),
        "{text}"
    );

    past.session("two", &past.repo, &[bash("wrangler deploy")]);
    let report = past.report();
    assert_eq!(need(&report, "- Deploy with `wrangler deploy`."), Some(1));
    assert_eq!(report["parts"][0]["code_spans_not_recognised"], json!([]));
}

#[test]
fn both_forms_of_a_package_script_are_one_command() {
    let past = Past::of(&[
        ("AGENTS.md", "- Run `npm test`.\n- Run `npm run test`.\n"),
        ("package.json", r#"{"scripts": {"test": "vitest"}}"#),
    ]);
    past.session("short", &past.repo, &[bash("npm test")]);
    past.session("long", &past.repo, &[bash("npm run test")]);
    past.session("other", &past.repo, &[bash("npm install")]);
    let report = past.report();
    for part in report["parts"].as_array().unwrap() {
        assert_eq!(part["need"]["sessions"], 2, "{part}");
        assert_eq!(
            part["already_held"],
            json!([{"name": "npm run test", "file": "package.json"}])
        );
    }
}

#[test]
fn a_package_script_holds_a_part_that_runs_it_from_the_top_or_for_one_package() {
    let past = Past::of(&[
        (
            "AGENTS.md",
            "- Run `pnpm -w lint`.\n- Run `pnpm -w run lint`.\n\
             - Run `pnpm --filter <package> lint`.\n- Run `pnpm --filter <package> run lint`.\n",
        ),
        ("package.json", r#"{"scripts": {"lint": "eslint ."}}"#),
        ("pnpm-lock.yaml", ""),
    ]);
    past.session("top", &past.repo, &[bash("pnpm -w run lint")]);
    let report = past.report();
    let parts = report["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 4);
    for part in parts {
        assert_eq!(
            part["already_held"],
            json!([{"name": "pnpm run lint", "file": "package.json"}]),
            "{part}"
        );
    }
}

#[test]
fn fewer_than_ten_sessions_are_counted_but_ranked_in_no_way() {
    let past = Past::of(&[
        ("AGENTS.md", THREE_SECTIONS),
        ("api/a.rs", ""),
        ("infra/main.tf", ""),
    ]);
    for n in 0..9 {
        past.session(
            &format!("s{n}"),
            &past.repo,
            &[read(past.repo.join("api/a.rs"))],
        );
    }
    let report = past.report();
    assert_eq!(report["ranked"], false);
    assert_eq!(
        needs(&report),
        [
            (String::from("# The API"), Some(9)),
            (String::from("# The servers"), Some(0)),
            (String::from("# How we write"), None),
        ]
    );
    let text = past.needed(&[]);
    assert!(text.contains("fewer than 10 sessions"), "{text}");
    assert!(!text.contains("costliest"), "{text}");
}

#[test]
fn a_session_counts_once_with_its_subagents_from_any_worktree_and_folder() {
    let past = Past::of(&[("AGENTS.md", "Ask about `infra/`."), ("infra/main.tf", "")]);
    past.git(&["add", "."]);
    past.git(&["commit", "-q", "-m", "first"]);
    let linked = past.repo.join(".claude/worktrees/linked");
    past.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
    ]);
    let start = [bash("git status")];
    let edit = [(
        "Edit",
        json!({"file_path": past.repo.join("infra/main.tf")}),
    )];
    past.session("parent", &past.repo, &start);
    past.transcript(
        &past.repo,
        "parent/subagents/agent-a.jsonl",
        true,
        &past.repo,
        &edit,
    );
    past.transcript(
        &past.repo,
        "parent/subagents/agent-b.jsonl",
        true,
        &past.repo,
        &edit,
    );
    let there = [read(linked.join("infra/main.tf"))];
    past.transcript(&linked, "linked.jsonl", false, &linked, &there);
    past.session("below", &past.repo.join("infra"), &[bash("terraform plan")]);
    past.session(
        "search",
        &past.repo,
        &[("Grep", json!({"pattern": "a", "path": "infra"}))],
    );
    past.session("none", &past.repo, &start);
    let report = past.report();
    assert_eq!(report["sessions"], 5);
    assert_eq!(need(&report, "Ask about `infra/`."), Some(4));
}

#[test]
fn a_skills_description_is_counted_by_the_sessions_that_opened_the_skill() {
    let skill = "---\nname: greet\ndescription: Greets a person.\n---\nSay `infra/`.\n";
    let past = Past::of(&[(".claude/skills/hello/SKILL.md", skill), ("infra/a", "")]);
    let at = past.repo.join(".claude/skills/hello/SKILL.md");
    for (name, call) in [
        ("by-name", ("Skill", json!({"skill": "greet"}))),
        ("by-folder", ("Skill", json!({"skill": "hello"}))),
        ("by-file", read(at)),
        ("another", ("Skill", json!({"skill": "other:greet"}))),
        ("not", read(past.repo.join("infra/a"))),
    ] {
        past.session(name, &past.repo, &[call]);
    }
    let report = past.report();
    assert_eq!(need(&report, "Greets a person."), Some(3));
    assert_eq!(report["parts"][0]["need"]["told_by"], "opening_the_skill");
    assert_eq!(report["parts"][0]["words"], 4);
}

#[test]
fn a_part_that_names_a_lint_or_a_check_of_the_repository_is_marked_as_held() {
    let past = Past::of(&[
        (
            "AGENTS.md",
            "- Never `clippy::unwrap_used`.\n- Run `just lint` first.\n- `cargo xtask check` passes.\n- `cargo xtask api` writes.\n- Run `just ship`.\n- Run `go vet ./...`.\n",
        ),
        ("Cargo.toml", "[lints.clippy]\nunwrap_used = \"deny\"\n"),
        ("go.mod", "module x\n"),
        ("justfile", "lint:\n    cargo clippy\nship:\n    ./deploy\n"),
        (
            ".cargo/config.toml",
            "[alias]\nxtask = \"run -p xtask --\"\n",
        ),
    ]);
    past.session("one", &past.repo, &[bash("just lint")]);
    let report = past.report();
    let held: Vec<&Value> = report["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| &part["already_held"])
        .collect();
    assert_eq!(
        held,
        [
            &json!([{"name": "clippy::unwrap_used", "file": "Cargo.toml"}]),
            &json!([{"name": "just lint", "file": "justfile"}]),
            &json!([{"name": "cargo xtask", "file": ".cargo/config.toml"}]),
            &json!([]),
            &json!([]),
            &json!([]),
        ]
    );
    assert_eq!(need(&report, "- Never `clippy::unwrap_used`."), None);
    assert_eq!(need(&report, "- Run `just lint` first."), Some(1));
    let text = past.needed(&[]);
    assert!(text.contains("just lint (justfile)"), "{text}");
}

fn conflicts(files: &[(&str, &str)]) -> (String, Value) {
    let past = Past::of(files);
    let report = |args: &[&str]| listed(&past.repo, &past.world, args);
    let text = String::from_utf8(report(&["--conflicts"])).unwrap();
    let json = serde_json::from_slice(&report(&["--conflicts", "--json"])).unwrap();
    assert!(!past.repo.join(".wf").exists());
    for (name, text) in files {
        assert_eq!(
            std::fs::read_to_string(past.repo.join(name)).unwrap(),
            *text
        );
    }
    let text = text.replace(past.repo.to_str().unwrap(), "REPO");
    (text, json)
}

fn pairs(found: &Value) -> Vec<[&str; 3]> {
    let found = found.as_array().unwrap().iter();
    let path = |side: &Value| side["path"].as_str().map(str::len);
    found
        .map(|it| {
            assert!(path(&it["forbidden"]).is_some() && path(&it["named"]).is_some());
            [
                it["name"].as_str().unwrap(),
                it["forbidden"]["path"].as_str().unwrap(),
                it["named"]["path"].as_str().unwrap(),
            ]
        })
        .collect()
}

#[test]
fn a_name_one_file_forbids_and_another_uses_is_reported_once_with_both_sentences() {
    let (text, json) = conflicts(&[
        (
            "AGENTS.md",
            "# Rules\n\nBe kind. Never set `API_URL`\noutside CI. Ask first.\n",
        ),
        (
            ".cursor/rules/web.mdc",
            "---\nalwaysApply: true\n---\nExport `API_URL=http://localhost` first.\n",
        ),
    ]);
    assert_eq!(
        text,
        "\
Names that one file in REPO forbids and another names without forbidding them. Whether the two disagree is for a reader to judge:

`API_URL`
  forbidden in AGENTS.md (read by Claude Code, Codex, Cursor)
    line 3: Never set `API_URL` outside CI.
  named in .cursor/rules/web.mdc (read by Cursor)
    line 4: Export `API_URL=http://localhost` first.
"
    );
    assert_eq!(
        json["conflicts"],
        json!([{
            "name": "API_URL",
            "forbidden": {
                "path": "AGENTS.md",
                "is_a_guide": false,
                "apps": ["claude_code", "codex", "cursor"],
                "sentences": [{"line": 3, "sentence": "Never set `API_URL` outside CI."}],
            },
            "named": {
                "path": ".cursor/rules/web.mdc",
                "is_a_guide": false,
                "apps": ["cursor"],
                "sentences": [{"line": 4, "sentence": "Export `API_URL=http://localhost` first."}],
            },
        }])
    );
    assert_eq!(json["seen_by_no_single_session"], json!([]));
}

#[test]
fn two_files_that_both_forbid_a_name_do_not_disagree() {
    let (text, json) = conflicts(&[
        ("AGENTS.md", "Never set `API_URL`."),
        (
            ".cursor/rules/web.mdc",
            "`API_URL` must not be set. It was once `API_URL=a`.",
        ),
    ]);
    assert_eq!(json["conflicts"], json!([]));
    assert_eq!(json["seen_by_no_single_session"], json!([]));
    assert!(text.starts_with("No instruction file or guide"), "{text}");
}

#[test]
fn a_ban_on_a_folder_forbids_the_folder_and_not_the_command_that_writes_it() {
    let (_, json) = conflicts(&[
        (
            "AGENTS.md",
            "Never edit `gen/`; run `make gen`. Never run `gen/ship`.",
        ),
        (
            ".cursor/rules/a.mdc",
            "---\nalwaysApply: true\n---\nTypes come from `make gen`.",
        ),
        (
            ".cursor/rules/b.mdc",
            "---\nalwaysApply: true\n---\nAdd a route to `gen/routes.ts`. Ship with `bash gen/ship now`.",
        ),
        ("gen/routes.ts", ""),
        ("gen/ship", ""),
    ]);
    assert_eq!(
        pairs(&json["conflicts"]),
        [
            ["gen/", "AGENTS.md", ".cursor/rules/b.mdc"],
            ["gen/ship", "AGENTS.md", ".cursor/rules/b.mdc"],
        ]
    );
}

#[test]
fn a_command_is_named_by_a_longer_one_that_begins_with_it() {
    let (_, json) = conflicts(&[
        (
            "AGENTS.md",
            "- Do not run `wrangler deploy`.\n- Use `pnpm`, not `npm`.\n- Never `git push --force`.",
        ),
        (
            "guides/ship.md",
            "+++\ncue = \"Shipping.\"\npaths = [\"a\"]\n+++\nShip with `wrangler deploy --env live`, `npm test` and `git push`.",
        ),
        (
            "guides/elsewhere.md",
            "+++\ncue = \"More.\"\npaths = [\"a\"]\nfrom = \"docs/a.md\"\n+++\n",
        ),
        ("docs/guides/page.md", "Run `npm install`."),
    ]);
    assert_eq!(
        pairs(&json["conflicts"]),
        [
            ["wrangler deploy", "AGENTS.md", "guides/ship.md"],
            ["npm", "AGENTS.md", "guides/ship.md"],
        ]
    );
    assert_eq!(json["conflicts"][0]["named"]["is_a_guide"], true);
    assert_eq!(json["not_counted"][0]["path"], "guides/elsewhere.md");
}

#[test]
fn a_pair_that_no_single_session_sees_is_listed_apart() {
    let (text, json) = conflicts(&[
        (".claude/rules/a.md", "Never set `API_URL`."),
        (
            ".cursor/rules/a.mdc",
            "---\nalwaysApply: true\n---\nExport `API_URL`.",
        ),
        ("CLAUDE.md", ""),
        ("api/AGENTS.override.md", "Never set `WEB_PORT`."),
        ("web/AGENTS.override.md", "Export `WEB_PORT`."),
        ("web/deep/AGENTS.override.md", "Never set `WEB_PORT`."),
    ]);
    assert_eq!(
        pairs(&json["seen_by_no_single_session"]),
        [
            ["API_URL", ".claude/rules/a.md", ".cursor/rules/a.mdc"],
            [
                "WEB_PORT",
                "api/AGENTS.override.md",
                "web/AGENTS.override.md"
            ],
        ]
    );
    assert_eq!(
        pairs(&json["conflicts"]),
        [[
            "WEB_PORT",
            "web/deep/AGENTS.override.md",
            "web/AGENTS.override.md"
        ]]
    );
    assert!(text.contains("no single session sees both of:"), "{text}");
}

#[test]
fn a_forbidden_command_of_a_program_wf_does_not_know_is_found_in_other_files() {
    let (_, json) = conflicts(&[
        ("AGENTS.md", "Never use `wrangler deploy`."),
        (
            "guides/ship.md",
            "+++\ncue = \"Shipping.\"\npaths = [\"a\"]\n+++\nShip with `wrangler deploy --env live`.",
        ),
    ]);
    assert_eq!(
        pairs(&json["conflicts"]),
        [["wrangler deploy", "AGENTS.md", "guides/ship.md"]]
    );
    assert_eq!(json["forbidden_but_not_recognised"], Value::Null);
}

#[test]
fn a_forbidden_code_span_that_is_not_recognised_is_listed_as_such() {
    let (text, json) = conflicts(&[
        ("AGENTS.md", "Be kind.\n\nNever use `wrangler`."),
        (
            ".cursor/rules/a.mdc",
            "---\nalwaysApply: true\n---\nShip with `wrangler deploy`.",
        ),
    ]);
    assert_eq!(json["conflicts"], json!([]));
    assert_eq!(
        json["forbidden_but_not_recognised"],
        json!([{"path": "AGENTS.md", "line": 3, "code_span": "wrangler"}])
    );
    assert!(
        text.contains("so not looked for in the other files:\nAGENTS.md:3: `wrangler`"),
        "{text}"
    );
}

#[test]
fn a_name_in_capitals_that_a_sentence_says_to_set_is_a_variable() {
    for (forbids, names, found) in [
        ("Never set `PORT`.", "Export `PORT` first.", &["PORT"][..]),
        ("Never use `PORT`.", "Export `PORT` first.", &["PORT"]),
        (
            "Never set `HOST` or `PORT`.",
            "`HOST` and `PORT` are read at the start.",
            &["HOST", "PORT"],
        ),
        (
            "Do not use the `DEBUG` variable.",
            "Turn on `DEBUG` first.",
            &["DEBUG"],
        ),
        ("Never use `TODO`.", "Leave a `TODO` there.", &[]),
    ] {
        let rule = format!("---\nalwaysApply: true\n---\n{names}");
        let (_, json) = conflicts(&[("AGENTS.md", forbids), (".cursor/rules/a.mdc", &rule)]);
        let conflicts: Vec<&str> = pairs(&json["conflicts"]).iter().map(|it| it[0]).collect();
        assert_eq!(conflicts, found, "{forbids} {names}");
    }
}
