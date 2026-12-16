use std::fmt::{self, Display};

use os::{Disk, Os};
use serde::Serialize;
use store::Store;

use crate::bytes_in_words;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reading", rename_all = "snake_case")]
pub enum DiskSpace {
    Known {
        free: u64,
        total: u64,
        warn_below: u64,
        refuse_below: u64,
    },
    Unknown {
        why: String,
    },
}

impl DiskSpace {
    pub fn read(store: &Store, os: &dyn Os) -> DiskSpace {
        match os.disk(store.state_dir()) {
            Ok(disk) => disk.into(),
            Err(why) => DiskSpace::Unknown { why },
        }
    }

    pub fn needs_owner(&self) -> bool {
        matches!(self, Self::Known { free, warn_below, .. } if free < warn_below)
    }

    pub fn refuses(&self) -> bool {
        matches!(self, Self::Known { free, refuse_below, .. } if free < refuse_below)
    }
}

impl From<Disk> for DiskSpace {
    fn from(Disk { free, total }: Disk) -> Self {
        DiskSpace::Known {
            free,
            total,
            warn_below: total.div_ceil(10).min(20 << 30),
            refuse_below: total.div_ceil(20).min(10 << 30),
        }
    }
}

impl Display for DiskSpace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "disk at the state directory: ")?;
        match self {
            Self::Unknown { why } => write!(f, "unknown ({why})"),
            Self::Known {
                free,
                total,
                warn_below,
                refuse_below,
            } => {
                write!(
                    f,
                    "{} free of {}",
                    bytes_in_words(*free),
                    bytes_in_words(*total)
                )?;
                if self.needs_owner() {
                    write!(
                        f,
                        ", below the {} warning floor",
                        bytes_in_words(*warn_below)
                    )?;
                }
                if self.refuses() {
                    write!(
                        f,
                        ". Free up disk space to start jobs again (at least {} must be free)",
                        bytes_in_words(*refuse_below)
                    )?;
                }
                Ok(())
            }
        }
    }
}
