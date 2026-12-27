use std::path::Path;
use std::process::Command;

use facts::Kind;
use facts::harness::Parts;
use mining::{ADDED_LINES_FORMAT, AddedLine, added_lines};
use proof::{TestAt, TestChanges, test_changes};
use serde::{Deserialize, Serialize};
use wf::DecidingFiles;

pub const GATHERED: &str = "judge-changes.txt";
pub const OBSERVED: &str = "judge_changes";
pub const NONE: &str = "none";

const JUDGE_PATHS: [&str; 10] = [
    ":(top,glob)xtask/**",
    ":(top,glob).cargo/**",
    ":(top,glob)**/Cargo.toml",
    ":(top,glob)**/clippy.toml",
    ":(top,glob)**/.clippy.toml",
    ":(top,glob)**/rustfmt.toml",
    ":(top,glob)**/.rustfmt.toml",
    ":(top,glob)rust-toolchain",
    ":(top,glob)rust-toolchain.toml",
    ":(top,glob)**/tests/snapshots/**",
];
const FROM_THE_TOP: &str = ":(top,glob)";
const CI_FILES: &str = ".github/workflows/**";
const RUST_FILES: &str = ":(top,glob)**/*.rs";
const LETS_A_LINT_PASS: [&str; 4] = ["#[allow(", "#[expect(", "#![allow(", "#![expect("];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgeChanges {
    since: String,
    commit: String,
    paths: Vec<String>,
    session_files: Option<Vec<String>>,
    lints_let_pass: Vec<AddedLine>,
    tests: Option<TestChanges>,
}

pub fn deciding_files() -> Result<DecidingFiles, String> {
    let judges = JUDGE_PATHS.map(|path| path.trim_start_matches(FROM_THE_TOP));
    DecidingFiles::new(judges.into_iter().chain([CI_FILES])).map_err(|error| error.to_string())
}

impl JudgeChanges {
    pub fn between(tree: &Path, since: &str, commit: &str) -> Result<JudgeChanges, String> {
        let listed = diff(tree, &["--name-only"], since, commit, &JUDGE_PATHS)?;
        let changed = diff(tree, &["--name-only", "-z"], since, commit, &[])?;
        let parts = Parts::with(crate::harness_parts::PARTS).map_err(|error| error.to_string())?;
        let session_files = changed
            .split_terminator('\0')
            .filter_map(|path| {
                let why = session_role(path, &parts)?;
                Some(format!("{} — {why}", path.escape_debug()))
            })
            .collect();
        let patch = diff(
            tree,
            &[&["--text"], &ADDED_LINES_FORMAT[..]].concat(),
            since,
            commit,
            &[RUST_FILES],
        )?;
        Ok(JudgeChanges {
            since: since.to_owned(),
            commit: commit.to_owned(),
            paths: listed.lines().map(String::from).collect(),
            session_files: Some(session_files),
            lints_let_pass: added_lines(&patch)?
                .into_iter()
                .filter(|added| {
                    LETS_A_LINT_PASS
                        .iter()
                        .any(|attribute| added.text.contains(attribute))
                })
                .collect(),
            tests: Some(test_changes(tree, since, commit).map_err(|error| format!("{error:#}"))?),
        })
    }

    pub fn to_text(&self) -> String {
        let sessions = self
            .session_files
            .as_ref()
            .map_or_else(String::new, |files| {
                format!(
                    "\n\nFiles that steer or start sessions:\n{}",
                    listed_or_none(files)
                )
            });
        let lints = self
            .lints_let_pass
            .iter()
            .map(|added| format!("{}:{}: {}", added.path, added.line, added.text.trim()))
            .collect::<Vec<_>>();
        format!(
            "Changes in commit {} since {}, where it meets the branch it lands on. It covers no later commit.\n\nFiles that judge it:\n{}{sessions}\n\nAdded lines that allow or expect a lint:\n{}\n{}",
            self.commit,
            self.since,
            listed_or_none(&self.paths),
            listed_or_none(&lints),
            self.tests.as_ref().map(tests_to_text).unwrap_or_default()
        )
    }
}

