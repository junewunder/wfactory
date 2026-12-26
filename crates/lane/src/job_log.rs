use std::path::Path;

use failures::{AllThatFailed, Failure, WhatFailed};
use jiff::Timestamp;

use crate::git::ToolError;
use crate::pull_request::Gh;
use crate::shown_output::end_as_shown;
use crate::what_failed::in_short;

const ESCAPES_ALLOWED: &str = "--allow-escape-sequences";
const GH_KNOWS_NO_FLAG: &str = "unknown flag: --allow-escape-sequences";
const GH_KNOWS_NO_STEP: &str = "UNKNOWN STEP";
const BYTE_ORDER_MARK: char = '\u{feff}';

pub fn failures_in_job(gh: &Gh, dir: &Path, job: u64) -> Result<AllThatFailed, ToolError> {
    let log = format!("repos/{{owner}}/{{repo}}/actions/jobs/{job}/logs");
    let with_its_colours = gh.run(dir, &["api", &log, ESCAPES_ALLOWED]);
    let log = match with_its_colours {
        Err(ToolError::Failed { stderr, .. }) if stderr.contains(GH_KNOWS_NO_FLAG) => {
            gh.run(dir, &["api", &log])
        }
        answered => answered,
    }?;
    Ok(failures_in(&log))
}

fn failures_in(log: &str) -> AllThatFailed {
    messages_by_step(log)
        .iter()
        .map(|(_, messages)| {
            failures::all_that_failed_in_an_actions_log(messages.iter().map(String::as_str))
        })
        .fold(AllThatFailed::default(), AllThatFailed::and)
}

pub(crate) struct FailedJob<'a> {
    job: &'a str,
    name: &'a str,
    heading: String,
    steps: Vec<FailedStep>,
}

struct FailedStep {
    name: Option<String>,
    log: String,
    read: WhatFailed,
}

#[derive(Clone, PartialEq)]
enum Said {
    Failed(Failure),
    NotFinished(String),
    Ended(String),
}

#[derive(Clone, PartialEq)]
struct Place<'a> {
    job: &'a str,
    name: &'a str,
    heading: &'a str,
    step: Option<&'a str>,
}

impl<'a> FailedJob<'a> {
    pub(crate) fn read(job: &'a str, name: &'a str, heading: &str, log: &str) -> FailedJob<'a> {
        FailedJob {
            job,
            name,
            heading: heading.to_owned(),
            steps: steps_of(log),
        }
    }

    fn says(&self, end_bytes: usize) -> impl Iterator<Item = (Said, Place<'_>)> {
        let ends = self.steps.iter().filter(|step| step.gives_its_end());
        let end_bytes = end_bytes / ends.count().max(1);
        self.steps.iter().flat_map(move |step| {
            let place = Place {
                job: self.job,
                name: self.name,
                heading: &self.heading,
                step: step.name.as_deref(),
            };
            step.says(end_bytes)
                .into_iter()
                .map(move |said| (said, place.clone()))
        })
    }
}

impl FailedStep {
    fn read(name: Option<String>, messages: &[String]) -> FailedStep {
        let read = failures::read_actions_log(messages.iter().map(String::as_str));
        FailedStep {
            read: read.unwrap_or_default(),
            name,
            log: messages.join("\n"),
        }
    }

    fn gives_its_end(&self) -> bool {
        self.name.is_none() || self.read.failures.is_empty()
    }

    fn says(&self, end_bytes: usize) -> Vec<Said> {
        let failed = self.read.failures.iter().cloned().map(Said::Failed);
        let not_finished = self.read.started_and_not_finished.iter().cloned();
        let ended = self
            .gives_its_end()
            .then(|| end_as_shown(self.log.as_bytes(), end_bytes))
            .map(|end| Said::Ended(end.trim_end().to_owned()));
        failed
            .chain(not_finished.map(Said::NotFinished))
            .chain(ended)
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Columns<'a> {
    job: &'a str,
    step: &'a str,
}

impl<'a> Columns<'a> {
    fn cut_from(raw: &'a str) -> Option<(Columns<'a>, &'a str)> {
        let mut cut = raw.splitn(3, '\t');
        let (job, step) = (cut.next()?, cut.next()?);
        Some((Columns { job, step }, cut.next().unwrap_or_default()))
    }

    fn step_name(self) -> Option<&'a str> {
        Some(self.step).filter(|step| !step.is_empty() && *step != GH_KNOWS_NO_STEP)
    }
}

enum Line<'a> {
    BeginsAMessage(Option<Columns<'a>>, &'a str),
    GoesOn(&'a str),
}

impl<'a> Line<'a> {
    fn after(before: Option<Columns<'a>>, raw: &'a str) -> Line<'a> {
        if let Some((columns, said)) = Columns::cut_from(raw) {
            if let Some(text) = without_its_time(said) {
                return Line::BeginsAMessage(Some(columns), text);
            }
            if before == Some(columns) {
                return Line::GoesOn(said);
            }
        }
        Line::BeginsAMessage(None, without_its_time(raw).unwrap_or(raw))
    }
}

