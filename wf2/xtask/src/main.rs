mod comment_lint;
mod docs_lint;
mod machine_diagrams;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use walkdir::WalkDir;

const USAGE: &str = "usage: cargo xtask check | cargo xtask machines";

fn main() -> anyhow::Result<()> {
    let root = workspace_root()?;
    let command = std::env::args().nth(1);
    match command.as_deref() {
        Some("check") => check(&root),
        Some("machines") => machine_diagrams::write(&root),
        _ => bail!(USAGE),
    }
}

fn workspace_root() -> anyhow::Result<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .context("xtask must sit one directory below the workspace root")
}

fn check(root: &Path) -> anyhow::Result<()> {
    run_cargo(
        root,
        &["fmt", "--all", "--check"],
        "cargo fmt found unformatted code: run cargo fmt --all",
    )?;
    run_cargo(
        root,
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
        "cargo clippy found warnings",
    )?;
    run_cargo(root, &["test", "--workspace"], "cargo test failed")?;
    check_comments(root)?;
    check_docs(root)?;
    println!("xtask check: machines diagrams");
    machine_diagrams::check(root)?;
    println!("xtask check: all passed");
    Ok(())
}

fn run_cargo(root: &Path, args: &[&str], failure: &str) -> anyhow::Result<()> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| String::from("cargo"));
    println!("xtask check: cargo {}", args.join(" "));
    let status = Command::new(cargo)
        .args(args)
        .current_dir(root)
        .status()
        .with_context(|| format!("cannot run cargo {}", args.join(" ")))?;
    if !status.success() {
        bail!("{failure}");
    }
    Ok(())
}

fn files_with_extension(root: &Path, extension: &str) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let walker = WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| entry.file_name() != "target");
    for entry in walker {
        let entry = entry.context("cannot walk the workspace")?;
        let path = entry.path();
        if entry.file_type().is_file() && path.extension().is_some_and(|found| found == extension) {
            files.push(path.to_path_buf());
        }
    }
    Ok(files)
}

fn check_comments(root: &Path) -> anyhow::Result<()> {
    println!("xtask check: comment lint");
    let files = files_with_extension(root, "rs")?;
    let found = comment_lint::scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for comment in &found {
        eprintln!("{}:{}", comment.path.display(), comment.line);
    }
    bail!(comment_lint::MESSAGE)
}

fn check_docs(root: &Path) -> anyhow::Result<()> {
    println!("xtask check: docs lint");
    let files = files_with_extension(root, "md")?;
    let disallowed = docs_lint::disallowed(root, &files);
    for path in &disallowed {
        eprintln!("{}", docs_lint::message(path));
    }
    if !disallowed.is_empty() {
        bail!(
            "{} markdown file(s) are not allowed in wf2",
            disallowed.len()
        )
    }
    let read = |relative: &str| {
        std::fs::read_to_string(root.join(relative))
            .with_context(|| format!("cannot read {relative}"))
    };
    let mut too_long: Vec<String> = docs_lint::agents_over_limit(&read("AGENTS.md")?)
        .into_iter()
        .collect();
    too_long.extend(docs_lint::decisions_over_limit(&read("docs/decisions.md")?));
    if too_long.is_empty() {
        return Ok(());
    }
    bail!("{}", too_long.join("\n"))
}