fn session_role(path: &str, parts: &Parts) -> Option<&'static str> {
    match path {
        "crates/harness/mcp.sh" => Some("starts the MCP server for agent apps"),
        ".mcp.json" | ".codex/config.toml" => Some("tells the app which MCP server to start"),
        "crates/harness/hook.sh" => Some("runs the harness for a session hook"),
        "crates/harness/src/main.rs" => Some("registers the worker, hooks and ground rules"),
        "crates/harness/src/worker.rs" => Some("sets the worker's allowed and denied commands"),
        "crates/harness/src/providers.rs" => Some("chooses the worker and enables Codex hooks"),
        "crates/harness/src/settle_conflict.rs" => {
            Some("starts Claude sessions and sets their permissions to resolve conflicts")
        }
        "crates/lane/src/claude.rs" | "crates/lane/src/codex.rs" => {
            Some("sets permissions when starting the worker")
        }
        "crates/lane/src/codex_hooks.rs" => Some("selects the hooks a Codex session runs"),
        "crates/wf/src/factory/hook.rs" => Some("applies guards to session calls"),
        _ if path.starts_with(".github/workflows/") => Some("defines a GitHub Actions workflow"),
        _ if path.starts_with(".claude/") => Some("can set Claude Code hooks and instructions"),
        _ if path.starts_with(".codex/") => Some("can set Codex hooks and instructions"),
        _ if proof::is_test_file(Path::new(path)) && path.ends_with(".rs") => None,
        _ if path == "crates/wf/src/hook.rs"
            || (path.starts_with("crates/wf/src/hook/") && path.ends_with(".rs")) =>
        {
            Some("reads hook events and sends decisions back to the app")
        }
        _ => match parts.of(path)?.kind {
            Kind::Guard => Some("decides which calls a session may make"),
            Kind::Guide => Some("guides sessions working on the files it names"),
            Kind::Instructions => Some("gives instructions to the agent"),
            _ => None,
        },
    }
}

fn tests_to_text(tests: &TestChanges) -> String {
    let named = |test: &TestAt| format!("{}: {}", test.file, test.name);
    let files = tests.removed_files.iter().map(|removed| {
        let held = match removed.tests {
            1 => String::from("1 test"),
            many => format!("{many} tests"),
        };
        format!("{}, which held {held}", removed.file)
    });
    let moved = tests
        .moved
        .iter()
        .map(|moved| format!("{}, now {}", named(&moved.from), named(&moved.to)));
    [
        ("Test files removed", files.collect::<Vec<_>>()),
        ("Tests removed", tests.removed.iter().map(named).collect()),
        (
            "Tests newly marked #[ignore]",
            tests.newly_ignored.iter().map(named).collect(),
        ),
        ("Tests moved or renamed", moved.collect()),
    ]
    .map(|(what, items)| format!("\n{what}:\n{}\n", listed_or_none(&items)))
    .concat()
}

