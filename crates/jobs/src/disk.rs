use std::fmt::{self, Display};

use os::{Disk, Os};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::bytes_in_words;

const WARN_PERCENT: u64 = 10;
const REFUSE_PERCENT: u64 = 5;
const WARN_AT_MOST: u64 = 20 << 30;
const REFUSE_AT_MOST: u64 = 10 << 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

    #[deprecated(note = "use needs_operator")]
    pub fn needs_owner(&self) -> bool {
        self.needs_operator()
    }

    pub fn needs_operator(&self) -> bool {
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
            warn_below: total.div_ceil(100 / WARN_PERCENT).min(WARN_AT_MOST),
            refuse_below: total.div_ceil(100 / REFUSE_PERCENT).min(REFUSE_AT_MOST),
        }
    }
}

fn floor_in_words(bytes: u64, cap: u64, percent: u64) -> String {
    if bytes == cap {
        bytes_in_words(bytes)
    } else {
        format!("{percent}% (about {})", bytes_in_words(bytes))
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
                if self.needs_operator() {
                    write!(
                        f,
                        ", below the {} warning floor",
                        floor_in_words(*warn_below, WARN_AT_MOST, WARN_PERCENT)
                    )?;
                }
                if self.refuses() {
                    write!(
                        f,
                        ". To start jobs again, free up space until at least {} is available",
                        floor_in_words(*refuse_below, REFUSE_AT_MOST, REFUSE_PERCENT)
                    )?;
                }
                Ok(())
            }
        }
    }
}
