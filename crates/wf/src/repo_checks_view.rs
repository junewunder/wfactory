mod sessions;

use std::cmp::Reverse;
use std::path::Path;

use repo_checks::{
    Advice, Called, Check, Evidence, Inventory, Job, LeftOut, NoCommand, NotACheck, NotRead, Said,
    SaidBy, Script, Step, Trigger, What,
};
use serde::Serialize;

use self::sessions::{History, Undocumented, Usage};
use crate::commands::table;
use crate::output::Render;

const FOLDERS_SHOWN: usize = 20;

#[derive(Serialize)]
pub(crate) struct View {
    top: String,
    checks: Vec<Entry<Check>>,
    not_checks: Vec<Entry<NotACheck>>,
    no_command: Vec<NoCommand>,
    ci: Vec<Job>,
    not_read: Vec<NotRead>,
    left_out: Vec<LeftOut>,
    not_on_disk: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    sessions: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    undocumented: Vec<Undocumented>,
}

#[derive(Serialize)]
struct Entry<T> {
    #[serde(flatten)]
    item: T,
    #[serde(flatten)]
    usage: Option<Usage>,
}

fn ranked<T>(items: Vec<T>, script: impl Fn(&T) -> &Script, history: &History) -> Vec<Entry<T>> {
    let mut entries: Vec<_> = items
        .into_iter()
        .map(|item| Entry {
            usage: history.usage(script(&item)),
            item,
        })
        .collect();
    entries.sort_by_key(|entry| Reverse(entry.usage.as_ref().map(|usage| usage.sessions)));
    entries
}

impl View {
    pub fn of(
        inventory: Inventory,
        state_dir: Option<&Path>,
        no_sessions: bool,
    ) -> anyhow::Result<Self> {
        let listing = inventory.listing;
        let history = if no_sessions {
            History::default()
        } else {
            History::read(&listing, inventory.files, &inventory.unlisted_commands, state_dir).map_err(|_| anyhow::anyhow!(
                "cannot read session transcripts for this repository. Use --no-sessions to list the checks alone"
            ))?
        };
        Ok(Self {
            top: listing.top,
            checks: ranked(listing.checks, |check| &check.script, &history),
            not_checks: ranked(listing.not_checks, |other| &other.script, &history),
            no_command: listing.no_command,
            ci: listing.ci,
            not_read: listing.not_read,
            left_out: listing.left_out,
            not_on_disk: listing.not_on_disk,
            sessions: (!no_sessions).then_some(history.sessions),
            undocumented: history.undocumented(),
        })
    }
}

pub(crate) fn from(evidence: &Evidence) -> String {
    let said = format!("{}: {}", evidence.by, evidence.words.join(", "));
    match evidence.by {
        SaidBy::Convention => format!("{said}, written in no script or recipe"),
        SaidBy::Name | SaidBy::Tools | SaidBy::Calls => said,
    }
}

fn calls(called: &[Called], from: &str) -> String {
    if called.is_empty() {
        return String::from("-");
    }
    let calls: Vec<String> = called
        .iter()
        .map(|called| {
            if called.directory == from {
                called.command.clone()
            } else {
                format!("{} in {}", called.command, called.directory)
            }
        })
        .collect();
    calls.join(", ")
}

fn sources(script: &Script) -> String {
    let mut files = vec![script.file.as_str()];
    for said in &script.guides {
        if !files.contains(&said.file.as_str()) {
            files.push(&said.file);
        }
    }
    files.join(", ")
}

fn quoted(said: &Said) -> String {
    let sentence = said.sentence.as_deref().unwrap_or("-");
    format!("{}:{}: {}", said.file, said.line, on_one_line(sentence))
}

fn advised(listing: &View, advice: Advice) -> Option<String> {
    let checks = listing.checks.iter().map(|check| &check.item.script);
    let scripts = checks.chain(listing.not_checks.iter().map(|not| &not.item.script));
    let lines: Vec<String> = scripts
        .filter(|script| script.advice == Some(advice))
        .flat_map(|script| {
            let place = match script.directory.as_str() {
                "." => script.command.clone(),
                directory => format!("{} in {directory}", script.command),
            };
            let said = script.guides.iter();
            let said = said.filter(move |said| said.advice == Some(advice));
            std::iter::once(place).chain(said.map(|said| format!("  {}", quoted(said))))
        })
        .collect();
    (!lines.is_empty()).then(|| format!("Guides call these {advice}:\n{}", lines.join("\n")))
}

