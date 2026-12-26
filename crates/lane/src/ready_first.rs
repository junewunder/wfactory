use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use os::RunError;

use crate::Error;
use crate::owner::OwnerScope;
use crate::session::{WF_STATE_DIR, shell_join};
use crate::tools::{CheckRunner, START_JOB_TOOL};

pub const READY_LIMIT: SignedDuration = SignedDuration::from_secs(10);
pub const READY_LIMIT_AT_MOST: SignedDuration = SignedDuration::from_mins(1);
const LAST_LINE_CHARS: usize = 400;
const CUT_SHORT: char = '…';

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remedy {
    Job(String),
    Words(String),
}

impl Remedy {
    pub fn job(name: &str) -> Remedy {
        Remedy::Job(name.to_owned())
    }

    pub fn words(what_to_do: &str) -> Remedy {
        Remedy::Words(on_one_line(what_to_do))
    }

    fn text(&self) -> &str {
        match self {
            Remedy::Job(text) | Remedy::Words(text) => text,
        }
    }
}

fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readiness {
    command: Vec<String>,
    limit: SignedDuration,
    remedy: Remedy,
}

impl Readiness {
    pub fn told_by(
        command: impl IntoIterator<Item = impl Into<String>>,
        remedy: Remedy,
    ) -> Readiness {
        Readiness {
            command: command.into_iter().map(Into::into).collect(),
            limit: READY_LIMIT,
            remedy,
        }
    }

    pub fn within(self, limit: SignedDuration) -> Readiness {
        Readiness { limit, ..self }
    }

    pub fn command(&self) -> &[String] {
        &self.command
    }

    pub fn limit(&self) -> SignedDuration {
        self.limit
    }

    pub fn remedy(&self) -> &Remedy {
        &self.remedy
    }

    pub(crate) fn that_can_be_asked(self, check: &str) -> Result<Readiness, Error> {
        let bad = |why: String| Error::BadReadiness {
            check: check.to_owned(),
            why,
        };
        if self.command.first().is_none_or(String::is_empty) {
            return Err(bad(String::from(
                "it has no command: give one that exits 0 when the check can run",
            )));
        }
        if self.remedy.text().trim().is_empty() {
            return Err(bad(String::from(
                "it does not say what to do when the check cannot run: name a job of the factory, or say it in words",
            )));
        }
        if self.limit <= SignedDuration::ZERO || self.limit > READY_LIMIT_AT_MOST {
            return Err(bad(format!(
                "its limit is {:#}: give it more than 0s and at most {READY_LIMIT_AT_MOST:#}, since every run of the check waits for it",
                self.limit
            )));
        }
        Ok(self)
    }

    pub(crate) fn with_each_word(&self, fill: impl Fn(&String) -> String) -> Readiness {
        Readiness {
            command: self.command.iter().map(&fill).collect(),
            limit: self.limit,
            remedy: match &self.remedy {
                Remedy::Words(words) => Remedy::Words(fill(words)),
                Remedy::Job(name) => Remedy::Job(name.clone()),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhatToDo {
    AsSaid(String),
    StartJob(String),
    RunAsTheJobDoes {
        job: String,
        command: Vec<String>,
        tree: PathBuf,
    },
}

impl WhatToDo {
    fn in_words(&self) -> String {
        match self {
            WhatToDo::AsSaid(words) => {
                format!(
                    "{}. Then ask for this check again",
                    words.trim_end_matches('.')
                )
            }
            WhatToDo::StartJob(job) => format!(
                "start the job {job} with {START_JOB_TOOL}, and once it has succeeded ask for this check again"
            ),
            WhatToDo::RunAsTheJobDoes { job, command, tree } => format!(
                "run `{}` in {}, as the job {job} does in its own checkout, and once it has succeeded ask for this check again",
                shell_join(command),
                tree.display()
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotReady {
    pub why: String,
    pub what_to_do: WhatToDo,
}

impl NotReady {
    pub fn in_words(&self) -> String {
        format!(
            "it cannot run here yet, which says nothing about the change: {}. What to do: {}.",
            self.why.trim_end_matches('.'),
            self.what_to_do.in_words()
        )
    }
}

impl OwnerScope {
    pub fn where_no_job_is_started(self) -> OwnerScope {
        OwnerScope {
            starts_jobs_here: false,
            ..self
        }
    }

    pub(crate) fn not_ready(
        &self,
        runner: &CheckRunner<'_>,
        (check, dir): (&str, &Path),
        readiness: &Readiness,
    ) -> Option<NotReady> {
        let began = os::call_began();
        let ran = os::run_in_a_group(
            &self.env_of_a_job(runner),
            dir,
            &readiness.command,
            readiness.limit.unsigned_abs(),
        );
        let took_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        let asked = shell_join(&readiness.command);
        let why = match ran {
            Ok(ran) if ran.code == Some(0) => None,
            Ok(ran) => {
                let how = ran
                    .code
                    .map_or_else(|| String::from("a signal"), |code| format!("exit {code}"));
                Some(match last_line(&ran.output_tail) {
                    Some(line) => format!("`{asked}` failed ({how}), and its last line is: {line}"),
                    None => format!("`{asked}` failed ({how}) and printed nothing"),
                })
            }
            Err(RunError::NoAnswer(_)) => {
                tracing::warn!(
                    name: "check.readiness_cut_off",
                    owner_session = self.server,
                    check,
                    took_ms,
                    "check.readiness_cut_off"
                );
                return None;
            }
            Err(RunError::Failed(why)) => Some(format!("`{asked}` did not run: {why}")),
        };
        tracing::info!(
            name: "check.readiness_asked",
            owner_session = self.server,
            check,
            ready = why.is_none(),
            took_ms,
            "check.readiness_asked"
        );
        why.map(|why| NotReady {
            why,
            what_to_do: self.what_to_do(&readiness.remedy),
        })
    }

    fn what_to_do(&self, remedy: &Remedy) -> WhatToDo {
        let job = match remedy {
            Remedy::Words(words) => return WhatToDo::AsSaid(on_one_line(words)),
            Remedy::Job(job) => job,
        };
        match self.may_start.iter().find(|run| run.name == *job) {
            Some(run) if !self.starts_jobs_here => WhatToDo::RunAsTheJobDoes {
                job: job.clone(),
                command: run.command.clone(),
                tree: self.checkout.clone(),
            },
            _ => WhatToDo::StartJob(job.clone()),
        }
    }

    fn env_of_a_job(&self, runner: &CheckRunner<'_>) -> BTreeMap<String, String> {
        let mut env = runner.os.environment().unwrap_or_else(|_| {
            std::env::vars_os()
                .filter_map(|(name, value)| {
                    Some((name.into_string().ok()?, value.into_string().ok()?))
                })
                .collect()
        });
        env.extend(runner.passed_env.clone());
        env.insert(
            String::from(WF_STATE_DIR),
            runner.state_dir.to_string_lossy().into_owned(),
        );
        let path = runner.os.path_for_a_job(runner.passed_env).path;
        env.extend(path.map(|path| (String::from(os::PATH), path)));
        env
    }
}

fn last_line(output: &str) -> Option<String> {
    let line = output
        .lines()
        .flat_map(|line| failures::lines_in(line.as_bytes()))
        .rfind(|line| !line.trim().is_empty())?;
    let line = on_one_line(&line);
    Some(match line.char_indices().nth(LAST_LINE_CHARS) {
        Some((at, _)) => format!("{}{CUT_SHORT}", &line[..at]),
        None => line,
    })
}
