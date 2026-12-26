use facts::{Kind, Part};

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
            "crates/wf/src/guard.rs",
            "crates/wf/src/guard/**",
        ],
    ),
    Part::of(
        Kind::Check,
        &[
            ".cargo/config.toml",
            "clippy.toml",
            "crates/harness/src/{chosen_tests,owner_checks}.rs",
            "crates/harness/src/chosen_tests/**",
            "xtask/*.toml",
            "xtask/src/**",
        ],
    ),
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
            "crates/harness/mcp.sh",
            "crates/harness/src/experiment/tried.rs",
            "crates/harness/src/{defect_reports,plan_first,splitting,tell_owner}.rs",
            "crates/harness/src/{defect_reports,plan_first,splitting}/**",
            "crates/wf/src/mcp.rs",
            "crates/wf/src/mcp/**",
        ],
    ),
];

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use wf::anyhow;

    use super::PARTS;

    #[test]
    fn every_glob_of_the_harness_still_names_a_file() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let listed = Command::new("git")
            .args(["ls-files", "-z"])
            .current_dir(root)
            .output()?;
        let files: Vec<String> = String::from_utf8(listed.stdout)?
            .split('\0')
            .map(str::to_owned)
            .collect();
        let of_no_file = facts::harness::globs_of_no_file(PARTS, &files)?;
        assert!(
            of_no_file.is_empty(),
            "no file has these paths, so facts harness no longer sees the pieces they named: give their new paths in crates/harness/src/harness_parts.rs, and keep the old ones beside them in one glob: {of_no_file:?}"
        );
        Ok(())
    }
}