impl Usage {
    fn cells(&self) -> [String; 2] {
        let last = match self.last_run {
            Some(at) => at.to_string(),
            None if self.sessions == 0 && self.unplaced_sessions.is_none() => String::from("never"),
            None => String::from("unknown"),
        };
        let sessions = match self.unplaced_sessions {
            None => self.sessions.to_string(),
            Some(more) => format!("{} (+{more} possible)", self.sessions),
        };
        [sessions, last]
    }
}

fn row(script: &Script, said: String, from: String, usage: Option<&Usage>) -> Vec<String> {
    let mut cells = vec![script.command.clone()];
    if let Some(usage) = usage {
        cells.extend(usage.cells());
    }
    cells.extend([
        script.directory.clone(),
        said,
        from,
        sources(script),
        calls(&script.calls, &script.directory),
    ]);
    cells
}

fn headed(said: &str, rows: impl Iterator<Item = Vec<String>>, with_sessions: bool) -> String {
    let mut heads = vec![String::from("COMMAND")];
    if with_sessions {
        heads.extend(["SESSIONS", "LAST RUN"].map(String::from));
    }
    heads.extend(["DIRECTORY", said, "FROM", "FILE", "CALLS"].map(String::from));
    table(&std::iter::once(heads).chain(rows).collect::<Vec<_>>())
}

fn on(trigger: &Trigger) -> String {
    let limits = [
        ("paths", &trigger.paths),
        ("paths-ignore", &trigger.paths_ignore),
        ("branches", &trigger.branches),
        ("branches-ignore", &trigger.branches_ignore),
        ("types", &trigger.types),
    ];
    let limits: String = limits
        .iter()
        .filter(|(_, values)| !values.is_empty())
        .map(|(limit, values)| format!("; {limit}: {}", values.join(", ")))
        .collect();
    format!("{}{limits}", trigger.event)
}

fn on_one_line(text: &str) -> String {
    text.lines().collect::<Vec<_>>().join(" \u{23ce} ")
}

fn step_row(step: &Step) -> [String; 5] {
    let (command, directory, called) = match &step.what {
        What::Command {
            command,
            directory,
            calls: called,
            ..
        } => (
            on_one_line(command),
            directory.clone(),
            calls(called, directory),
        ),
        What::Action { action } => (
            format!("uses {action}"),
            String::from("-"),
            String::from("-"),
        ),
    };
    let runs_here = if step.because.is_empty() {
        step.runs_here.to_string()
    } else {
        let because: Vec<String> = step.because.iter().map(ToString::to_string).collect();
        format!("{}: {}", step.runs_here, because.join("; "))
    };
    let condition = step.condition.as_deref();
    [
        command,
        directory,
        runs_here,
        condition.map_or(String::from("-"), on_one_line),
        called,
    ]
}

fn job(job: &Job) -> String {
    let mut lines = vec![
        format!("CI job {}:", job.name),
        format!("workflow: {}", job.workflow),
        format!("file: {}", job.file),
    ];
    if !job.called_from.is_empty() {
        lines.push(format!("called from: {}", job.called_from.join(", ")));
    }
    lines.extend(job.on.iter().map(|trigger| format!("on: {}", on(trigger))));
    if !job.needs.is_empty() {
        lines.push(format!("needs: {}", job.needs.join(", ")));
    }
    let conditions = job.conditions.iter();
    lines.extend(conditions.map(|words| format!("if: {}", on_one_line(words))));
    lines.extend(job.runs_on.iter().map(|runner| match runner.system {
        Some(system) => format!("runs on: {} ({system})", runner.labels),
        None => format!("runs on: {}", runner.labels),
    }));
    lines.extend(
        job.matrices
            .iter()
            .map(|matrix| format!("matrix: {matrix}")),
    );
    if let Some(not) = &job.not_followed {
        lines.push(format!(
            "not followed: {}, because {}",
            not.uses, not.because
        ));
    }
    if !job.steps.is_empty() {
        let heads = ["COMMAND", "DIRECTORY", "RUNS HERE", "IF", "CALLS"].map(String::from);
        let rows = std::iter::once(heads).chain(job.steps.iter().map(step_row));
        lines.push(table(&rows.collect::<Vec<_>>()));
    }
    let said = job.steps.iter().flat_map(|step| &step.guides);
    lines.extend(said.filter_map(|said| {
        let advice = said.advice?;
        Some(format!("{advice}: {} ({})", said.command, quoted(said)))
    }));
    lines.join("\n")
}

