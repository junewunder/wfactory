use std::collections::BTreeSet;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use machines::experiment::State;

use crate::{Arm, Id, Record, Records, SessionCount, Slot, Trial, Verdict};

pub const TRIALS_DIRECTORY: &str = "trials";
const OUTSIDE_ANY_EXPERIMENT: &str = "no-experiment";
const EXTENSION: &str = "json";

#[derive(Debug, thiserror::Error)]
pub enum TrialError {
    #[error("the trial's {0} is blank: fill it in")]
    Blank(&'static str),
    #[error(
        "the trial has no verdict and gives no reason: say in the verdict's reason why the sealed check could not judge it"
    )]
    NoReason,
    #[error("the trial ended at {ended}, before it started at {started}: correct the times")]
    EndsBeforeItStarts {
        started: Timestamp,
        ended: Timestamp,
    },
    #[error(
        "the trial names experiment {id}, which this checkout does not have ({} does not exist): name one that experiment list shows and experiment start has set running, or none for a trial outside any experiment", path.display()
    )]
    UnknownExperiment { id: Id, path: PathBuf },
    #[error(
        "{title} is {status}, and only a running experiment takes trials: {}experiment start {id}, then add the trial again",
        if *status == State::Closed { "reopen it, run " } else { "run " }
    )]
    NotRunning {
        id: Id,
        title: String,
        status: State,
    },
    #[error(
        "repeat {} of case {} under arm {} ({}) is already recorded for {title}: the next free repeat is {free}",
        slot.repeat, slot.case, slot.arm.name, slot.arm.fingerprint
    )]
    AlreadyRecorded {
        title: String,
        slot: Box<Slot>,
        free: u32,
    },
    #[error(
        "the first trial {title} recorded under arm {arm} fixed that arm's fingerprint at {fixed}, and the arm asked for has {asked}, so it was changed since: put the arm back as it was, or run experiment new with --extends {id} and try the changed arm there, on held-out cases {title} did not use"
    )]
    ArmChanged {
        id: Id,
        title: String,
        arm: String,
        fixed: String,
        asked: String,
    },
    #[error(
        "{title} has used {count} and starts no more trials: close it with what it found, or run experiment new with --extends {id} for a budget of its own"
    )]
    BudgetUsedUp {
        id: Id,
        title: String,
        count: SessionCount,
    },
    #[error(
        "{title} runs no trial of the case {case} under its changed arm, because {why}. Run one that experiment plan {id} lists as left to run, or close the experiment"
    )]
    SetAside {
        id: Id,
        title: String,
        case: String,
        why: String,
    },
    #[error(transparent)]
    Experiment(#[from] crate::Error),
    #[error("{} is not a trial record: correct it, or move it away: {why}", path.display())]
    Unparsed {
        path: PathBuf,
        why: serde_json::Error,
    },
    #[error("cannot write the trial as JSON: {0}")]
    Unwritten(serde_json::Error),
    #[error("cannot {doing} {}: {why}", path.display())]
    Io {
        doing: &'static str,
        path: PathBuf,
        why: std::io::Error,
    },
}

#[derive(Debug, Clone)]
pub struct Trials {
    directory: PathBuf,
}

impl Trials {
    pub fn of_state_dir(state_dir: &Path) -> Trials {
        Trials {
            directory: state_dir.join(TRIALS_DIRECTORY),
        }
    }

    pub fn append(&self, trial: &Trial, records: &Records) -> Result<PathBuf, TrialError> {
        check(trial)?;
        let experiment = trial
            .experiment
            .map(|id| running(records, id))
            .transpose()?;
        let folder = self.folder(trial.experiment);
        std::fs::create_dir_all(&folder).map_err(|why| io("create", &folder, why))?;
        let _held_until_written = File::open(&folder)
            .and_then(|opened| opened.lock().map(|()| opened))
            .map_err(|why| io("lock", &folder, why))?;
        if let Some(experiment) = experiment {
            self.refuse_a_misfit(&trial.slot(), &experiment)?;
        }
        let path = folder.join(format!("{}.{EXTENSION}", uuid::Uuid::now_v7()));
        write(trial, &folder, &path)?;
        tracing::info!(
            name: "trial.recorded",
            experiment = trial.experiment.map(tracing::field::display),
            case = trial.case,
            arm = trial.arm.name,
            fingerprint = trial.arm.fingerprint,
            repeat = trial.repeat,
            verdict = %trial.verdict,
            path = %path.display(),
            "trial.recorded"
        );
        Ok(path)
    }

    pub fn takes(&self, id: Id, slot: &Slot, records: &Records) -> Result<Record, TrialError> {
        let experiment = running(records, id)?;
        self.refuse_a_misfit(slot, &experiment)?;
        Ok(experiment)
    }

    pub fn recorded(
        &self,
        experiment: Option<Id>,
        slot: &Slot,
    ) -> Result<Option<(PathBuf, Trial)>, TrialError> {
        Ok(kept_in(&self.folder(experiment))?
            .into_iter()
            .find(|(_, trial)| trial.slot() == *slot))
    }

    pub fn of_experiment(&self, id: Id) -> Result<Vec<Trial>, TrialError> {
        read_all(&self.folder(Some(id)))
    }

    pub fn outside_any_experiment(&self) -> Result<Vec<Trial>, TrialError> {
        read_all(&self.folder(None))
    }

    pub fn all(&self) -> Result<Vec<Trial>, TrialError> {
        let mut all = Vec::new();
        for folder in listed(&self.directory)? {
            if folder.is_dir() {
                all.extend(read_all(&folder)?);
            }
        }
        Ok(all)
    }

