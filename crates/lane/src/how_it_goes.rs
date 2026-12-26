use std::path::Path;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use jobs::{EarlierGoodRuns, Job};

use crate::Error;
use crate::tools::{CheckRunner, Unanswered};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HowItGoes {
    pub earlier: EarlierGoodRuns,
    pub processor: ProcessorTime,
    pub printed: LastPrinted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessorTime {
    SinceItStarted { used: Duration },
    SinceTheLastLook { used: Duration, ago: SignedDuration },
    Unread { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastPrinted {
    Nothing,
    At { at: Timestamp, ago: SignedDuration },
    Unread { why: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LastLook {
    at: Timestamp,
    used: Duration,
}

impl Unanswered {
    pub fn keep_later_looks_of(&mut self, elsewhere: &Unanswered) {
        for (job, look) in &elsewhere.looks {
            let is_later = self.looks.get(job).is_none_or(|kept| kept.at < look.at);
            if is_later {
                self.looks.insert(*job, *look);
            }
        }
    }
}

impl HowItGoes {
    pub(crate) fn look(
        runner: &mut CheckRunner<'_>,
        job: &Job,
        unanswered: &mut Unanswered,
    ) -> Result<HowItGoes, Error> {
        let now = runner.clock.now();
        Ok(HowItGoes {
            earlier: runner.jobs().earlier_good_runs(job)?,
            processor: ProcessorTime::look(runner.os, job, unanswered, now),
            printed: LastPrinted::look(&job.spec.output, now),
        })
    }

    pub fn in_words(&self) -> String {
        format!(
            "{} {} {}",
            earlier_as_a_sentence(&self.earlier),
            self.processor.in_words(),
            self.printed.in_words()
        )
    }
}

pub(crate) fn earlier_as_a_sentence(earlier: &EarlierGoodRuns) -> String {
    let words = earlier.in_words();
    let mut letters = words.chars();
    let first = letters.next().map(|letter| letter.to_ascii_uppercase());
    format!(
        "{}{}.",
        first.into_iter().collect::<String>(),
        letters.as_str()
    )
}

impl ProcessorTime {
    fn look(
        os: &dyn os::Os,
        job: &Job,
        unanswered: &mut Unanswered,
        now: Timestamp,
    ) -> ProcessorTime {
        let last = unanswered.looks.remove(&job.id);
        let used = match os.cpu_used(&job.name) {
            Ok(Some(used)) => used,
            Ok(None) => {
                return ProcessorTime::Unread {
                    why: format!("{} gives none for this job", os.runner_name()),
                };
            }
            Err(unreachable) => {
                return ProcessorTime::Unread {
                    why: on_one_line(&unreachable.why),
                };
            }
        };
        unanswered.looks.insert(job.id, LastLook { at: now, used });
        match last.and_then(|last| Some((last.at, used.checked_sub(last.used)?))) {
            Some((at, used)) => ProcessorTime::SinceTheLastLook {
                used,
                ago: since(at, now),
            },
            None => ProcessorTime::SinceItStarted { used },
        }
    }

    fn in_words(&self) -> String {
        match self {
            ProcessorTime::SinceItStarted { used } => {
                format!("It used {} since it started.", used_in_words(*used))
            }
            ProcessorTime::SinceTheLastLook { used, ago } => format!(
                "It used {} since the last look, {ago:#} ago.",
                used_in_words(*used)
            ),
            ProcessorTime::Unread { why } => {
                format!("How much processor time it used cannot be read: {why}.")
            }
        }
    }
}

impl LastPrinted {
    pub(crate) fn look(output: &Path, now: Timestamp) -> LastPrinted {
        let found = std::fs::metadata(output).and_then(|file| Ok((file.len(), file.modified()?)));
        let grew = match found {
            Ok((0, _)) => return LastPrinted::Nothing,
            Ok((_, grew)) => Timestamp::try_from(grew).map_err(|error| error.to_string()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return LastPrinted::Nothing;
            }
            Err(error) => Err(error.to_string()),
        };
        match grew {
            Ok(at) => LastPrinted::At {
                at,
                ago: since(at, now),
            },
            Err(why) => LastPrinted::Unread {
                why: on_one_line(&why),
            },
        }
    }

    fn in_words(&self) -> String {
        match self {
            LastPrinted::Nothing => String::from("It has printed nothing yet."),
            LastPrinted::At { at, ago } => {
                format!("Its output last grew at {at:.0}, {ago:#} ago.")
            }
            LastPrinted::Unread { why } => {
                format!("When its output last grew cannot be read: {why}.")
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn of_a_first_run() -> Box<HowItGoes> {
    Box::new(HowItGoes {
        earlier: EarlierGoodRuns::of(&[]),
        processor: ProcessorTime::SinceItStarted {
            used: Duration::ZERO,
        },
        printed: LastPrinted::Nothing,
    })
}

fn since(at: Timestamp, now: Timestamp) -> SignedDuration {
    SignedDuration::from_secs(now.duration_since(at).as_secs().max(0))
}

fn used_in_words(used: Duration) -> String {
    const EXACT_BELOW: Duration = Duration::from_secs(10);
    let shown = if used >= EXACT_BELOW {
        Duration::from_secs(used.as_secs())
    } else {
        Duration::from_millis(u64::try_from(used.as_millis()).unwrap_or(u64::MAX))
    };
    if used.is_zero() {
        String::from("no processor time")
    } else if shown.is_zero() {
        String::from("under 1ms of processor time")
    } else {
        let shown = SignedDuration::try_from(shown).unwrap_or(SignedDuration::MAX);
        format!("{shown:#} of processor time")
    }
}

fn on_one_line(why: &str) -> String {
    let words: Vec<&str> = why.split_whitespace().collect();
    words.join(" ").trim_end_matches('.').to_owned()
}
