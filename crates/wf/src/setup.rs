mod areas;
mod guides;
mod proposals;
mod scripts;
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
use self::scripts::ToInspect;
use crate::cli::{Accepted, SetupAsked};
use crate::output::{Output, Render};

pub static HELP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Without --private or --share it reads what repo-checks lists and runs none of it, needs no factory and leaves no state directory behind. Without --accept it writes nothing.\n\nEach check or job is a table as it would stand in {FILE} at the top of the checkout, with a number, the file the command was found in, and why it is a check or a job. A check judges a change. A job is asked for by name and waits for room on the machine: every build is proposed as one. At most six checks and six jobs are shown and the rest are counted, until --all is given. Each time limit is a guess and says so in the file. A command that deploys, publishes, installs, starts a server, watches files, rewrites them, only prints them formatted or takes arguments is named as left out, and so is one that calls a command that deploys, publishes, installs, starts a server, watches files or rewrites them, and one that a contributor guide discourages or only a guide names. All this is read from the text of the command alone, so look at a script before you accept it. Where a pull request workflow runs a tool with other arguments than setup would guess, its command is proposed, unless it only lists what there is to check, as pytest --collect-only does. A command the repository declares stays, and the proposal says what the workflow runs instead. A build that the workflow runs before a check is named with it.\n\nSetup also looks for documents paired with areas in Markdown tables and lists. In the first paragraph of a document, a folder must be in code, in a link or written with a slash. Paths are tried beside the document first, then at the top of the checkout. A row such as | apps/web | [Layout](docs/web.md#layout) | proposes a guide for apps/web/** and shows how many tracked files it covers. Each folder gets its own proposal. A name alone must name a single tracked folder. Without --all, setup shows up to six guide proposals and six reasons for leaving guides out and counts the rest. A guide that would cover more than a third of the tracked files is left out. Accepting a guide writes a new file in guides/ that refers to the document. It leaves the document and the table alone. To give sessions the repository's guides with plain wf, set guides = true above the tables in {FILE} and see wf trust --help.\n\nAn agent may run this, and asks the person whose repository it is which numbers to accept. --accept 1,3,4 writes the chosen guides and puts the chosen checks and jobs at the end of {FILE}, or into a new one, and leaves the rest of the file as it is. A proposal that was shown and not accepted is kept in the list `declined` under [setup] in the same file, so that it is not proposed again: take its line out to see it again. One that was only counted is not declined. Numbers seen with --all are accepted with --all.\n\nScripts to inspect are files of the repository that no recipe found here and no command in {FILE} runs: those that start with #! and those with an entry point, such as if __name__ == \"__main__\" in Python. Each is named with that evidence and has no number, since nothing here says what it does. Setup never runs, proposes or declines one. The first six are shown and the rest are counted, until --all is given. With --json they are in scripts_to_inspect, and scripts_to_inspect_not_shown counts the rest.\n\nA command that a check or job in the file runs already is not proposed, also when the file runs it with others or with more arguments.\n\n{}",
        crate::own_harness::HELP
    )
});

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum Offer {
    Command(Proposal),
    Guide(guides::Guide),
}

impl Offer {
    fn number(&self) -> usize {
        match self {
            Self::Command(command) => command.number,
            Self::Guide(guide) => guide.number,
        }
    }

    fn place(&self) -> String {
        match self {
            Self::Command(command) => command.place(),
            Self::Guide(guide) => guide.place(),
        }
    }

    fn command(&self) -> Option<&Proposal> {
        match self {
            Self::Command(command) => Some(command),
            Self::Guide(_) => None,
        }
    }

    fn guide(&self) -> Option<&guides::Guide> {
        match self {
            Self::Guide(guide) => Some(guide),
            Self::Command(_) => None,
        }
    }
}

#[derive(Debug, Serialize)]
struct Proposed {
    file: PathBuf,
    proposals: Vec<Offer>,
    checks_not_shown: usize,
    jobs_not_shown: usize,
    guides_not_shown: usize,
    guides_left_out_not_shown: usize,
    left_out: Vec<LeftOut>,
    guides_left_out: Vec<guides::LeftOut>,
    #[serde(flatten)]
    to_inspect: ToInspect,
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
    accepted: Vec<Offer>,
    declined: Vec<String>,
}

pub fn execute(asked: &SetupAsked, out: Output) -> anyhow::Result<()> {
    let survey = repo_checks::survey(Path::new("."))?;
    let listing = &survey.listing;
    let file = Path::new(&listing.top).join(FILE);
    let text = written::read(&file)?;
    let there = in_the_file(Path::new(&listing.top), text.as_deref())?;
    let sorted = proposals::sorted(listing, &there);
    let guides = guides::find(Path::new(&listing.top), &survey.files, &there.declined)?;
    let holds_something =
        !there.names.is_empty() || !there.declined.is_empty() || guides.existing > 0;
    let standalone = survey.standalone_scripts(&there.all_commands);
    let not_read = [&listing.not_read[..], &standalone.not_read].concat();
    let to_inspect = ToInspect::of(standalone.scripts, Path::new(&listing.top));
    let proposed = proposed(
        asked.all,
        holds_something,
        sorted,
        guides,
        to_inspect,
        file,
        not_read,
    );
    match &asked.accept {
        Some(accepted) => out.show(&accept(accepted, proposed, text.as_deref())?),
        None => out.show(&proposed),
    }
}

