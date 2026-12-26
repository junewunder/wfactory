#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::{git, make_an_empty_state, succeeds, wfactory};
use wf::{Value, json};

const SECRET: &str = "zq81-token-of-nobody";
const PERSON: &str = "Quillon";
const BRANCH: &str = "quillon/leave-vexley";
const UNTRACKED: &str = "notes/vexley-pay.md";
const ON_THE_BRANCH: &str = "src/vexley.rs";
const TRACKED: &str = "src/greet.rs";
const GUIDE: &str = "greet";
const GUARD: &str = "no-verify";
const WEEK: &str = "2026-W02";
const FIGURES: &str = "figures.json";

struct Checkout {
    dir: tempfile::TempDir,
    config: tempfile::TempDir,
}

impl Checkout {
    fn with_sessions(count: usize) -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            config: tempfile::tempdir().unwrap(),
        };
        let root = checkout.root();
        git(&root, &["init", "-q", "-b", "main"]);
        checkout.lands(&[
            (".gitignore", "/.wf\n"),
            (TRACKED, ""),
            (&format!("guides/{GUIDE}.md"), "Greet everyone."),
        ]);
        git(&root, &["switch", "-q", "-c", BRANCH]);
        checkout.lands(&[
            (ON_THE_BRANCH, ""),
            (&format!("guides/{PERSON}.md"), "Mine."),
        ]);
        checkout.write(&[(UNTRACKED, "")]);
        make_an_empty_state(&checkout.state());
        checkout.log_what_hooks_told(count);
        let folder = checkout
            .config
            .path()
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&root));
        std::fs::create_dir_all(&folder).unwrap();
        for n in 0..count {
            let session = session(n);
            let text = transcript(&session, &root, n);
            std::fs::write(folder.join(format!("{session}.jsonl")), text).unwrap();
        }
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn state(&self) -> PathBuf {
        self.root().join(".wf")
    }

    fn write(&self, files: &[(&str, &str)]) {
        for (name, text) in files {
            let file = self.root().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
    }

    fn lands(&self, files: &[(&str, &str)]) {
        self.write(files);
        git(&self.root(), &["add", "--all"]);
        git(&self.root(), &["commit", "-q", "-m", "land"]);
    }

    fn log_what_hooks_told(&self, count: usize) {
        let (layer, guard) = logdb::open(
            &wf::log_path(&self.state()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, || {
            for session in (0..count).map(session) {
                let session = session.as_str();
                drop(tracing::info_span!("hook", session).entered());
                for guard in [GUARD, PERSON, SECRET] {
                    tracing::info!(name: "guard.fired", session, guard, "guard.fired");
                }
                for guide in [GUIDE, PERSON, BRANCH] {
                    tracing::info!(name: "guide.delivered", session, guide, "guide.delivered");
                }
            }
        });
        drop(guard);
    }

    fn export(&self, more: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .args(["facts", "export", "--to"])
            .args(more)
            .current_dir(self.root())
            .env(lane::CONFIG_DIR_VAR, self.config.path());
        command
    }

    fn exported(&self) -> (String, String) {
        let said = succeeds(self.export(&[FIGURES])).stdout;
        let file = std::fs::read_to_string(self.root().join(FIGURES)).unwrap();
        (String::from_utf8(said).unwrap(), file)
    }

    fn private(&self) -> Vec<String> {
        [
            SECRET,
            PERSON,
            BRANCH,
            UNTRACKED,
            ON_THE_BRANCH,
            "vexley",
            "quillon",
        ]
        .map(String::from)
        .into_iter()
        .chain([self.root().display().to_string()])
        .collect()
    }
}

fn session(n: usize) -> String {
    format!("{PERSON}-{n}")
}

fn transcript(session: &str, root: &Path, n: usize) -> String {
    let edit = |file: &str| {
        let file = root.join(file);
        (
            "Edit",
            json!({"file_path": file, "old_string": SECRET, "new_string": PERSON}),
        )
    };
    let bash = |command: String| ("Bash", json!({"command": command}));
    let calls = [
        edit(TRACKED),
        edit(UNTRACKED),
        edit(ON_THE_BRANCH),
        (
            "Edit",
            json!({"file_path": format!("/home/{PERSON}/ledger.md")}),
        ),
        bash(format!("deploy --token {SECRET} --as {PERSON}")),
        bash(format!("git switch {BRANCH}")),
        ("mcp__wf__run_check", json!({"check": "xtask_lint"})),
        ("mcp__wf__run_check", json!({"check": BRANCH})),
        ("mcp__wf__start_job", json!({"name": "build"})),
        ("mcp__wf__start_job", json!({"name": PERSON})),
        ("mcp__wf__quillon_tool", json!({"for": PERSON})),
        ("mcp__vexley__pay", json!({"for": PERSON})),
    ];
    let mut lines = vec![json!({"type": "user", "message": {"content": SECRET}})];
    for (at, (tool, input)) in calls.iter().enumerate() {
        let id = format!("c{at}");
        let model = if at == 0 { PERSON } else { "claude-opus-5-6" };
        lines.push(json!({"type": "assistant", "message": {
            "id": format!("r{at}"), "model": model, "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]
        }}));
        lines.push(json!({
            "type": "user",
            "message": {"content": [{
                "type": "tool_result", "tool_use_id": id, "is_error": false, "content": SECRET
            }]},
            "toolUseResult": {"stdout": SECRET, "stderr": "", "interrupted": false}
        }));
    }
    lines
        .into_iter()
        .enumerate()
        .map(|(at, mut line)| {
            line["uuid"] = json!(format!("line-{at}"));
            line["sessionId"] = json!(session);
            line["version"] = json!(PERSON);
            line["gitBranch"] = json!(BRANCH);
            line["cwd"] = json!(root);
            line["entrypoint"] = json!("cli");
            line["timestamp"] = json!(format!("2026-01-{:02}T03:17:{at:02}Z", 5 + n % 7));
            format!("{line}\n")
        })
        .collect()
}

fn of(file: &str, figure: &str) -> Vec<(String, u64)> {
    let file: Value = serde_json::from_str(file).unwrap();
    file["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["figure"] == figure)
        .map(|row| {
            assert_eq!(row["week"], WEEK);
            let of = row["of"].as_str().unwrap_or_default().to_owned();
            (of, row["sessions"].as_u64().unwrap())
        })
        .collect()
}

#[test]
fn private_words_everywhere_in_the_sessions_reach_neither_the_file_nor_what_is_told_of_it() {
    let checkout = Checkout::with_sessions(5);
    let (said, file) = checkout.exported();
    let told = said.replace(FIGURES, "");
    for private in checkout.private() {
        for (what, text) in [("the file", &file), ("what is told", &told)] {
            assert!(!text.contains(&private), "{private} is in {what}: {text}");
        }
    }
    for (figure, names) in [
        ("sessions", vec![""]),
        ("sessions_by_starter", vec!["person"]),
        ("sessions_by_app", vec!["claude-code"]),
        ("sessions_by_model", vec!["claude-opus-5-6"]),
        ("guards_fired", vec![GUARD]),
        ("guides_given", vec![GUIDE]),
        ("tools_called", vec!["run_check", "start_job"]),
        ("checks_asked_for", vec!["xtask_lint"]),
        ("jobs_asked_for", vec!["build"]),
        ("files_edited", vec![TRACKED]),
    ] {
        let expected: Vec<(String, u64)> = names.iter().map(|name| ((*name).into(), 5)).collect();
        assert_eq!(of(&file, figure), expected, "{figure} in {file}");
    }
    let frictions = of(&file, "frictions");
    assert!(!frictions.is_empty(), "{file}");
    for (name, _) in frictions {
        let (_, hash) = name.split_once(':').unwrap();
        assert!(
            hash.len() == 8 && hash.bytes().all(|digit| digit.is_ascii_hexdigit()),
            "{name}"
        );
    }
}

#[test]
fn every_field_and_figure_of_the_file_is_described_in_its_head() {
    let (_, file) = Checkout::with_sessions(5).exported();
    let file: Value = serde_json::from_str(&file).unwrap();
    let figures = file["head"]["figures"].as_array().unwrap();
    for row in file["rows"].as_array().unwrap() {
        for field in row.as_object().unwrap().keys() {
            let described = file["head"]["fields"][field].as_str();
            assert!(described.is_some_and(|words| !words.is_empty()), "{field}");
        }
        assert!(
            figures
                .iter()
                .any(|figure| figure["figure"] == row["figure"]),
            "{row}"
        );
    }
}

#[test]
fn four_sessions_give_no_row_and_the_same_facts_give_the_same_bytes() {
    let (said, file) = Checkout::with_sessions(4).exported();
    let read: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(read["rows"], json!([]));
    assert!(
        read["head"]["rows_left_out_for_fewer_sessions"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(said.contains("The file tells nothing about you"), "{said}");

    let checkout = Checkout::with_sessions(6);
    let (_, first) = checkout.exported();
    std::fs::remove_file(checkout.root().join(FIGURES)).unwrap();
    let (_, again) = checkout.exported();
    assert_eq!(first, again);
}

#[test]
fn what_the_file_says_about_the_person_is_told_before_it_is_written() {
    let checkout = Checkout::with_sessions(5);
    let cannot_be_written = checkout
        .export(&["no-such-folder/f.json"])
        .output()
        .unwrap();
    assert!(!cannot_be_written.status.success());
    let told = String::from_utf8(cannot_be_written.stdout).unwrap();
    for words in [
        "which files of the repository your sessions edit, and so what you work on (1 row): src/greet.rs",
        "Left out, and not told in the file: names that are on no list",
        "Nothing is sent",
    ] {
        assert!(told.contains(words), "{words:?} is not in {told}");
    }

    std::fs::write(checkout.root().join(FIGURES), "mine").unwrap();
    let refused = checkout.export(&[FIGURES]).output().unwrap();
    assert!(!refused.status.success());
    assert_eq!(refused.stdout, b"");
    let kept = std::fs::read_to_string(checkout.root().join(FIGURES)).unwrap();
    assert_eq!(kept, "mine");
}

#[test]
fn a_checkout_without_the_default_branch_names_no_file_or_guide_and_says_so() {
    let checkout = Checkout::with_sessions(5);
    git(&checkout.root(), &["branch", "-q", "-D", "main"]);
    let (said, file) = checkout.exported();
    assert_eq!(of(&file, "files_edited"), []);
    assert_eq!(of(&file, "guides_given"), []);
    assert_eq!(of(&file, "guards_fired").len(), 1);
    assert!(said.contains("has no default branch"), "{said}");
}
