mod proposals;
#[cfg(test)]
mod tests;
mod written;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, bail};
use harness_file::{FILE, HarnessFile, NEWEST_FORMAT};
use repo_checks::NotRead;
use serde::Serialize;

use self::proposals::{As, InTheFile, LeftOut, Proposal, Sorted, place};
use crate::cli::{Accepted, SetupAsked};
use crate::output::{Output, Render};

pub static HELP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Without --private or --share it reads what repo-checks lists and runs none of it, needs no factory and leaves no state directory behind. Without --accept it writes nothing.\n\nEach proposal is a table as it would stand in {FILE} at the top of the checkout, with a number, the file the command was found in, and why it is a check or a job. A check judges a change. A job is asked for by name and waits for room on the machine: every build is proposed as one. At most six checks and six jobs are shown and the rest are counted, until --all is given. Each time limit is a guess and says so in the file. A command that deploys, publishes, installs, starts a server, watches files, rewrites them, only prints them formatted or takes arguments is named as left out, and so is one that calls a command that deploys, publishes, installs, starts a server, watches files or rewrites them, and one that a contributor guide discourages or only a guide names. All this is read from the text of the command alone, so look at a script before you accept it.\n\nAn agent may run this, and asks the person whose repository it is which numbers to accept. --accept 1,3,4 writes those tables at the end of {FILE}, or into a new one, and leaves the rest of the file as it is. A proposal that was shown and not accepted is kept in the list `declined` under [setup] in the same file, so that it is not proposed again: take its line out to see it again. One that was only counted is not declined. Numbers seen with --all are accepted with --all.\n\nA command that a check or job in the file runs already is not proposed, also when the file runs it with others or with more arguments.\n\n{}",
        crate::own_harness::HELP
    )
});

#[derive(Debug, Serialize)]
struct Proposed {
    file: PathBuf,
    proposals: Vec<Proposal>,
    checks_not_shown: usize,
    jobs_not_shown: usize,
    left_out: Vec<LeftOut>,
    in_the_file: usize,
    declined: usize,
    not_read: Vec<NotRead>,
    looked_for: Vec<&'static str>,
    #[serde(skip)]
    with_all: bool,
    #[serde(skip)]
    holds_something: bool,
}

#[derive(Debug, Serialize)]
struct Wrote {
    file: PathBuf,
    accepted: Vec<Proposal>,
    declined: Vec<String>,
}

pub fn execute(asked: &SetupAsked, out: Output) -> anyhow::Result<()> {
    let listing = repo_checks::list(Path::new("."))?;
    let file = Path::new(&listing.top).join(FILE);
    let text = written::read(&file)?;
    let there = in_the_file(Path::new(&listing.top), text.as_deref())?;
    let sorted = proposals::sorted(&listing, &there);
    match &asked.accept {
        Some(accepted) => out.show(&accept(accepted, asked.all, sorted, file, text.as_deref())?),
        None => {
            let holds_something = !there.names.is_empty() || !there.declined.is_empty();
            let not_read = listing.not_read;
            out.show(&proposed(
                asked.all,
                holds_something,
                sorted,
                file,
                not_read,
            ))
        }
    }
}

fn in_the_file(top: &Path, text: Option<&str>) -> anyhow::Result<InTheFile> {
    let Some(text) = text else {
        return Ok(InTheFile::default());
    };
    let read = HarnessFile::parse(text)
        .with_context(|| format!("mend {FILE} first, since nothing can be added to it as it is"))?;
    let checks = read
        .checks
        .into_iter()
        .map(|check| (check.name, check.runs));
    let jobs = read.jobs.into_iter().map(|job| (job.name, job.runs));
    let (names, commands): (BTreeSet<String>, Vec<Vec<String>>) = checks
        .chain(jobs)
        .map(|(name, runs)| (name.to_lowercase(), runs.command.words()))
        .unzip();
    let called = repo_checks::scripts_called_by(top, &commands)?;
    Ok(InTheFile {
        names,
        commands,
        called: called
            .into_iter()
            .map(|called| (called.command, called.directory))
            .collect(),
        declined: read.declined.into_iter().collect(),
    })
}

fn proposed(
    all: bool,
    holds_something: bool,
    sorted: Sorted,
    file: PathBuf,
    not_read: Vec<NotRead>,
) -> Proposed {
    let (proposals, not_shown): (Vec<Proposal>, Vec<Proposal>) = sorted
        .proposals
        .into_iter()
        .partition(|proposal| all || proposal.is_shown_first);
    let count = |proposed_as| {
        let of_it = |proposal: &&Proposal| proposal.proposed_as == proposed_as;
        not_shown.iter().filter(of_it).count()
    };
    Proposed {
        file,
        checks_not_shown: count(As::Check),
        jobs_not_shown: count(As::Job),
        proposals,
        left_out: sorted.left_out,
        in_the_file: sorted.in_the_file,
        declined: sorted.declined,
        not_read,
        looked_for: repo_checks::files_looked_for().collect(),
        with_all: all,
        holds_something,
    }
}

