use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;

use crate::draw::GENERATOR;
use crate::recording::Recording;
use crate::settings::SETTINGS;
use crate::source::Library;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "standing", rename_all = "snake_case")]
pub enum Standing {
    Current,
    OutOfDate { reasons: Vec<Changed> },
    Unknown { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "changed", rename_all = "snake_case")]
pub enum Changed {
    File { path: String },
    FileGone { path: String },
    FileNewlyReached { path: String },
    FunctionGone { original: String },
    Inputs { recorded: String, now: String },
    Python { recorded: String, now: String },
    Unicode { recorded: String, now: String },
    Generator { recorded: u32, now: u32 },
}

impl Standing {
    pub fn of(recording: &Recording, library: &Library) -> Standing {
        let function = library
            .functions
            .iter()
            .find(|function| function.original() == recording.original);
        let mut reasons: Vec<Changed> = recording
            .files
            .iter()
            .filter_map(|(path, recorded)| match library.files.get(path) {
                None => Some(Changed::FileGone { path: path.clone() }),
                Some(now) if now != recorded => Some(Changed::File { path: path.clone() }),
                Some(_) => None,
            })
            .collect();
        reasons.extend(
            function
                .iter()
                .flat_map(|function| function.files.keys())
                .filter(|path| !recording.files.contains_key(*path))
                .map(|path| Changed::FileNewlyReached { path: path.clone() }),
        );
        if function.is_none() {
            reasons.push(Changed::FunctionGone {
                original: recording.original.clone(),
            });
        }
        if let Some(function) = function
            && function.inputs != recording.inputs
        {
            reasons.push(Changed::Inputs {
                recorded: shown(&recording.inputs),
                now: shown(&function.inputs),
            });
        }
        if recording.python != library.python {
            reasons.push(Changed::Python {
                recorded: recording.python.clone(),
                now: library.python.clone(),
            });
        }
        if recording.unicode != library.unicode {
            reasons.push(Changed::Unicode {
                recorded: recording.unicode.clone(),
                now: library.unicode.clone(),
            });
        }
        if recording.generator != GENERATOR {
            reasons.push(Changed::Generator {
                recorded: recording.generator,
                now: GENERATOR,
            });
        }
        match reasons.is_empty() {
            true => Standing::Current,
            false => Standing::OutOfDate { reasons },
        }
    }
}

fn shown(inputs: &BTreeMap<String, String>) -> String {
    if inputs.is_empty() {
        return String::from("no inputs");
    }
    let given = inputs
        .iter()
        .map(|(name, given)| format!("{name}: {given}"));
    given.collect::<Vec<_>>().join(", ")
}

impl fmt::Display for Changed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Changed::File { path } => write!(f, "{path} changed"),
            Changed::FileGone { path } => write!(f, "{path} is gone"),
            Changed::FileNewlyReached { path } => {
                write!(f, "{path} is now reached and was not when recorded")
            }
            Changed::FunctionGone { original } => {
                write!(f, "{original} is no longer found in the library")
            }
            Changed::Inputs { recorded, now } => {
                write!(f, "{SETTINGS} gave it {recorded} and gives it {now}")
            }
            Changed::Python { recorded, now } => {
                write!(f, "Python was {recorded} and is {now}")
            }
            Changed::Unicode { recorded, now } => {
                write!(f, "Unicode was {recorded} and is {now}")
            }
            Changed::Generator { recorded, now } => {
                write!(f, "the input generator was {recorded} and is {now}")
            }
        }
    }
}