fn left_out(all: &[LeftOut]) -> String {
    let mut largest_first: Vec<&LeftOut> = all.iter().collect();
    largest_first.sort_by_key(|left| std::cmp::Reverse(left.files));
    let heads = ["FOLDER", "FILES", "WHY"].map(String::from);
    let rows = largest_first.iter().take(FOLDERS_SHOWN).map(|left| {
        let files = if left.files == left.of {
            left.files.to_string()
        } else {
            format!("{} of {}", left.files, left.of)
        };
        [left.folder.clone(), files, left.why.to_string()]
    });
    let rows: Vec<_> = std::iter::once(heads).chain(rows).collect();
    let mut text = format!(
        "Left out as not the repository's own (--include FOLDER reads one):\n{}",
        table(&rows)
    );
    let rest = largest_first.iter().skip(FOLDERS_SHOWN);
    let files: usize = rest.map(|left| left.files).sum();
    if files > 0 {
        text.push_str(&format!(
            "\nand {} more with {files} files, which --json lists",
            all.len() - FOLDERS_SHOWN
        ));
    }
    text
}

impl Render for View {
    fn human(&self) -> String {
        let mut parts = Vec::new();
        let with_sessions = self.sessions.is_some_and(|count| count > 0);
        if self.checks.is_empty() {
            parts.push(format!("No check is written down in {}.", self.top));
        } else {
            let rows = self.checks.iter().map(|entry| {
                let check = &entry.item;
                let from = check.from.as_ref().map_or(String::from("-"), from);
                row(
                    &check.script,
                    check.kind.to_string(),
                    from,
                    entry.usage.as_ref(),
                )
            });
            parts.push(format!(
                "Checks in {}:\n{}",
                self.top,
                headed("KIND", rows, with_sessions)
            ));
        }
        if !self.not_checks.is_empty() {
            let rows = self.not_checks.iter().map(|entry| {
                let not = &entry.item;
                row(
                    &not.script,
                    not.does.to_string(),
                    from(&not.from),
                    entry.usage.as_ref(),
                )
            });
            parts.push(format!(
                "Not checks:\n{}",
                headed("DOES", rows, with_sessions)
            ));
        }
        match self.sessions {
            Some(0) => parts.push(String::from(
                "No session transcripts found. There is no evidence of which commands ran.",
            )),
            Some(1) => parts.push(String::from("Read 1 session.")),
            Some(count) => parts.push(format!("Read {count} sessions.")),
            None => {}
        }
        if !self.undocumented.is_empty() {
            let heads = ["COMMAND", "SESSIONS", "LAST RUN"].map(String::from);
            let rows = self.undocumented.iter().map(|other| {
                let [sessions, last] = other.usage.cells();
                [other.command.clone(), sessions, last]
            });
            let rows: Vec<_> = std::iter::once(heads).chain(rows).collect();
            parts.push(format!("Undocumented commands:\n{}", table(&rows)));
        }
        if !self.no_command.is_empty() {
            let lines: Vec<String> = self
                .no_command
                .iter()
                .map(|no| format!("{}: {}", no.file, no.missing))
                .collect();
            parts.push(format!("No command known:\n{}", lines.join("\n")));
        }
        parts.extend(
            [Advice::Recommended, Advice::Discouraged]
                .into_iter()
                .filter_map(|advice| advised(self, advice)),
        );
        parts.extend(self.ci.iter().map(job));
        if !self.not_read.is_empty() {
            let lines: Vec<String> = self
                .not_read
                .iter()
                .map(|not| format!("{}: {}", not.file, not.error))
                .collect();
            parts.push(format!("Not read:\n{}", lines.join("\n")));
        }
        if !self.left_out.is_empty() {
            parts.push(left_out(&self.left_out));
        }
        if self.not_on_disk > 0 {
            parts.push(format!(
                "Tracked files skipped since they are not on disk: {}",
                self.not_on_disk
            ));
        }
        parts.join("\n\n")
    }
}