fn without_its_time(said: &str) -> Option<&str> {
    let said = said.trim_start_matches(BYTE_ORDER_MARK);
    let (time, text) = said.split_once(' ').unwrap_or((said.trim_end(), ""));
    time.parse::<Timestamp>().is_ok().then_some(text)
}

fn messages_by_step(log: &str) -> Vec<(Option<&str>, Vec<String>)> {
    let mut steps: Vec<(Option<&str>, Vec<String>)> = Vec::new();
    let mut before = None;
    for raw in log.lines() {
        let last = steps.last_mut();
        match (Line::after(before, raw), last) {
            (Line::GoesOn(text), Some((_, messages))) => {
                if let Some(message) = messages.last_mut() {
                    message.push('\n');
                    message.push_str(text);
                }
            }
            (Line::GoesOn(text), None) => steps.push((None, vec![text.to_owned()])),
            (Line::BeginsAMessage(columns, text), last) => {
                before = columns;
                let step = columns.and_then(Columns::step_name);
                match last {
                    Some((name, messages)) if *name == step => messages.push(text.to_owned()),
                    _ => steps.push((step, vec![text.to_owned()])),
                }
            }
        }
    }
    if steps.is_empty() {
        steps.push((None, Vec::new()));
    }
    steps
}

fn steps_of(log: &str) -> Vec<FailedStep> {
    messages_by_step(log)
        .into_iter()
        .map(|(name, messages)| FailedStep::read(name.map(str::to_owned), &messages))
        .collect()
}

pub(crate) fn whole_log_of<'j>(jobs: impl IntoIterator<Item = &'j str>) -> String {
    let commands: Vec<String> = jobs
        .into_iter()
        .map(|job| format!("`gh run view --job {job} --log`"))
        .collect();
    format!("To read the whole log: {}.", commands.join(", "))
}

pub(crate) fn in_the_log(job: &str, log: &str, end_bytes: usize) -> String {
    let name = format!("job {job}");
    let job = FailedJob::read(job, &name, "", log);
    let blocks: Vec<String> = by_places(job.says(end_bytes))
        .iter()
        .map(|(places, said)| in_words(places, said))
        .collect();
    blocks.join("\n\n")
}

pub(crate) fn in_the_logs(jobs: &[FailedJob<'_>], end_bytes: usize) -> Vec<String> {
    let said = jobs.iter().flat_map(|job| job.says(end_bytes));
    let blocks = by_places(said).into_iter().map(|(places, said)| {
        let mut jobs: Vec<(&str, &str)> = places
            .iter()
            .map(|place| (place.job, place.heading))
            .collect();
        jobs.dedup();
        (jobs, in_words(&places, &said))
    });
    grouped(blocks)
        .into_iter()
        .map(|(jobs, blocks)| {
            let headings: Vec<&str> = jobs.iter().map(|(_, heading)| *heading).collect();
            format!(
                "{}\n\n{}\n\n{}",
                headings.join("\n"),
                blocks.join("\n\n"),
                whole_log_of(jobs.iter().map(|(job, _)| *job))
            )
        })
        .collect()
}

fn by_places<'a>(
    said: impl Iterator<Item = (Said, Place<'a>)>,
) -> Vec<(Vec<Place<'a>>, Vec<Said>)> {
    grouped(grouped(said).into_iter().map(|(said, mut places)| {
        places.dedup();
        (places, said)
    }))
}

fn grouped<K: PartialEq, V>(pairs: impl Iterator<Item = (K, V)>) -> Vec<(K, Vec<V>)> {
    let mut groups: Vec<(K, Vec<V>)> = Vec::new();
    for (key, value) in pairs {
        match groups.iter_mut().find(|(known, _)| *known == key) {
            Some((_, values)) => values.push(value),
            None => groups.push((key, vec![value])),
        }
    }
    groups
}

fn in_words(places: &[Place<'_>], said: &[Said]) -> String {
    let mut words = steps_in_words(places);
    let mut read = WhatFailed::default();
    let mut ends = Vec::new();
    for said in said {
        match said {
            Said::Failed(failure) => read.failures.push(failure.clone()),
            Said::NotFinished(test) => read.started_and_not_finished.push(test.clone()),
            Said::Ended(end) => ends.push(end.as_str()),
        }
    }
    if let Some(shown) = in_short(&read, &[]) {
        words.push_str(&shown);
    }
    for end in ends {
        words.push_str(&match end {
            "" => String::from("The log is empty.\n"),
            end => format!("The log ends:\n{end}\n"),
        });
    }
    words.trim_end().to_owned()
}

fn steps_in_words(places: &[Place<'_>]) -> String {
    let in_one_step = places.windows(2).all(|two| two[0].step == two[1].step);
    if in_one_step {
        return match places.first().and_then(|place| place.step) {
            Some(step) => format!("The step {step} failed.\n"),
            None => String::new(),
        };
    }
    places
        .iter()
        .map(|place| match place.step {
            Some(step) => format!("The step {step} of {} failed.\n", place.name),
            None => format!("The log of {} names no step.\n", place.name),
        })
        .collect()
}