fn listed_or_none(items: &[String]) -> String {
    if items.is_empty() {
        return NONE.to_owned();
    }
    items
        .iter()
        .map(|item| format!("- {item}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn diff(
    tree: &Path,
    shown_as: &[&str],
    since: &str,
    commit: &str,
    paths: &[&str],
) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(tree)
        .args(["-c", "core.quotePath=false", "diff"])
        .args(["--no-renames", "--no-color", "--no-ext-diff"])
        .args(["--no-textconv", "--no-relative"])
        .args(shown_as)
        .args([since, commit, "--"])
        .args(paths)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git cannot compare {since} with {commit}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use wf::anyhow::{Error, Result, ensure};

    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        base: String,
    }

    impl Fixture {
        fn new() -> Result<Fixture> {
            let mut fixture = Fixture {
                dir: tempfile::tempdir()?,
                base: String::new(),
            };
            fixture.git(&["init", "-q", "-b", "main"])?;
            fixture.base = fixture.commits(&[
                ("xtask/src/main.rs", "fn main() {}\n"),
                ("crates/lane/src/lib.rs", "fn lane() {}\n"),
            ])?;
            fixture.git(&["switch", "-qc", "candidate"])?;
            Ok(fixture)
        }

        fn git(&self, args: &[&str]) -> Result<String> {
            let output = Command::new("git")
                .current_dir(self.dir.path())
                .args(["-c", "user.name=test"])
                .args(["-c", "user.email=test@example.invalid"])
                .args(args)
                .output()?;
            ensure!(output.status.success(), "git {args:?}: {output:?}");
            Ok(String::from_utf8(output.stdout)?.trim().to_owned())
        }

        fn commits(&self, files: &[(&str, &str)]) -> Result<String> {
            for (file, content) in files {
                let path = self.dir.path().join(file);
                std::fs::create_dir_all(path.parent().unwrap_or(self.dir.path()))?;
                std::fs::write(path, content)?;
            }
            self.git(&["add", "-A"])?;
            self.git(&["commit", "-qm", "change"])?;
            self.git(&["rev-parse", "HEAD"])
        }

        fn changes(&self, commit: &str) -> Result<JudgeChanges> {
            JudgeChanges::between(self.dir.path(), &self.base, commit).map_err(Error::msg)
        }

        fn lints(&self, commit: &str) -> Result<Vec<String>> {
            Ok(self
                .changes(commit)?
                .lints_let_pass
                .iter()
                .map(|added| format!("{}:{}:{}", added.path, added.line, added.text))
                .collect())
        }
    }

    #[test]
    fn every_kind_of_judge_file_is_listed_and_no_other() -> Result<()> {
        let fixture = Fixture::new()?;
        let judges = [
            ".cargo/config.toml",
            "Cargo.toml",
            "clippy.toml",
            "crates/lane/Cargo.toml",
            "crates/lane/clippy.toml",
            "crates/wf/tests/snapshots/status.json",
            "rust-toolchain.toml",
            "rustfmt.toml",
            "xtask/src/main.rs",
            "xtask/src/nested/lint.rs",
        ];
        let others = ["README.md", "crates/lane/src/lib.rs", "crates/xtask/src.rs"];
        let all: Vec<(&str, &str)> = judges
            .iter()
            .chain(&others)
            .map(|file| (*file, "changed\n"))
            .collect();
        let commit = fixture.commits(&all)?;
        assert_eq!(fixture.changes(&commit)?.paths, judges);
        fixture.git(&["rm", "-q", "xtask/src/main.rs"])?;
        let removed = fixture.commits(&[])?;
        assert!(
            fixture
                .changes(&removed)?
                .paths
                .contains(&String::from("xtask/src/main.rs")),
            "List a judge file the candidate deleted"
        );
        Ok(())
    }

    #[test]
    fn a_removed_denial_a_new_hook_and_a_changed_launcher_each_say_why_they_matter() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let worker = "crates/harness/src/worker.rs";
        let launcher = "crates/harness/mcp.sh";
        fixture.base = fixture.commits(&[
            (worker, "const DENIED: &[&str] = &[\"push\", \"merge\"];\n"),
            (launcher, "exec server\n"),
        ])?;
        let commit = fixture.commits(&[
            (worker, "const DENIED: &[&str] = &[\"push\"];\n"),
            (launcher, "exec other-server\n"),
            (".claude/hooks/before call.sh", "echo checking\n"),
            ("crates/harness/src/landings.rs", "fn report() {}\n"),
        ])?;
        let text = fixture.changes(&commit)?.to_text();
        assert!(
            text.contains(
                "Files that judge it:\nnone\n\nFiles that steer or start sessions:\n\
                - .claude/hooks/before call.sh — can set Claude Code hooks and instructions\n\
                - crates/harness/mcp.sh — starts the MCP server for agent apps\n\
                - crates/harness/src/worker.rs — sets the worker's allowed and denied commands\n\nAdded lines"
            ),
            "List only the session files with their roles, apart from the judge files: {text}"
        );
        Ok(())
    }

    #[test]
    fn the_old_names_of_deleted_and_renamed_session_files_are_still_listed() -> Result<()> {
        let mut fixture = Fixture::new()?;
        fixture.base =
            fixture.commits(&[("AGENTS.md", "Check the result\n"), (".mcp.json", "{}\n")])?;
        fixture.git(&["mv", "AGENTS.md", "notes.md"])?;
        fixture.git(&["rm", "-q", ".mcp.json"])?;
        let commit = fixture.commits(&[])?;
        let text = fixture.changes(&commit)?.to_text();
        assert!(
            text.contains(
                "Files that steer or start sessions:\n\
                - .mcp.json — tells the app which MCP server to start\n\
                - AGENTS.md — gives instructions to the agent\n\n"
            ),
            "Check both sides of a rename and keep deleted paths: {text}"
        );
        Ok(())
    }

    #[test]
    fn session_files_include_guard_sources_app_settings_workflows_and_nested_instructions()
    -> Result<()> {
        let fixture = Fixture::new()?;
        let files = [
            ".codex/config.toml",
            ".codex/hooks.json",
            ".github/workflows/check.yml",
            "CLAUDE.md",
            "crates/a/AGENTS.md",
            "crates/harness/hook.sh",
            "crates/harness/src/guarded.rs",
            "crates/harness/src/guarded/merging.rs",
            "crates/harness/src/left_to_wf.rs",
            "crates/harness/src/offered.rs",
            "crates/harness/src/rules.rs",
            "crates/harness/src/settle_conflict.rs",
            "crates/wf/src/hook.rs",
            "crates/wf/src/hook/claude_code.rs",
            "guides/unit-program.md",
        ];
        let commit = fixture.commits(&files.map(|file| (file, "\n")))?;
        let text = fixture.changes(&commit)?.to_text();
        for file in files {
            assert!(
                text.contains(&format!("- {file} — ")),
                "Explain {file}: {text}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_session_with_no_unit_hears_of_the_same_files_and_of_ci() -> Result<()> {
        let files = deciding_files().map_err(Error::msg)?;
        let named = files.patterns();
        assert_eq!(named.len(), JUDGE_PATHS.len() + 1);
        assert!(named.iter().all(|path| !path.starts_with(':')), "{named:?}");
        Ok(())
    }

    #[test]
    fn only_added_lines_that_let_a_lint_pass_are_listed_with_where_they_are() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let old = "#[allow(dead_code)]\nfn old() {}\n";
        fixture.base = fixture.commits(&[("crates/a/src/lib.rs", old)])?;
        let commit = fixture.commits(&[
            (
                "crates/a/src/lib.rs",
                "#![allow(unused)]\n#[allow(dead_code)]\nfn old() {}\n#[expect(\n    dead_code\n)]\nfn new() {}",
            ),
            (
                "crates/a/src/with space.rs",
                "++ not a header\n#[allow(dead_code)]\n",
            ),
            ("notes.md", "#[allow(dead_code)]\n"),
        ])?;
        assert_eq!(
            fixture.lints(&commit)?,
            [
                "crates/a/src/lib.rs:1:#![allow(unused)]",
                "crates/a/src/lib.rs:4:#[expect(",
                "crates/a/src/with space.rs:2:#[allow(dead_code)]",
            ]
        );
        let kept = fixture.commits(&[("crates/a/src/lib.rs", "fn old() {}\n")])?;
        assert_eq!(
            fixture.lints(&kept)?,
            ["crates/a/src/with space.rs:2:#[allow(dead_code)]"],
            "Leave out an attribute the candidate removed"
        );
        Ok(())
    }

    #[test]
    fn neither_the_candidates_attributes_nor_the_owners_git_settings_hide_a_line() -> Result<()> {
        let fixture = Fixture::new()?;
        for (setting, value) in [
            ("diff.noprefix", "true"),
            ("diff.context", "5"),
            ("diff.external", "false"),
            ("color.ui", "always"),
        ] {
            fixture.git(&["config", setting, value])?;
        }
        let commit = fixture.commits(&[
            (".gitattributes", "*.rs binary\n"),
            (
                "crates/lane/src/lib.rs",
                "fn lane() {}\n#[allow(dead_code)]\nfn more() {}\n",
            ),
        ])?;
        assert_eq!(
            fixture.lints(&commit)?,
            ["crates/lane/src/lib.rs:2:#[allow(dead_code)]"]
        );
        Ok(())
    }

    #[test]
    fn a_judge_file_changed_before_the_last_commit_is_listed_and_the_landing_branchs_own_is_not()
    -> Result<()> {
        let fixture = Fixture::new()?;
        fixture.commits(&[("xtask/src/main.rs", "fn main() { }\n")])?;
        fixture.git(&["switch", "-q", "main"])?;
        fixture.commits(&[("clippy.toml", "\n")])?;
        fixture.git(&["switch", "-q", "candidate"])?;
        fixture.git(&["merge", "-q", "--no-edit", "main"])?;
        let last = fixture.commits(&[("crates/lane/src/lib.rs", "fn lane() { }\n")])?;
        fixture.git(&["update-ref", "refs/remotes/origin/main", "main"])?;
        let since = lane::Repo::new(fixture.dir.path()).own_changes_start(&fixture.base, &last)?;
        let changes =
            JudgeChanges::between(fixture.dir.path(), &since, &last).map_err(Error::msg)?;
        assert_eq!(changes.paths, ["xtask/src/main.rs"]);
        Ok(())
    }

    #[test]
    fn a_candidate_that_changed_nothing_that_judges_it_reads_none_for_each_list() -> Result<()> {
        let fixture = Fixture::new()?;
        let commit = fixture.commits(&[
            ("crates/lane/src/lib.rs", "fn lane() { }\n"),
            ("crates/harness/src/landings.rs", "fn report() {}\n"),
            ("crates/harness/src/rules/tests.rs", "fn helper() {}\n"),
            ("crates/wf/src/hook/codex/tests.rs", "fn helper() {}\n"),
            ("crates/wf/src/hook/codex/fixtures.json", "{}\n"),
        ])?;
        let text = fixture.changes(&commit)?.to_text();
        assert!(
            text.ends_with(&format!(
                "Files that judge it:\nnone\n\nFiles that steer or start sessions:\nnone\n\nAdded lines that allow or expect a lint:\nnone\n{NO_TEST_LOST}"
            )),
            "{text}"
        );
        Ok(())
    }

    const NO_TEST_LOST: &str = "\nTest files removed:\nnone\n\nTests removed:\nnone\n\nTests newly marked #[ignore]:\nnone\n\nTests moved or renamed:\nnone\n";

    fn tests(names: &[&str]) -> String {
        names
            .iter()
            .map(|name| format!("#[test]\nfn {name}() {{ assert!({name:?}.len() > 1); }}\n"))
            .collect()
    }

    #[test]
    fn a_deleted_an_ignored_and_a_moved_test_are_each_listed_by_name_and_file() -> Result<()> {
        let mut fixture = Fixture::new()?;
        fixture.base = fixture.commits(&[
            (
                "crates/a/tests/it.rs",
                &tests(&["deleted", "skipped", "moved", "kept"]),
            ),
            ("crates/a/src/lib.rs", "fn a() {}\n"),
        ])?;
        let commit = fixture.commits(&[
            (
                "crates/a/tests/it.rs",
                &format!(
                    "#[ignore = \"slow\"]\n{}{}",
                    tests(&["skipped"]),
                    tests(&["kept"])
                ),
            ),
            (
                "crates/a/src/lib.rs",
                &format!(
                    "fn a() {{}}\n#[cfg(test)]\nmod tests {{\n{}}}\n",
                    tests(&["moved"])
                ),
            ),
        ])?;
        let text = fixture.changes(&commit)?.to_text();
        assert!(
            text.ends_with(
                "\nTest files removed:\nnone\n\nTests removed:\n- crates/a/tests/it.rs: deleted\n\nTests newly marked #[ignore]:\n- crates/a/tests/it.rs: skipped\n\nTests moved or renamed:\n- crates/a/tests/it.rs: moved, now crates/a/src/lib.rs: tests::moved\n"
            ),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn a_removed_test_is_named_when_another_takes_its_place_in_the_file() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let file = "crates/a/tests/it.rs";
        fixture.base = fixture.commits(&[(file, &tests(&["old", "kept"]))])?;
        let commit = fixture.commits(&[(file, &tests(&["new", "kept"]))])?;
        let text = fixture.changes(&commit)?.to_text();
        assert!(
            text.contains("\nTests removed:\n- crates/a/tests/it.rs: old\n\n"),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn a_removed_test_file_is_listed_with_how_many_tests_it_held() -> Result<()> {
        let mut fixture = Fixture::new()?;
        fixture.base = fixture.commits(&[
            ("crates/a/tests/it.rs", &tests(&["one", "two"])),
            ("crates/a/tests/support.rs", "pub fn helps() {}\n"),
        ])?;
        fixture.git(&["rm", "-qr", "crates/a/tests"])?;
        let commit = fixture.commits(&[])?;
        let text = fixture.changes(&commit)?.to_text();
        assert!(
            text.contains(
                "\nTest files removed:\n- crates/a/tests/it.rs, which held 2 tests\n\nTests removed:\n- crates/a/tests/it.rs: one\n- crates/a/tests/it.rs: two\n\n"
            ),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn a_test_ignored_where_it_moved_to_is_listed_as_both() -> Result<()> {
        let mut fixture = Fixture::new()?;
        fixture.base = fixture.commits(&[("tests/a.rs", &tests(&["one", "stays"]))])?;
        let commit = fixture.commits(&[
            ("tests/a.rs", &tests(&["stays"])),
            ("tests/b.rs", &format!("#[ignore]\n{}", tests(&["one"]))),
        ])?;
        let text = fixture.changes(&commit)?.to_text();
        assert!(
            text.ends_with(
                "\nTests removed:\nnone\n\nTests newly marked #[ignore]:\n- tests/b.rs: one\n\nTests moved or renamed:\n- tests/a.rs: one, now tests/b.rs: one\n"
            ),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn a_candidate_that_only_adds_tests_reads_none() -> Result<()> {
        let mut fixture = Fixture::new()?;
        fixture.base = fixture.commits(&[("tests/a.rs", &tests(&["one"]))])?;
        let commit = fixture.commits(&[
            (
                "tests/a.rs",
                &format!("{}#[ignore]\n{}", tests(&["zero", "one"]), tests(&["two"])),
            ),
            ("tests/b.rs", &tests(&["one"])),
        ])?;
        let text = fixture.changes(&commit)?.to_text();
        assert!(text.ends_with(NO_TEST_LOST), "{text}");
        Ok(())
    }

    #[test]
    fn a_source_that_is_not_utf_8_is_read_all_the_same() -> Result<()> {
        let mut fixture = Fixture::new()?;
        let path = fixture.dir.path().join("latin.rs");
        let source = [b"// caf\xe9\n".as_slice(), tests(&["one"]).as_bytes()].concat();
        std::fs::write(&path, source)?;
        fixture.base = fixture.commits(&[])?;
        std::fs::write(&path, b"// caf\xe9\n")?;
        let commit = fixture.commits(&[])?;
        let text = fixture.changes(&commit)?.to_text();
        assert!(
            text.contains("\nTests removed:\n- latin.rs: one\n"),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn a_list_journaled_before_tests_were_read_claims_nothing_about_them() -> Result<()> {
        let journaled: JudgeChanges = serde_json::from_value(wf::json!({
            "since": "a", "commit": "b", "paths": [], "lints_let_pass": []
        }))?;
        let text = journaled.to_text();
        assert!(
            !text.contains("Files that steer or start sessions"),
            "{text}"
        );
        assert!(text.ends_with("expect a lint:\nnone\n"), "{text}");
        Ok(())
    }
}
