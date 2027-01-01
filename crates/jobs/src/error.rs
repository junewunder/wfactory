use std::path::PathBuf;

use machines::Illegal;

use crate::{Ended, JobId, NoRoom, SLOT_NAME_RULE, UnderAnotherRunner};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot make a temporary folder for the job in /var/tmp: {0}")]
    TemporaryFolder(std::io::Error),
    #[error("job {0}: no such job")]
    NoSuchJob(JobId),
    #[error("tag {tag} already names job {job}: a tag starts one job, never a second")]
    TagTaken { tag: String, job: JobId },
    #[error("{0}")]
    NoRoom(Box<NoRoom>),
    #[error("admitted and not started, as its caller had withdrawn: {0}")]
    Withdrawn(String),
    #[error("not started, as what it needs could not be written down for other jobs to count: {0}")]
    NotReserved(String),
    #[error("{0:?} {SLOT_NAME_RULE}")]
    BadSlot(String),
    #[error(
        "the slot {slot} has no limit on this machine, so every job would still take it and a hold would keep none out: add the line `{slot} = 1` under [slots] in {}, or run machine set slots.{slot} 1, or write .slot({slot:?}, 1) in the factory", file.display()
    )]
    NoLimitToHold { slot: String, file: PathBuf },
    #[error("job {0} is not a hold: name the id that job hold printed")]
    NoHold(JobId),
    #[error(
        "the hold {0} is over, so nothing starts inside it: take the slot again with job hold, or start the job without the hold"
    )]
    HoldOver(JobId),
    #[error(transparent)]
    BadMachineFile(#[from] crate::BadMachineFile),
    #[error("job {id} cannot be stopped: it already ended, {ended}")]
    AlreadyEnded { id: JobId, ended: Ended },
    #[error("job {id} cannot be followed or stopped: {under}")]
    UnderAnotherRunner {
        id: JobId,
        under: UnderAnotherRunner,
    },
    #[error("job {0} cannot be stopped: it is already stopping")]
    AlreadyStopping(JobId),
    #[error(transparent)]
    Illegal(#[from] Illegal),
    #[error("job {id}: column {column} holds {value:?}, which is not a valid value")]
    Corrupt {
        id: JobId,
        column: &'static str,
        value: String,
    },
    #[error(transparent)]
    BadName(#[from] os::BadName),
    #[error(transparent)]
    Unreachable(#[from] os::Unreachable),
    #[error("cannot write a job's record as JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Store(store::Error),
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl From<store::Error> for Error {
    fn from(error: store::Error) -> Error {
        match error {
            store::Error::Illegal(illegal) => Error::Illegal(illegal),
            store::Error::Sqlite(sqlite) => Error::Sqlite(sqlite),
            other => Error::Store(other),
        }
    }
}
