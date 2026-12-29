use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use harness_file::{FILE, HarnessFile};
use lane::Git;
use serde::Serialize;

use super::{MCP_JSON, Which};
use crate::cli::WriteCrateAsked;
use crate::new_crate::{ExampleCrate, NewCrate, WfFrom};
use crate::output::Render;

const READS_THE_FILE: ExampleCrate = ExampleCrate {
    name: "file-factory",
    source: include_str!("../../../../examples/file-factory/src/main.rs"),
    dependencies: &["guides", "wf"],
};
const REPOSITORY: &str = "https://github.com/junewunder/wfactory";
const PLAIN_WF: &str = "wf";
const GIT_LIMIT: Duration = Duration::from_secs(60);

pub(crate) fn write_crate_for_the_file(asked: &WriteCrateAsked) -> anyhow::Result<CrateWritten> {
    let top = crate::logging::git_toplevel()
        .context("write-crate writes harness/ at the top of the checkout it runs in, and this directory is not in one")?
        .canonicalize()?;
    let file = std::fs::read_to_string(top.join(FILE)).with_context(|| {
        format!(
            "write-crate writes a factory that reads {}, and that file cannot be read",
            top.join(FILE).display()
        )
    })?;
    HarnessFile::parse(&file)?;
    if asked.name == PLAIN_WF {
        bail!(
            "{PLAIN_WF} is the name of the plain program, whose place in ~/.local/bin the factory's command would take: give the factory another name"
        );
    }
    let revision = store::wfactory_rev();
    if !is_a_commit(revision) {
        bail!(
            "this wf does not know the commit it was built from, which the crate would pin: build wf in a git checkout of {REPOSITORY}, or install it with {}",
            store::install_wf(revision)
        );
    }
    let from = WfFrom::Commit {
        url: REPOSITORY,
        rev: revision,
    };
    let new = READS_THE_FILE.as_harness(&asked.name, from)?;
    NewCrate::refuse_if_there(&top)?;
    refuse_what_is_not_committed(&top)?;
    let run_again = format!("{PLAIN_WF} write-crate {}", asked.name);
    let entry = new.install.plan_mcp_json(&top, &run_again)?;
    let launcher = new.install.plan_launcher(&top, Which::Mcp)?;
    new.write_and(&top, || {
        launcher.write()?;
        entry.write()
    })?;
    let mut wrote = new.files().to_vec();
    wrote.push(new.install.launcher_path());
    Ok(CrateWritten {
        name: new.install.name.clone(),
        top,
        wrote,
        mcp_json: entry.path,
        wf_repository: REPOSITORY,
        wf_revision: revision,
        check_before_commit: check_with_an_empty_cache(&new.install.manifest),
        if_the_commit_is_missing: how_to_mend_the_pin(&new.install.manifest),
        run_next: [
            format!("{} install", new.install.cargo_run()),
            new.install.says_to_install(),
        ],
    })
}

fn is_a_commit(revision: &str) -> bool {
    matches!(revision.len(), 40 | 64) && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn check_with_an_empty_cache(manifest: &str) -> String {
    format!(
        "cache=\"$(mktemp -d)\" && CARGO_HOME=\"$cache\" cargo generate-lockfile --manifest-path {manifest}"
    )
}

fn how_to_mend_the_pin(manifest: &str) -> String {
    format!(
        "commit none of it yet, and keep harness/ with all you changed in it. Either have that commit pushed to a branch of {REPOSITORY} that stays, which leaves the pin as it is, or choose a commit that is there and write its whole id as the rev of both guides and wf in {manifest}: `git ls-remote {REPOSITORY}` lists where its branches and tags are. A commit you choose lacks what only your build of wf has. Then run the check again"
    )
}

fn refuse_what_is_not_committed(top: &Path) -> anyhow::Result<()> {
    let named = top.join(MCP_JSON);
    let rewritten = match named.canonicalize() {
        Ok(rewritten) => rewritten,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => named.clone(),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot look at {}", named.display()));
        }
    };
    let Ok(in_git) = rewritten.strip_prefix(top) else {
        bail!(
            "{} is a link to {}, outside this checkout, where git could not give back how it was: put a file of its own in its place",
            named.display(),
            rewritten.display()
        );
    };
    let in_git = in_git.to_string_lossy();
    let git = Git::limited_to(GIT_LIMIT);
    let listed = git.bytes(
        top,
        &["--literal-pathspecs", "ls-files", "-v", "--", &in_git],
        None,
    )?;
    if listed.is_empty() && rewritten.symlink_metadata().is_ok() {
        bail!(
            "{} was never committed, so git could not give it back, and write-crate would write over the file: commit it, with git add --force if git ignores it, or move it away, then run it again",
            rewritten.display()
        );
    }
    if let Some(mark) = mark_that_hides_changes(&listed) {
        bail!(
            "git is told to overlook changes to {}, and write-crate would write over the file: run git update-index --no-{mark} on it, commit what git status then shows of it or take that back, then run it again",
            rewritten.display()
        );
    }
    let changed = git.bytes(
        top,
        &[
            "--literal-pathspecs",
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--",
            &in_git,
        ],
        None,
    )?;
    if changed.is_empty() {
        return Ok(());
    }
    bail!(
        "{} has changes that are not committed, and write-crate would write over the file: commit them or take them back, then run it again",
        rewritten.display()
    )
}

fn mark_that_hides_changes(listed: &[u8]) -> Option<&'static str> {
    match listed.first()? {
        b'S' | b's' => Some("skip-worktree"),
        tag if tag.is_ascii_lowercase() => Some("assume-unchanged"),
        _ => None,
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct CrateWritten {
    name: String,
    top: PathBuf,
    wrote: Vec<PathBuf>,
    mcp_json: PathBuf,
    wf_repository: &'static str,
    wf_revision: &'static str,
    check_before_commit: String,
    if_the_commit_is_missing: String,
    run_next: [String; 2],
}

impl Render for CrateWritten {
    fn human(&self) -> String {
        let wrote: Vec<String> = self
            .wrote
            .iter()
            .map(|file| file.display().to_string())
            .collect();
        let [install, mcp_install] = &self.run_next;
        let name = &self.name;
        let top = self.top.display();
        format!(
            "wrote {}, and {} starts the crate now: commit them once the check below passes\nthe crate takes wf and guides from commit {} of {}, the commit this wf was built from\na wf built in a checkout can pin a commit that only this machine has, and then nobody else can build the crate. Nothing was fetched to find out. Check it in {top}, with an empty cargo cache that no earlier fetch has filled:\n  {}\nthe cache stays in a temporary folder. If cargo cannot find the commit, {}\nthe crate reads the checks, jobs, tools and guards of {FILE} each time it starts\nguides = true above the tables in {FILE} enables the repository's guides\n{name} is this repository's own command: give each script that people or agents run by hand a command of it, such as {name} render, with Factory::command\ncommands, programs, tools and lanes go into harness/src/main.rs, after .reads_wf_toml()\nrun next, in {top}:\n  {install}\n  {mcp_install}\n",
            wrote.join(", "),
            self.mcp_json.display(),
            self.wf_revision,
            self.wf_repository,
            self.check_before_commit,
            self.if_the_commit_is_missing,
        )
    }
}