fn accept(
    Accepted(numbers): &Accepted,
    all: bool,
    sorted: Sorted,
    file: PathBuf,
    before: Option<&str>,
) -> anyhow::Result<Wrote> {
    let shown: Vec<Proposal> = sorted
        .proposals
        .into_iter()
        .filter(|proposal| all || proposal.is_shown_first)
        .collect();
    let is_there = |number: &usize| shown.iter().any(|proposal| proposal.number == *number);
    let unknown: Vec<String> = numbers
        .iter()
        .filter(|number| !is_there(number))
        .map(ToString::to_string)
        .collect();
    if !unknown.is_empty() {
        let with_all = if all {
            ""
        } else {
            ", or add --all if they were seen with it"
        };
        bail!(
            "nothing is written, since there is no proposal {}: run setup without --accept to see what is proposed now{with_all}",
            unknown.join(", ")
        );
    }
    let (accepted, declined): (Vec<Proposal>, Vec<Proposal>) = shown
        .into_iter()
        .partition(|proposal| numbers.contains(&proposal.number));
    let declined: Vec<String> = declined.iter().map(Proposal::place).collect();
    if !accepted.is_empty() || !declined.is_empty() {
        let tables: Vec<&Proposal> = accepted.iter().collect();
        written::write(&file, &written::with(before, &tables, &declined)?)?;
    }
    Ok(Wrote {
        file,
        accepted,
        declined,
    })
}

fn counted(count: usize, one: &str) -> Option<String> {
    match count {
        0 => None,
        1 => Some(format!("1 more {one}")),
        count => Some(format!("{count} more {one}s")),
    }
}

impl Proposed {
    fn nothing(&self) -> String {
        if self.holds_something {
            return format!(
                "Nothing new to propose for {}: of the commands found, {} are run by it already and {} were declined, which [setup] in it lists.",
                self.file.display(),
                self.in_the_file,
                self.declined
            );
        }
        let first_line = if self.file.exists() {
            String::new()
        } else {
            format!("format = {NEWEST_FORMAT}\n\n")
        };
        format!(
            "Found no command to propose as a check or a job. These files were looked for in every folder of the repository: {}.\n\nTo write a first check, put this in {}, with the command that judges a change here:\n\n{first_line}[check.tests]\ncommand = [\"./run-tests\", \"--all\"]\ntime = \"10m\"",
            self.looked_for.join(", "),
            self.file.display()
        )
    }

    fn how_to_accept(&self) -> String {
        let numbers: Vec<String> = self
            .proposals
            .iter()
            .take(2)
            .map(|proposal| proposal.number.to_string())
            .collect();
        let all = if self.with_all { "--all " } else { "" };
        format!(
            "Nothing is written and nothing was run. The person whose repository this is chooses: setup {all}--accept {} writes those, and setup {all}--accept none writes none. The others shown here are then kept in {FILE} as declined and not proposed again.",
            numbers.join(",")
        )
    }
}

impl Render for Proposed {
    fn human(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.proposals.is_empty() {
            parts.push(self.nothing());
        } else {
            parts.push(format!("Proposals for {}:", self.file.display()));
        }
        parts.extend(self.proposals.iter().map(|proposal| {
            format!(
                "{}. {} from {}: {}\n{}",
                proposal.number,
                proposal.proposed_as,
                proposal.file,
                proposal.why,
                proposal.table.trim_end()
            )
        }));
        let not_shown: Vec<String> = [
            counted(self.checks_not_shown, "check"),
            counted(self.jobs_not_shown, "job"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !not_shown.is_empty() {
            parts.push(format!(
                "Not shown: {}. --all shows them.",
                not_shown.join(" and ")
            ));
        }
        if !self.left_out.is_empty() {
            let mut by_why: BTreeMap<&str, Vec<String>> = BTreeMap::new();
            for left_out in &self.left_out {
                let commands = by_why.entry(&left_out.why).or_default();
                commands.push(place(&left_out.command, &left_out.directory));
            }
            let lines: Vec<String> = by_why
                .into_iter()
                .map(|(why, commands)| format!("{}: {why}", commands.join(", ")))
                .collect();
            parts.push(format!("Left out:\n{}", lines.join("\n")));
        }
        if !self.not_read.is_empty() {
            let not_read = self.not_read.iter();
            let lines: Vec<String> = not_read
                .map(|not| format!("{}: {}", not.file, not.error))
                .collect();
            parts.push(format!("Not read:\n{}", lines.join("\n")));
        }
        if !self.proposals.is_empty() {
            parts.push(self.how_to_accept());
        }
        parts.join("\n\n")
    }
}

impl Render for Wrote {
    fn human(&self) -> String {
        if self.accepted.is_empty() && self.declined.is_empty() {
            return String::from("Nothing is proposed, so nothing is written.");
        }
        let mut parts = Vec::new();
        if !self.accepted.is_empty() {
            let tables = self
                .accepted
                .iter()
                .map(|proposal| proposal.table.trim_end());
            parts.push(format!(
                "Written into {}:\n\n{}",
                self.file.display(),
                tables.collect::<Vec<_>>().join("\n\n")
            ));
            parts.push(String::from(
                "The time limits are guesses: set each to what its command needs.",
            ));
        }
        if !self.declined.is_empty() {
            parts.push(format!(
                "Declined, and not proposed again while [setup] in {} lists them: {}",
                self.file.display(),
                self.declined.join(", ")
            ));
        }
        parts.join("\n\n")
    }
}