    fn folder(&self, experiment: Option<Id>) -> PathBuf {
        self.directory
            .join(experiment.map_or_else(|| OUTSIDE_ANY_EXPERIMENT.to_owned(), |id| id.to_string()))
    }

    fn refuse_a_misfit(&self, slot: &Slot, experiment: &Record) -> Result<(), TrialError> {
        let oldest_first = self.of_experiment(experiment.id())?;
        refuse_a_changed_arm(&oldest_first, &slot.arm, experiment)?;
        refuse_a_second(&oldest_first, slot, experiment)
    }
}

fn refuse_a_changed_arm(
    oldest_first: &[Trial],
    asked: &Arm,
    experiment: &Record,
) -> Result<(), TrialError> {
    match oldest_first
        .iter()
        .find(|trial| trial.arm.name == asked.name)
    {
        Some(first) if first.arm.fingerprint != asked.fingerprint => Err(TrialError::ArmChanged {
            id: experiment.id(),
            title: experiment.title(),
            arm: asked.name.clone(),
            fixed: first.arm.fingerprint.clone(),
            asked: asked.fingerprint.clone(),
        }),
        Some(_) | None => Ok(()),
    }
}

fn refuse_a_second(recorded: &[Trial], slot: &Slot, experiment: &Record) -> Result<(), TrialError> {
    let taken: BTreeSet<u32> = recorded
        .iter()
        .filter(|other| other.case == slot.case && other.arm == slot.arm)
        .map(|other| other.repeat.get())
        .collect();
    let asked = slot.repeat.get();
    if !taken.contains(&asked) {
        return Ok(());
    }
    let free = (asked..=u32::MAX)
        .chain(1..asked)
        .find(|repeat| !taken.contains(repeat))
        .unwrap_or(asked);
    Err(TrialError::AlreadyRecorded {
        title: experiment.title(),
        slot: Box::new(slot.clone()),
        free,
    })
}

fn check(trial: &Trial) -> Result<(), TrialError> {
    let named = [
        ("case", &trial.case),
        ("arm's name", &trial.arm.name),
        ("arm's fingerprint", &trial.arm.fingerprint),
        ("worker's name", &trial.worker.name),
        ("factory build", &trial.factory_build),
        ("ending", &trial.ending.how),
        ("evidence", &trial.evidence),
    ];
    let sessions = trial.sessions.iter().map(|id| ("session id", id));
    let case_fingerprint = trial
        .case_fingerprint
        .iter()
        .map(|it| ("case fingerprint", it));
    for (field, text) in named.into_iter().chain(sessions).chain(case_fingerprint) {
        if text.trim().is_empty() {
            return Err(TrialError::Blank(field));
        }
    }
    if matches!(&trial.verdict, Verdict::NoVerdict { reason } if reason.trim().is_empty()) {
        return Err(TrialError::NoReason);
    }
    if trial.ended < trial.started {
        return Err(TrialError::EndsBeforeItStarts {
            started: trial.started,
            ended: trial.ended,
        });
    }
    Ok(())
}

fn running(records: &Records, id: Id) -> Result<Record, TrialError> {
    let record = records.read(id).map_err(|error| match error {
        crate::Error::Missing { id, path } => TrialError::UnknownExperiment { id, path },
        other => TrialError::Experiment(other),
    })?;
    match record.status() {
        State::Running => Ok(record),
        status @ (State::Open | State::Closed) => Err(TrialError::NotRunning {
            id,
            title: record.title(),
            status,
        }),
    }
}

fn read_all(folder: &Path) -> Result<Vec<Trial>, TrialError> {
    let kept = kept_in(folder)?;
    Ok(kept.into_iter().map(|(_, trial)| trial).collect())
}

fn kept_in(folder: &Path) -> Result<Vec<(PathBuf, Trial)>, TrialError> {
    listed(folder)?
        .into_iter()
        .filter(|path| path.extension().is_some_and(|found| found == EXTENSION))
        .map(read)
        .collect()
}

fn listed(folder: &Path) -> Result<Vec<PathBuf>, TrialError> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(why) if why.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(why) => return Err(io("list", folder, why)),
    };
    let mut paths = Vec::new();
    for entry in entries {
        paths.push(entry.map_err(|why| io("list", folder, why))?.path());
    }
    paths.sort();
    Ok(paths)
}

fn read(path: PathBuf) -> Result<(PathBuf, Trial), TrialError> {
    let bytes = std::fs::read(&path).map_err(|why| io("read", &path, why))?;
    match serde_json::from_slice(&bytes) {
        Ok(trial) => Ok((path, trial)),
        Err(why) => Err(TrialError::Unparsed { path, why }),
    }
}

fn write(trial: &Trial, folder: &Path, path: &Path) -> Result<(), TrialError> {
    let mut text = serde_json::to_vec_pretty(trial).map_err(TrialError::Unwritten)?;
    text.push(b'\n');
    let mut file =
        tempfile::NamedTempFile::new_in(folder).map_err(|why| io("write in", folder, why))?;
    file.write_all(&text)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|why| io("write in", folder, why))?;
    file.persist_noclobber(path)
        .map_err(|failed| io("write", path, failed.error))?;
    Ok(())
}

fn io(doing: &'static str, path: &Path, why: std::io::Error) -> TrialError {
    TrialError::Io {
        doing,
        path: path.to_path_buf(),
        why,
    }
}
