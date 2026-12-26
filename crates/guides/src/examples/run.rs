use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use lane::VARS_THAT_NAME_A_CONVERSATION;
use os::Descendants;
use proof::HeldSignals;
use wf::first_look::WorkTree;

use super::{Block, Mark};
use crate::guide::Guide;

const SET_BY_THE_FACTORY: &str = "WF_";
const NOBODYS_ANSWER: &[u8] = b"\0";
const SHOWN_OF_THE_OUTPUT: usize = 4000;
const ENDING_WHAT_IS_LEFT: Duration = Duration::from_secs(5);
const IN_A_REPOSITORY_OF_ITS_OWN: [&[&str]; 3] = [
    &["init", "-q", "--template=", "--initial-branch=main"],
    &["add", "--all", "--force"],
    &["commit", "-q", "--allow-empty", "-m", "The tracked files"],
];
const SET_FOR_THE_COPY: [&str; 6] = [
    "core.hooksPath=/dev/null",
    "commit.gpgSign=false",
    "maintenance.auto=false",
    "gc.auto=0",
    "user.name=example",
    "user.email=example@localhost",
];

#[derive(Default)]
struct EndOfTheOutput {
    kept: Vec<u8>,
    is_cut: bool,
}

struct Ended {
    status: ExitStatus,
    timed_out: bool,
    asked_for_input: bool,
    output: String,
}

pub struct AllRun {
    pub count: usize,
    pub faults: Vec<String>,
}

pub fn run(tree: &WorkTree, guides: &[Guide], limit: Duration) -> anyhow::Result<AllRun> {
    let mut signals = HeldSignals::hold()?;
    let mut seen = BTreeSet::new();
    let mut all = AllRun {
        count: 0,
        faults: Vec::new(),
    };
    for guide in guides {
        for block in guide.blocks() {
            let Some((mark, shell)) = block.mark.zip(block.shell()) else {
                continue;
            };
            if !seen.insert((&block.source, block.at)) {
                continue;
            }
            let ended = ended_in_a_copy(tree, shell, &block.code, limit, &mut signals)
                .with_context(|| format!("cannot run an example of {}", guide.file().display()))?;
            all.count += 1;
            all.faults.extend(
                ended
                    .wrong_for(mark, limit)
                    .map(|why| told(guide, block, mark, &why, &ended.output)),
            );
        }
    }
    Ok(all)
}

impl Ended {
    fn wrong_for(&self, mark: Mark, limit: Duration) -> Option<String> {
        if self.asked_for_input {
            return Some(String::from(
                "waits for input, and nobody answers a session's command: name the file it is to read, or give the answer in the block",
            ));
        }
        if self.timed_out {
            return Some(format!(
                "was still running after {limit:?} and was stopped: show one that ends, or leave out {mark}"
            ));
        }
        match (mark, self.status.success()) {
            (Mark::Runs, true) | (Mark::Fails, false) => None,
            (Mark::Runs, false) => Some(format!(
                "must work, and ended with {}: correct it to what works now",
                self.status
            )),
            (Mark::Fails, true) => Some(String::from(
                "is shown as a mistake, and works now: take the warning out of the guide",
            )),
        }
    }
}

fn told(guide: &Guide, block: &Block, mark: Mark, why: &str, output: &str) -> String {
    let file = guide.file();
    let whence = if block.source == file {
        String::new()
    } else {
        format!(" from {}", block.source.display())
    };
    let printed = match output.trim() {
        "" => String::from("It printed nothing."),
        output => format!("It printed:\n{}", indented(output)),
    };
    format!(
        "{}: a block{whence} marked {mark} {why}\n{}\n{printed}",
        file.display(),
        indented(block.code.trim_end()),
    )
}

fn indented(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(|line| format!("    {line}")).collect();
    lines.join("\n")
}