fn in_the_file(top: &Path, text: Option<&str>) -> anyhow::Result<InTheFile> {
    let Some(text) = text else {
        return Ok(InTheFile::default());
    };
    let read = HarnessFile::parse(text)
        .with_context(|| format!("mend {FILE} first, since nothing can be added to it as it is"))?;
    let all_commands = read.references.commands.iter();
    let all_commands = all_commands.map(|at| at.command.words()).collect();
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
        all_commands,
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
    mut guides: guides::Found,
    to_inspect: ToInspect,
    file: PathBuf,
    not_read: Vec<NotRead>,
) -> Proposed {
    let (shown, mut not_shown): (Vec<Proposal>, Vec<Proposal>) = sorted
        .proposals
        .into_iter()
        .partition(|proposal| proposal.is_shown_first);
    let mut proposals: Vec<_> = shown.into_iter().map(Offer::Command).collect();
    let limit = if all {
        usize::MAX
    } else {
        proposals::SHOWN_OF_EACH
    };
    let guides_not_shown = guides.guides.len().saturating_sub(limit);
    let guides_left_out_not_shown = guides.left_out.len().saturating_sub(limit);
    guides.left_out.truncate(limit);
    for mut guide in guides.guides.into_iter().take(limit) {
        guide.number = proposals.len() + 1;
        proposals.push(Offer::Guide(guide));
    }
    if all {
        for mut command in not_shown.drain(..) {
            command.number = proposals.len() + 1;
            proposals.push(Offer::Command(command));
        }
    }
    let count = |proposed_as| {
        let of_it = |proposal: &&Proposal| proposal.proposed_as == proposed_as;
        not_shown.iter().filter(of_it).count()
    };
    Proposed {
        file,
        checks_not_shown: count(As::Check),
        jobs_not_shown: count(As::Job),
        guides_not_shown,
        guides_left_out_not_shown,
        proposals,
        left_out: sorted.left_out,
        guides_left_out: guides.left_out,
        to_inspect: to_inspect.at_most(limit),
        in_the_file: sorted.in_the_file + guides.existing,
        declined: sorted.declined + guides.declined,
        not_read,
        looked_for: repo_checks::files_looked_for().collect(),
        with_all: all,
        holds_something,
    }
}

fn accept(
    Accepted(numbers): &Accepted,
    proposed: Proposed,
    before: Option<&str>,
) -> anyhow::Result<Wrote> {
    let file = proposed.file;
    let shown = proposed.proposals;
    let is_there = |number: &usize| shown.iter().any(|proposal| proposal.number() == *number);
    let unknown: Vec<String> = numbers
        .iter()
        .filter(|number| !is_there(number))
        .map(ToString::to_string)
        .collect();
    if !unknown.is_empty() {
        let with_all = if proposed.with_all {
            ""
        } else {
            ", or add --all if they were seen with it"
        };
        bail!(
            "nothing is written, since there is no proposal {}: run setup without --accept to see what is proposed now{with_all}",
            unknown.join(", ")
        );
    }
    let (accepted, declined): (Vec<Offer>, Vec<Offer>) = shown
        .into_iter()
        .partition(|proposal| numbers.contains(&proposal.number()));
    let declined: Vec<String> = declined.iter().map(Offer::place).collect();
    let tables: Vec<_> = accepted.iter().filter_map(Offer::command).collect();
    let text = (!tables.is_empty() || !declined.is_empty())
        .then(|| written::with(before, &tables, &declined))
        .transpose()?;
    written::save(
        &file,
        text.as_deref(),
        accepted.iter().filter_map(Offer::guide),
    )?;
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
                "Nothing new to propose for {}: {} already present and {} declined under [setup].",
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
            .map(|proposal| proposal.number().to_string())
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
            parts.push(format!(
                "Proposals for {} and guides/:",
                self.file.display()
            ));
        }
        parts.extend(self.proposals.iter().map(|offer| match offer {
            Offer::Command(proposal) => format!(
                "{}. {} from {}: {}\n{}",
                proposal.number,
                proposal.proposed_as,
                proposal.file,
                proposal.why,
                proposal.table.trim_end()
            ),
            Offer::Guide(guide) => format!(
                "{}. guide from {} in {} ({} of {} tracked files)\n{}",
                guide.number,
                guide.file,
                guide.destination,
                guide.covered,
                guide.tracked,
                guide.text().trim_end()
            ),
        }));
        let not_shown: Vec<String> = [
            counted(self.checks_not_shown, "check"),
            counted(self.jobs_not_shown, "job"),
            counted(self.guides_not_shown, "guide"),
            counted(self.guides_left_out_not_shown, "guide").map(|more| format!("{more} left out")),
            counted(self.to_inspect.not_shown(), "script").map(|more| format!("{more} to inspect")),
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
        if !self.guides_left_out.is_empty() {
            let lines: Vec<_> = self
                .guides_left_out
                .iter()
                .map(|item| format!("{}: {}: {}", item.file, item.document, item.why))
                .collect();
            parts.push(format!("Guides left out:\n{}", lines.join("\n")));
        }
        parts.extend(self.to_inspect.human());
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
        let tables: Vec<_> = self
            .accepted
            .iter()
            .filter_map(Offer::command)
            .map(|proposal| proposal.table.trim_end())
            .collect();
        if !tables.is_empty() {
            parts.push(format!(
                "Written into {}:\n\n{}",
                self.file.display(),
                tables.join("\n\n")
            ));
            parts.push(String::from(
                "The time limits are guesses: set each to what its command needs.",
            ));
        }
        let guides: Vec<_> = self
            .accepted
            .iter()
            .filter_map(Offer::guide)
            .map(|guide| format!("{} from {}", guide.destination, guide.from))
            .collect();
        if !guides.is_empty() {
            parts.push(format!("Wrote {}. Plain wf gives guides when guides = true stands above the tables in {FILE}. See wf trust --help.", guides.join(", ")));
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
