use facts::{Kind, Part};

const WORKSPACE: &str = "Cargo.toml";

pub const PARTS: &[Part] = &[
    guides::PART,
    Part::of(
        Kind::Instructions,
        &["crates/harness/src/rules.rs", "crates/harness/src/rules/**"],
    ),
    Part::of(
        Kind::Guard,
        &[
            ".claude/settings.json",
            ".codex/hooks.json",
            "crates/guards/src/**",
            "crates/harness/hook.sh",
            "crates/harness/src/{guarded,left_to_wf,offered}.rs",
            "crates/harness/src/{guarded,left_to_wf,offered}/**",
            "crates/wf/src/factory/file_guards.rs",
            "crates/wf/src/guard.rs",
            "crates/wf/src/guard/**",
        ],
    ),
    Part::of(
        Kind::Check,
        &[
            ".cargo/config.toml",
            "{clippy,.clippy,rustfmt,.rustfmt,rust-toolchain}.toml",
            "crates/harness/src/{chosen_tests,owner_checks}.rs",
            "crates/harness/src/chosen_tests/**",
            "xtask/[!C]*.toml",
            "xtask/src/**",
        ],
    ),
    Part::of(Kind::Check, &[WORKSPACE]).taking_only(lint_tables),
    Part::of(
        Kind::Job,
        &[
            "crates/harness/src/main.rs",
            "crates/harness/src/test_target.rs",
            "crates/harness/src/test_target/**",
        ],
    ),
    Part::of(
        Kind::Tool,
        &[
            ".codex/config.toml",
            ".mcp.json",
            "crates/facts/src/search/tool.rs",
            "crates/guides/src/{ask,correction}.rs",
            "crates/harness/mcp.sh",
            "crates/harness/src/experiment/tried.rs",
            "crates/harness/src/{defect_reports,plan_first,splitting,tell_owner}.rs",
            "crates/harness/src/{defect_reports,plan_first,splitting}/**",
            "crates/wf/src/mcp.rs",
            "crates/wf/src/mcp/**",
            "crates/wf/src/{asked_review,failed_before,needed_checks,new_tests}.rs",
            "crates/wf/src/kept_answers.rs",
            "crates/wf/src/{kept_answers,script_tools}/**",
            "crates/wf/src/{owner_take,person_command,review_findings,script_tools,verified,wish}.rs",
        ],
    ),
];

