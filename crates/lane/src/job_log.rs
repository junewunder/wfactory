use failures::{Failure, WhatFailed};
use jiff::Timestamp;

use crate::shown_output::end_as_shown;
use crate::what_failed::in_short;

const GH_KNOWS_NO_STEP: &str = "UNKNOWN STEP";
const BYTE_ORDER_MARK: char = '\u{feff}';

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
    fn read(name: Option<String>, log: String) -> FailedStep {
        FailedStep {
            read: failures::read_actions_log(&log).unwrap_or_default(),
            name,
            log,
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

struct Line<'a> {
    step: Option<&'a str>,
    text: &'a str,
}

impl<'a> Line<'a> {
    fn of(raw: &'a str) -> Line<'a> {
        let mut columns = raw.splitn(3, '\t');
        let (_job, step, said) = (columns.next(), columns.next(), columns.next());
        match (step, said.and_then(without_its_time)) {
            (Some(step), Some(text)) => Line {
                step: Some(step).filter(|step| !step.is_empty() && *step != GH_KNOWS_NO_STEP),
                text,
            },
            _ => Line {
                step: None,
                text: without_its_time(raw).unwrap_or(raw),
            },
        }
    }
}

fn without_its_time(said: &str) -> Option<&str> {
    let said = said.trim_start_matches(BYTE_ORDER_MARK);
    let (time, text) = said.split_once(' ').unwrap_or((said.trim_end(), ""));
    time.parse::<Timestamp>().is_ok().then_some(text)
}

fn steps_of(log: &str) -> Vec<FailedStep> {
    let mut steps: Vec<(Option<&str>, String)> = Vec::new();
    for Line { step, text } in log.lines().map(Line::of) {
        match steps.last_mut() {
            Some((last, log)) if *last == step => {
                log.push_str(text);
                log.push('\n');
            }
            _ => steps.push((step, format!("{text}\n"))),
        }
    }
    if steps.is_empty() {
        steps.push((None, String::new()));
    }
    steps
        .into_iter()
        .map(|(name, log)| FailedStep::read(name.map(str::to_owned), log))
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
