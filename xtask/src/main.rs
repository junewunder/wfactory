mod branch_lint;
mod comment_lint;
mod docs_lint;
mod files;
mod machine_diagrams;
mod machine_list;
mod migration_lint;
mod program_lint;
#[cfg(test)]
mod workspace_members;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

const VERBS: &[Verb] = &[
    Verb::new("check", check),
    Verb::new("machines", write_machines),
];

struct Verb {
    name: &'static str,
    run: fn(&Path) -> anyhow::Result<()>,
}

impl Verb {
    const fn new(name: &'static str, run: fn(&Path) -> anyhow::Result<()>) -> Verb {
        Verb { name, run }
    }
}

fn main() -> anyhow::Result<()> {
    let root = workspace_root()?;
    let asked = std::env::args().nth(1);
    let Some(verb) = VERBS
        .iter()
        .find(|verb| asked.as_deref() == Some(verb.name))
    else {
        bail!(usage(VERBS));
    };
    (verb.run)(&root)
}

fn usage(verbs: &[Verb]) -> String {
    let commands: Vec<String> = verbs
        .iter()
        .map(|verb| format!("cargo xtask {}", verb.name))
        .collect();
    format!("usage: {}", commands.join(" | "))
}

fn write_machines(root: &Path) -> anyhow::Result<()> {
    machine_list::format(root)?;
    machine_list::check(root)?;
    machine_diagrams::write(root)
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
    println!("xtask check: machine files format");
    machine_list::check_format(root)?;
    println!("xtask check: machines list");
    machine_list::check(root)?;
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
    check_branch_names(root)?;
    check_programs(root)?;
    check_migrations(root)?;
    check_docs(root)?;
    check_bridge(root)?;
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

fn check_comments(root: &Path) -> anyhow::Result<()> {
    println!("xtask check: comment lint");
    let files = files::with_extension(root, "rs")?;
    let found = comment_lint::scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for comment in &found {
        eprintln!("{}:{}", comment.path.display(), comment.line);
    }
    bail!(comment_lint::MESSAGE)
}

fn check_branch_names(root: &Path) -> anyhow::Result<()> {
    println!("xtask check: branch name lint");
    let files = files::with_extension(root, "rs")?;
    let found = branch_lint::scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for built in &found {
        eprintln!("{}:{}: {}", built.path.display(), built.line, built.found);
    }
    bail!(branch_lint::MESSAGE)
}

fn check_programs(root: &Path) -> anyhow::Result<()> {
    println!("xtask check: fake program lint");
    let files = files::with_extension(root, "rs")?;
    let found = program_lint::scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for written in &found {
        eprintln!("{}:{}", written.path.display(), written.line);
    }
    bail!(program_lint::MESSAGE)
}

fn check_migrations(root: &Path) -> anyhow::Result<()> {
    println!("xtask check: store migration lint");
    let found = migration_lint::scan(root)?;
    if found.is_empty() {
        return Ok(());
    }
    for problem in &found {
        eprintln!(
            "{}:{}: {}",
            migration_lint::LISTED_IN,
            problem.line,
            problem.why
        );
    }
    bail!(
        "{} problem(s) in the store's list of migrations",
        found.len()
    )
}

fn check_bridge(root: &Path) -> anyhow::Result<()> {
    println!("xtask check: wf-t3 bridge test");
    let status = Command::new("python3")
        .arg("tools/wf-t3/test_bridge.py")
        .current_dir(root)
        .status()
        .context("cannot run python3 tools/wf-t3/test_bridge.py: install python3")?;
    if !status.success() {
        bail!(
            "tools/wf-t3/test_bridge.py failed: run python3 tools/wf-t3/test_bridge.py to see the failing assertion"
        );
    }
    Ok(())
}

fn check_docs(root: &Path) -> anyhow::Result<()> {
    println!("xtask check: docs lint");
    let files = files::with_extension(root, "md")?;
    let disallowed = docs_lint::disallowed(root, &files);
    for path in &disallowed {
        eprintln!("{}", docs_lint::message(path));
    }
    if !disallowed.is_empty() {
        bail!(
            "{} markdown file(s) are not allowed in this repo",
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
