use std::env;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, bail, ensure};
use serde::Deserialize;

use crate::files::read_git;

const BYTES_PER_SUMMARY_SECTION: usize = 500_000;

pub fn run(root: &Path) -> anyhow::Result<()> {
    let summary = env::var_os("GITHUB_STEP_SUMMARY").context("run mac-night in GitHub Actions")?;
    let scheduled = match env::var("GITHUB_EVENT_NAME")?.as_str() {
        "schedule" => true,
        "workflow_dispatch" => false,
        _ => bail!("start mac-night on its schedule or by hand"),
    };
    if !scheduled
        && let Ok(target) = env::var("REQUESTED_REF")
        && !target.is_empty()
    {
        check_out(root, &target)?;
    }
    let head = git(root, &["rev-parse", "--verify", "HEAD"])?;
    let last = last_good_night();
    if scheduled && matches!(&last, Ok(Some(good)) if good == &head) {
        let why = format!(
            "The default branch has not moved since the last good night at `{head}`. Skipping the full check.\n"
        );
        print!("{why}");
        std::fs::write(summary, why)?;
        return Ok(());
    }

    if let Err(error) = &last {
        eprintln!("Could not read the last good night. Running the full check anyway. {error}");
    }
    println!("Running cargo xtask check at {head}");
    let mut check = crate::cargo(root, &["xtask", "check"]);
    check
        .env_remove("GITHUB_STEP_SUMMARY")
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped());
    let ran = crate::start(&mut check, crate::CARGO_REMEDY)?.wait_with_output()?;
    let diagnostics = String::from_utf8_lossy(&ran.stderr);
    eprint!("{diagnostics}");
    if ran.status.success() {
        std::fs::write(summary, format!("The full check passed at `{head}`.\n"))?;
        return Ok(());
    }
    let failure = diagnostics
        .strip_prefix("Error: ")
        .or_else(|| diagnostics.split_once("\nError: ").map(|(_, why)| why))
        .unwrap_or(&diagnostics);
    let commits = match last {
        Ok(Some(good)) => since(root, &good, &head),
        Ok(None) => String::from("No successful night has been recorded yet."),
        Err(error) => format!(
            "Could not read the last good night.\n\n{}",
            block(&error.to_string())
        ),
    };
    let report = format!(
        "## Full check failed at `{head}`\n\n{}\n## Changes since the last good night\n\n{commits}\n",
        block(failure)
    );
    std::fs::write(summary, report)?;
    bail!("cargo xtask check failed at {head} ({})", ran.status)
}

fn git(root: &Path, args: &[&str]) -> anyhow::Result<String> {
    Ok(String::from_utf8_lossy(&read_git(root, args)?)
        .trim_end()
        .to_owned())
}

fn full_id(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn check_out(root: &Path, target: &str) -> anyhow::Result<()> {
    let commit = if full_id(target) {
        let branches = git(
            root,
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                &format!("--contains={target}"),
                "refs/remotes/origin/",
            ],
        )?;
        ensure!(
            !branches.is_empty(),
            "choose a commit on a branch of this repository"
        );
        target.to_owned()
    } else {
        git(
            root,
            &[
                "show-ref",
                "--verify",
                "--hash",
                &format!("refs/remotes/origin/{target}"),
            ],
        )
        .context("choose a branch of this repository or a full commit ID on one of its branches")?
    };
    ensure!(full_id(&commit), "git did not name a single commit");
    read_git(root, &["switch", "--detach", &commit])?;
    Ok(())
}

#[derive(Deserialize)]
struct Runs {
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    head_sha: String,
}

fn last_good_night() -> anyhow::Result<Option<String>> {
    let repo = env::var("GITHUB_REPOSITORY")?;
    let branch = env::var("DEFAULT_BRANCH")?;
    let url = format!(
        "https://api.github.com/repos/{repo}/actions/workflows/mac-night.yml/runs?event=schedule&status=success&per_page=1"
    );
    let response = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--max-time",
            "30",
            "--get",
            "--data-urlencode",
            &format!("branch={branch}"),
            &url,
        ])
        .output()?;
    ensure!(
        response.status.success(),
        "GitHub run history unavailable: {}",
        String::from_utf8_lossy(&response.stderr)
    );
    let runs: Runs = serde_json::from_slice(&response.stdout)?;
    let Some(run) = runs.workflow_runs.into_iter().next() else {
        return Ok(None);
    };
    ensure!(
        full_id(&run.head_sha),
        "expected a full commit ID from GitHub"
    );
    Ok(Some(run.head_sha))
}

fn since(root: &Path, good: &str, head: &str) -> String {
    let range = format!("{good}..{head}");
    let changes = match git(root, &["log", "--format=%h %s", &range, "--"]) {
        Ok(log) if log.is_empty() => String::from("No new commits."),
        Ok(log) => block(&log),
        Err(error) => block(&error.to_string()),
    };
    format!("`{range}`\n\n{changes}")
}

fn block(text: &str) -> String {
    let mut block = String::new();
    for line in text.lines() {
        if block.len() + line.len() > BYTES_PER_SUMMARY_SECTION {
            block.push_str("    … shortened to fit the job summary\n");
            break;
        }
        block.push_str("    ");
        block.push_str(line);
        block.push('\n');
    }
    block
}