fn ended_in_a_copy(
    tree: &WorkTree,
    shell: &str,
    code: &str,
    limit: Duration,
    signals: &mut HeldSignals,
) -> anyhow::Result<Ended> {
    signals.refuse_once_told_to_stop()?;
    let folder = tempfile::tempdir().context("cannot make a folder for the copy")?;
    let copy = folder.path().join("copy");
    copy_tracked_files(tree, &copy)?;
    let (mut input, mut gives) = std::io::pipe()?;
    gives.write_all(NOBODYS_ANSWER)?;
    drop(gives);
    let mut asked = Command::new(shell);
    asked
        .args(["-e", "-c", code])
        .current_dir(&copy)
        .env_remove("OLDPWD");
    for name in VARS_THAT_NAME_A_CONVERSATION {
        asked.env_remove(name);
    }
    for (name, _) in std::env::vars_os() {
        if name.as_bytes().starts_with(SET_BY_THE_FACTORY.as_bytes()) {
            asked.env_remove(name);
        }
    }
    let adopts = os::adopt_orphans().is_ok();
    let given = input.try_clone()?.into();
    let mut output = EndOfTheOutput::default();
    let printed = |part: &[u8]| {
        output.add(part);
        Ok(())
    };
    let ran = proof::relaying_output(asked, printed, |asked| {
        let ran = proof::run_with_input_to_its_end(asked, given, Some(limit), signals);
        if adopts && os::end_descendants(ENDING_WHAT_IS_LEFT) == Descendants::SomeLeft {
            bail!("a process it started is still there after SIGKILL: end it by hand");
        }
        ran
    })?;
    let mut unread = Vec::new();
    input.read_to_end(&mut unread)?;
    Ok(Ended {
        status: ran.status,
        timed_out: ran.timed_out,
        asked_for_input: unread.is_empty(),
        output: output.shown(),
    })
}

impl EndOfTheOutput {
    fn add(&mut self, part: &[u8]) {
        self.kept.extend_from_slice(part);
        let over = self.kept.len().saturating_sub(SHOWN_OF_THE_OUTPUT);
        self.kept.drain(..over);
        self.is_cut |= over > 0;
    }

    fn shown(&self) -> String {
        let end = String::from_utf8_lossy(&self.kept);
        if self.is_cut {
            format!("…{end}")
        } else {
            end.into_owned()
        }
    }
}

fn copy_tracked_files(tree: &WorkTree, copy: &Path) -> anyhow::Result<()> {
    std::fs::create_dir(copy)?;
    let listed = tree.git(&["ls-files", "-z", "--cached"], None, None)?;
    let files: BTreeSet<&Path> = listed
        .split(|byte| *byte == 0)
        .filter(|file| !file.is_empty())
        .map(|file| Path::new(OsStr::from_bytes(file)))
        .collect();
    for file in files {
        copy_one(&tree.folder().join(file), &copy.join(file))
            .with_context(|| format!("cannot copy {}", file.display()))?;
    }
    for args in IN_A_REPOSITORY_OF_ITS_OWN {
        git(copy, args)?;
    }
    Ok(())
}

fn copy_one(from: &Path, to: &Path) -> anyhow::Result<()> {
    let Ok(found) = from.symlink_metadata() else {
        return Ok(());
    };
    if found.is_dir() {
        return Ok(());
    }
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder)?;
    }
    if found.is_symlink() {
        std::os::unix::fs::symlink(from.read_link()?, to)?;
    } else {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

fn git(copy: &Path, args: &[&str]) -> anyhow::Result<()> {
    let mut command = Command::new("git");
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    let ran = command
        .args(SET_FOR_THE_COPY.iter().flat_map(|setting| ["-c", setting]))
        .args(args)
        .current_dir(copy)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .output()
        .context("cannot run git")?;
    if !ran.status.success() {
        bail!(
            "git {} failed in the copy with {}: {}",
            args.join(" "),
            ran.status,
            String::from_utf8_lossy(&ran.stderr).trim()
        );
    }
    Ok(())
}
