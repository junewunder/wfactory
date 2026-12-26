#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};
use test_services::command_in_world;

const TOOL: &str =
    "case $1 in\n--loud) echo HI;;\n*) echo \"unknown flag $1\" >&2; exit 2;;\nesac\n";

const CONVERSATION: [&str; 4] = [
    "T3CODE_THREAD_ID",
    "CLAUDE_CODE_SESSION_ID",
    "CODEX_THREAD_ID",
    "CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS",
];

struct World(tempfile::TempDir);

impl World {
    fn with(blocks: &str) -> World {
        let world = World(tempfile::tempdir().unwrap());
        std::fs::create_dir_all(world.repo().join("guides")).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.put("tool.sh", TOOL);
        world.says(blocks);
        world.git(&["add", "-A"]);
        world.git(&["commit", "-q", "-m", "a change"]);
        world
    }

    fn repo(&self) -> PathBuf {
        self.0.path().canonicalize().unwrap().join("repo")
    }

    fn put(&self, file: &str, text: &str) {
        std::fs::write(self.repo().join(file), text).unwrap();
    }

    fn says(&self, blocks: &str) {
        let front = "+++\ncue = \"When.\"\npaths = [\"**\"]\n+++";
        self.put("guides/top.md", &format!("{front}\nDo:\n\n{blocks}\n"));
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = command_in_world("git", self.0.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.repo())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn asks(&self, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.0.path())
            .arg("guides")
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.0.path())
            .env("WF_STATE_DIR", self.0.path().join("state"))
            .env("WF_UNIT", "1")
            .envs(CONVERSATION.map(|name| (name, "a-live-one")))
            .env("HOOK_GUIDES", "1")
            .output()
            .unwrap()
    }

    fn answers(&self, args: &[&str]) -> Value {
        let ran = self.asks(&[args, &["--json"]].concat());
        assert!(ran.status.success(), "{ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    }

    fn runs(&self) -> Value {
        self.answers(&["check", "--run"])["examples_run"].clone()
    }

    fn fails(&self, more: &[&str], says: &[&str]) {
        let ran = self.asks(&[&["check", "--run"], more].concat());
        assert!(!ran.status.success(), "{ran:?}");
        let said = String::from_utf8(ran.stderr).unwrap();
        for part in says {
            assert!(said.contains(part), "{part}: {said}");
        }
    }
}

fn block(info: &str, code: &str) -> String {
    format!("```{info}\n{code}\n```\n\n")
}

fn is_running(pid_file: &Path) -> bool {
    let pid = std::fs::read_to_string(pid_file).unwrap();
    let asked = std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .output();
    asked.unwrap().status.success()
}

#[test]
fn an_example_whose_flag_is_gone_fails_with_the_block_and_the_programs_own_words() {
    let world = World::with(&block("sh runs", "sh tool.sh --loud\ntrue"));
    assert_eq!(world.runs(), 1);
    world.put("tool.sh", &TOOL.replace("loud", "noisy"));
    world.fails(
        &[],
        &[
            "guides/top.md: a block marked runs must work, and ended with exit status: 2",
            "    sh tool.sh --loud\n    true",
            "    unknown flag --loud",
        ],
    );
}

#[test]
fn what_a_program_printed_is_shown_also_when_a_later_line_opens_the_output_again() {
    let code = "sh tool.sh --quiet || true\necho failed >/dev/stderr\necho last\nexit 2";
    let world = World::with(&block("sh runs", code));
    world.fails(
        &[],
        &["It printed:\n    unknown flag --quiet\n    failed\n    last\n"],
    );
    let much = "echo first\nyes | head -c 300000\necho last\nfalse";
    world.says(&block("sh runs", much));
    let ran = world.asks(&["check", "--run"]);
    let said = String::from_utf8(ran.stderr).unwrap();
    assert!(
        said.contains("    y\n    last") && said.contains('…'),
        "{said}"
    );
    assert!(!said.contains("    first") && said.len() < 20_000, "{said}");
}

#[test]
fn a_mistake_that_works_now_is_refused() {
    let world = World::with(&block("bash fails", "sh tool.sh --quiet"));
    assert_eq!(world.runs(), 1);
    world.put("tool.sh", &TOOL.replace("loud", "quiet"));
    world.fails(&[], &["marked fails is shown as a mistake, and works now"]);
}

#[test]
fn an_example_changes_neither_the_checkout_nor_what_the_next_one_finds() {
    let writes = "test ! -e made\ntouch made\necho >tool.sh\ngit add made\ngit branch other";
    let blocks = [block("sh runs", writes), block("sh runs", writes)].concat();
    let world = World::with(&blocks);
    world.put("not-tracked", "");
    let before = world.git(&["status", "--porcelain"]);
    assert_eq!(world.runs(), 2);
    assert_eq!(world.git(&["status", "--porcelain"]), before);
    assert_eq!(world.git(&["branch", "--list", "other"]), "");
    assert_eq!(
        std::fs::read_to_string(world.repo().join("tool.sh")).unwrap(),
        TOOL
    );
}

#[test]
fn an_example_sees_the_tracked_files_and_nothing_of_the_factory() {
    let ids = CONVERSATION.map(|name| format!("${name}")).concat();
    let seen = format!(
        "test ! -e not-tracked\ntest -z \"$WF_UNIT$WF_STATE_DIR{ids}\"\ntest \"$(git ls-files | wc -l)\" -eq 2"
    );
    let world = World::with(&block("sh runs", &seen));
    world.put("not-tracked", "");
    assert_eq!(world.runs(), 1);
}

#[test]
fn a_block_with_no_mark_is_listed_and_not_run_and_a_session_never_sees_a_mark() {
    let world = World::with("");
    let touched = world.0.path().join("touched");
    let touches = format!("touch {}", touched.display());
    let marked = [block("sh runs", &touches), block("sh fails", "false")].concat();
    world.says(&format!("{marked}{}", block("sh", &touches)));
    let listed = world.answers(&["list"]);
    let listed = &listed["guides"][0];
    assert_eq!(
        listed["examples"],
        json!({"runs": 1, "fails": 1, "unmarked": 1})
    );
    let body = listed["guide"]["body"].as_str().unwrap();
    assert!(!body.contains("runs") && !body.contains("fails"), "{body}");
    let given = world.asks(&["try", "--edit", "tool.sh"]);
    let given = String::from_utf8(given.stdout).unwrap();
    assert!(given.contains("```sh\ntouch"), "{given}");
    let shown = world.asks(&["list"]);
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(shown.contains("1 with no mark"), "{shown}");

    let checked = world.answers(&["check"]);
    assert_eq!(checked["examples_run"], Value::Null);
    assert!(!touched.exists(), "plain guides check ran an example");
    world.says(&block("sh", &touches));
    assert_eq!(world.runs(), 0);
    assert!(!touched.exists(), "a block with no mark was run");
}

#[test]
fn an_example_that_waits_for_input_fails_with_that_reason_whatever_its_mark() {
    for (info, code) in [
        ("sh runs", "cat"),
        ("sh runs", "cat /dev/stdin"),
        ("sh fails", "read answer"),
    ] {
        let world = World::with(&block(info, code));
        world.fails(&[], &["waits for input, and nobody answers"]);
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc what a hook left running"
)]
fn an_example_past_its_limit_fails_and_leaves_no_process_behind() {
    let world = World::with("");
    let pids = ["alone", "in-a-session-of-its-own"].map(|name| world.0.path().join(name));
    let [alone, apart] = pids.each_ref().map(|file| file.display());
    let in_a_session_of_its_own = if cfg!(target_os = "linux") {
        "setsid"
    } else {
        ""
    };
    let code = format!(
        "sh -c 'echo $$ >{alone}; exec sleep 300' &\n{in_a_session_of_its_own} sh -c 'echo $$ >{apart}; exec sleep 300' &\nsleep 300"
    );
    world.says(&block("sh runs", &code));
    world.fails(&["--limit", "2s"], &["still running after 2s"]);
    for pid_file in &pids {
        assert!(!is_running(pid_file), "{}", pid_file.display());
    }
}

#[test]
fn a_section_that_two_guides_name_is_run_once_and_a_mark_no_shell_reads_is_a_fault() {
    let world = World::with("");
    std::fs::create_dir(world.repo().join("docs")).unwrap();
    let long = "word ".repeat(300);
    let failing = block("sh runs", "echo from the section; false");
    let document = format!(
        "# A\n\n{long}\n\n{failing}# B\n\n{}",
        block("sh runs", "exit 7")
    );
    world.put("docs/a.md", &document);
    let from = "+++\ncue = \"When.\"\npaths = [\"**\"]\nfrom = \"docs/a.md#a\"\n+++\n";
    world.put("guides/top.md", from);
    world.put("guides/other.md", from);
    let ran = world.asks(&["check", "--run"]);
    let said = String::from_utf8(ran.stderr).unwrap();
    let told = "guides/other.md: a block from docs/a.md marked runs must work";
    assert!(said.contains(told), "{said}");
    assert_eq!(said.matches("must work").count(), 1, "{said}");
    world.says(&block("python runs", "pass"));
    let refused = world.asks(&["check"]);
    assert!(!refused.status.success(), "{refused:?}");
}
