use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, ensure};

const CHAIN: &str = r#"fn main() -> ExitCode {
    Factory::new("made-up")
        .requires("claude")
        .pull_requests(SignedDuration::from_mins(2));
}
"#;

fn source(relative: &str) -> anyhow::Result<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("xtask must sit one directory below the workspace root")?;
    std::fs::read_to_string(root.join(relative)).with_context(|| format!("cannot read {relative}"))
}

fn formatted(text: &str) -> anyhow::Result<String> {
    let mut rustfmt = Command::new("rustfmt")
        .args(["--edition", "2024"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("cannot run rustfmt: run rustup component add rustfmt")?;
    rustfmt
        .stdin
        .take()
        .context("rustfmt has no stdin")?
        .write_all(text.as_bytes())?;
    let done = rustfmt.wait_with_output()?;
    ensure!(done.status.success(), "rustfmt refused the made-up branch");
    Ok(String::from_utf8(done.stdout)?)
}

fn add_before(text: &str, list: &str, end: &str, line: &str) -> anyhow::Result<String> {
    let start = text
        .find(list)
        .with_context(|| format!("keep `{list}`, where a branch adds a line of its own"))?;
    let at = start
        + text[start..]
            .find(end)
            .with_context(|| format!("end `{list}` with `{}`", end.trim()))?;
    Ok(format!("{}\n{line}{}", &text[..at], &text[at..]))
}

fn merge(base: &str, left: &str, right: &str) -> anyhow::Result<String> {
    let dir = tempfile::tempdir()?;
    for (name, text) in [("base", base), ("left", left), ("right", right)] {
        std::fs::write(dir.path().join(name), text)?;
    }
    let done = Command::new("git")
        .current_dir(dir.path())
        .args(["merge-file", "-p", "--diff3", "left", "base", "right"])
        .output()?;
    ensure!(
        done.status.code().is_some_and(|conflicts| conflicts < 128),
        "git merge-file failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    Ok(String::from_utf8(done.stdout)?)
}

fn rewritten_by_both(merged: &str) -> Vec<&str> {
    let mut in_ancestor = false;
    let mut rewritten = Vec::new();
    for line in merged.lines() {
        if line.starts_with("|||||||") {
            in_ancestor = true;
        } else if line == "=======" {
            in_ancestor = false;
        } else if in_ancestor {
            rewritten.push(line);
        }
    }
    rewritten
}

fn check_two_branches(
    relative: &str,
    branch: impl Fn(&str, &str) -> anyhow::Result<String>,
) -> anyhow::Result<()> {
    let base = source(relative)?;
    let left = formatted(&branch(&base, "made_left")?)?;
    let right = formatted(&branch(&base, "made_right")?)?;
    let merged = merge(&base, &left, &right)?;
    for name in ["made_left", "made_right"] {
        ensure!(
            merged.contains(&format!("mod {name};")) && merged.contains(&format!("{name}::")),
            "the merge of {relative} lost what {name} added"
        );
    }
    let rewritten = rewritten_by_both(&merged);
    ensure!(
        rewritten.is_empty(),
        "two branches that each add to {relative} rewrite the same lines: give each addition a line of its own\n{}",
        rewritten.join("\n")
    );
    Ok(())
}

#[test]
fn two_branches_each_add_a_part_to_the_harness_with_added_lines_only() -> anyhow::Result<()> {
    check_two_branches("crates/harness/src/main.rs", |base, name| {
        let part = format!("    factory = {name}::add(factory);");
        let added = add_before(base, "fn parts(", "\n    factory\n}", &part)?;
        Ok(format!("mod {name};\n\n{added}"))
    })
}

#[test]
fn two_branches_each_add_an_xtask_verb_with_added_lines_only() -> anyhow::Result<()> {
    check_two_branches("xtask/src/main.rs", |base, name| {
        let verb = format!("    Verb::new(\"{name}\", {name}::run),");
        let added = add_before(base, "const VERBS:", "\n];", &verb)?;
        Ok(format!("mod {name};\n{added}"))
    })
}

#[test]
fn xtask_without_a_known_verb_fails_and_names_the_verbs_in_order() -> anyhow::Result<()> {
    for args in [&[][..], &["made-up"]] {
        let done = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(args)
            .output()?;
        let said = String::from_utf8(done.stderr)?;
        ensure!(!done.status.success(), "xtask {args:?} must fail: {said}");
        ensure!(
            said.starts_with(
                "Error: usage: cargo xtask check | cargo xtask machines | cargo xtask ledger"
            ),
            "xtask {args:?} must list its verbs, and said: {said}"
        );
    }
    Ok(())
}

#[test]
fn a_call_appended_to_a_chain_is_seen_to_rewrite_the_line_that_ended_it() -> anyhow::Result<()> {
    let append = |name: &str| {
        formatted(&CHAIN.replace(
            "from_mins(2));",
            &format!("from_mins(2))\n        .command({name}::command(), {name}::run);"),
        ))
    };
    let merged = merge(CHAIN, &append("made_left")?, &append("made_right")?)?;
    assert_eq!(
        rewritten_by_both(&merged),
        ["        .pull_requests(SignedDuration::from_mins(2));"]
    );
    Ok(())
}