fn lint_tables(manifest: &str) -> String {
    match manifest.parse::<toml::Table>() {
        Ok(manifest) => manifest
            .get("workspace")
            .and_then(|workspace| workspace.get("lints"))
            .map(toml::Value::to_string)
            .unwrap_or_default(),
        Err(_) => manifest.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use wf::anyhow::{self, Context};

    use super::{PARTS, WORKSPACE, lint_tables};
    use crate::judge_changes::deciding_files;

    const DEFINES_WHAT_IS_SERVED: [&str; 3] = ["-> Guard", "SessionTool", "HarnessTool"];
    const IS_ONLY_THE_TYPE: [&str; 2] = ["struct ", "impl "];
    const DRAFTS_A_GUARD_AND_SERVES_NONE: &str = "crates/mining/src/fix/pieces.rs";

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn tracked(paths: &[String]) -> anyhow::Result<Vec<String>> {
        let listed = Command::new("git")
            .args(["ls-files", "-z", "--"])
            .args(paths)
            .current_dir(root())
            .output()?;
        anyhow::ensure!(listed.status.success(), "git ls-files failed: {listed:?}");
        Ok(String::from_utf8(listed.stdout)?
            .split_terminator('\0')
            .map(str::to_owned)
            .collect())
    }

    fn table_in(folder: &str) -> anyhow::Result<toml::Table> {
        let manifest = root().join(folder).join("Cargo.toml");
        Ok(std::fs::read_to_string(manifest)?.parse()?)
    }

    fn folders_built_into_the_factory() -> anyhow::Result<BTreeSet<String>> {
        let workspace = table_in("")?;
        let shared = workspace["workspace"]["dependencies"]
            .as_table()
            .context("the workspace lists its dependencies")?;
        let mut found = BTreeSet::new();
        let mut unread = vec![String::from("crates/harness")];
        while let Some(folder) = unread.pop() {
            let manifest = table_in(&folder)?;
            let named = manifest.get("dependencies").and_then(|all| all.as_table());
            let in_the_workspace = named
                .into_iter()
                .flat_map(toml::Table::keys)
                .filter_map(|name| shared.get(name)?.get("path")?.as_str());
            found.insert(folder);
            unread.extend(
                in_the_workspace
                    .filter(|path| !found.contains(*path))
                    .map(str::to_owned),
            );
        }
        Ok(found)
    }

    fn defines_what_is_served(source: &str) -> bool {
        DEFINES_WHAT_IS_SERVED.iter().any(|written| {
            source.match_indices(written).any(|(at, _)| {
                let after = &source[at + written.len()..];
                let opens = after.starts_with(" {") && !after.starts_with(" {{");
                let is_only_the_type = IS_ONLY_THE_TYPE
                    .iter()
                    .any(|before| source[..at].ends_with(before));
                opens && !is_only_the_type && !is_in_a_test(source, at + written.len())
            })
        })
    }

    fn is_in_a_test(source: &str, name_ends: usize) -> bool {
        let (before, after) = source.split_at(name_ends);
        proof::differ_only_in_tests(source, &format!("{before}Renamed{after}"))
    }

    #[test]
    fn a_tool_made_only_inside_a_test_module_is_not_served() {
        let tool = "fn lamp() -> SessionTool { SessionTool { name } }";
        let in_a_test = format!("fn a() {{}}\n#[cfg(test)]\nmod tests {{ {tool} }}\n");
        assert!(!defines_what_is_served(&in_a_test));
        assert!(defines_what_is_served(tool));
        assert!(defines_what_is_served(&format!("{tool}\n{in_a_test}")));
    }

    fn posts_an_issue(source: &str) -> bool {
        let compact = source.split_whitespace().collect::<String>();
        let command = compact.contains(r#""issue","create""#)
            || compact.contains(r#""issue","new""#)
            || compact.contains(r#""issue").arg("create""#);
        let api = compact.contains(r#""api""#)
            && (compact.contains("/issues\"") || compact.contains(r#"path("issues")"#))
            && (compact.contains("POST") || compact.contains("title="));
        let script = !compact.contains(".map(Example::runs)")
            && (compact.contains("ghissuecreate")
                || compact.contains("ghapi")
                    && compact.contains("/issues")
                    && compact.contains("POST"));
        command || api || script || compact.contains("createIssue(")
    }

    #[test]
    fn only_the_tracker_writer_posts_an_issue() -> anyhow::Result<()> {
        for call in [
            r#"gh.run(root, &["issue", "create", "--title", title])"#,
            r#"let path = format!("repos/{repo}/issues"); gh.run(root, &["api", "-X", "POST", &path])"#,
            r#"gh.run(root, &["api", "repos/o/r/issues", "-f", "title=hello"])"#,
            "mutation { createIssue(input: $issue) }",
        ] {
            assert!(posts_an_issue(call), "Recognize the issue write in {call}");
        }
        let sources: Vec<_> = folders_built_into_the_factory()?
            .iter()
            .map(|folder| format!("{folder}/src/*.rs"))
            .collect();
        let mut writers = Vec::new();
        for file in tracked(&sources)? {
            if proof::is_test_file(Path::new(&file)) {
                continue;
            }
            let source = std::fs::read_to_string(root().join(&file))?;
            if !posts_an_issue(&source) {
                continue;
            }
            for function in source.split("fn ").filter(|body| posts_an_issue(body)) {
                let changed = source.replacen(function, &format!("changed_{function}"), 1);
                if !proof::differ_only_in_tests(&source, &changed) {
                    let name = function.split('(').next().unwrap_or_default();
                    writers.push(format!("{file}::{name}"));
                }
            }
        }
        assert_eq!(
            writers,
            [
                "crates/harness/src/intake/issues.rs::create_draft",
                "crates/harness/src/intake/issues.rs::create",
            ],
            "Create issues through intake::issues::Writer so a session without write access keeps a local draft"
        );
        Ok(())
    }

    #[test]
    fn every_glob_of_the_harness_still_names_a_file() -> anyhow::Result<()> {
        let of_no_file = facts::harness::globs_of_no_file(PARTS, &tracked(&[])?)?;
        assert!(
            of_no_file.is_empty(),
            "no file has these paths, so facts harness no longer sees the pieces they named: give their new paths in crates/harness/src/harness_parts.rs, and keep the old ones beside them in one glob: {of_no_file:?}"
        );
        Ok(())
    }

    #[test]
    fn every_file_that_defines_a_tool_or_guard_of_this_factory_is_a_piece() -> anyhow::Result<()> {
        let sources: Vec<String> = folders_built_into_the_factory()?
            .iter()
            .map(|folder| format!("{folder}/src/*.rs"))
            .collect();
        let mut defining = Vec::new();
        for file in tracked(&sources)? {
            let is_served = !proof::is_test_file(Path::new(&file))
                && file != DRAFTS_A_GUARD_AND_SERVES_NONE
                && defines_what_is_served(&std::fs::read_to_string(root().join(&file))?);
            if is_served {
                defining.push(file);
            }
        }
        for known in [
            "crates/guides/src/ask.rs",
            "crates/guards/src/no_verify.rs",
            "crates/wf/src/needed_checks.rs",
        ] {
            assert!(
                defining.iter().any(|file| file == known),
                "{known} defines a tool or guard and was not found: correct DEFINES_WHAT_IS_SERVED"
            );
        }
        let unlisted = facts::harness::files_in_no_part(PARTS, &defining)?;
        assert!(
            unlisted.is_empty(),
            "these files define a tool or guard, and facts harness would not see their words change: add each to its kind in PARTS in crates/harness/src/harness_parts.rs: {unlisted:?}"
        );
        Ok(())
    }

    #[test]
    fn every_file_at_the_top_that_judges_the_work_is_a_piece() -> anyhow::Result<()> {
        let judging: Vec<String> = deciding_files()
            .map_err(anyhow::Error::msg)?
            .patterns()
            .iter()
            .map(|pattern| format!(":(top,glob){pattern}"))
            .collect();
        let mut judging = tracked(&judging)?;
        judging.retain(|file| !file.contains('/'));
        assert!(judging.iter().any(|file| file == WORKSPACE), "{judging:?}");
        let unlisted = facts::harness::files_in_no_part(PARTS, &judging)?;
        assert!(
            unlisted.is_empty(),
            "JUDGE_PATHS in crates/harness/src/judge_changes.rs says these judge the work, and facts harness would not see them change: add them as Kind::Check to PARTS in crates/harness/src/harness_parts.rs: {unlisted:?}"
        );
        Ok(())
    }

    #[test]
    fn the_workspaces_own_manifest_has_lint_tables_to_take() -> anyhow::Result<()> {
        let taken = lint_tables(&std::fs::read_to_string(root().join(WORKSPACE))?);
        assert!(
            taken.contains("unwrap_used") && !taken.contains("anyhow"),
            "{taken}"
        );
        Ok(())
    }
}
