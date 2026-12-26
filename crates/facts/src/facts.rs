use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::check::{Checks, NamedChecks};
use crate::formats::{Fact, Format, versions_in_words};
use crate::harness::{self, Fingerprint, Harness};

const DERIVATION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartedBy {
    Person,
    Program,
    Lane { unit: i64, attempt: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    AfterAnAnswer,
    Interrupted,
    OnAProviderError,
    StillOpen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Transcript,
    DeletedTranscript,
    Log,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedAs {
    pub derivation: u32,
    pub named_checks: Fingerprint,
}

impl DerivedAs {
    pub(crate) fn now(named: &NamedChecks) -> DerivedAs {
        DerivedAs {
            derivation: DERIVATION,
            named_checks: named.fingerprint(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub session: String,
    pub started_by: Option<StartedBy>,
    pub app: String,
    pub models: Option<Vec<String>>,
    pub first_event: Option<Timestamp>,
    pub last_event: Option<Timestamp>,
    pub calls: Option<u64>,
    pub failed_calls: Option<u64>,
    pub edits: Option<u64>,
    pub checks: Option<Checks>,
    pub guards: Option<BTreeMap<String, u64>>,
    pub guides: Option<BTreeMap<String, u64>>,
    #[serde(skip_deserializing)]
    pub harness: Option<Harness>,
    pub ended: Option<Ended>,
    pub read_from: Source,
    pub broken_lines: Option<u64>,
    pub formats: Option<Vec<Format>>,
    pub unknown_items: Option<u64>,
    pub derived_as: DerivedAs,
}

const UNKNOWN: &str = "unknown";

fn or_unknown<T: ToString>(known: Option<T>) -> String {
    known.map_or_else(|| String::from(UNKNOWN), |known| known.to_string())
}

fn in_seconds(at: Option<Timestamp>) -> String {
    or_unknown(at.map(|at| format!("{at:.0}")))
}

impl std::fmt::Display for StartedBy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartedBy::Person => f.write_str("a person"),
            StartedBy::Program => f.write_str("a program"),
            StartedBy::Lane { unit, attempt } => {
                write!(f, "a lane, for unit {unit} at attempt {attempt}")
            }
        }
    }
}

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Ended::AfterAnAnswer => "after an answer",
            Ended::Interrupted => "interrupted",
            Ended::OnAProviderError => "on a provider error",
            Ended::StillOpen => "still open",
        })
    }
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Source::Transcript => "transcript",
            Source::DeletedTranscript => "deleted transcript",
            Source::Log => "log",
        })
    }
}

impl std::fmt::Display for Checks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.run == 0 {
            return f.write_str("none");
        }
        let counted = [
            (self.passed, "passed"),
            (self.failed, "failed"),
            (self.unknown, "unknown"),
        ];
        let words: Vec<String> = counted
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, how)| format!("{count} {how}"))
            .collect();
        write!(f, "{} run: {}", self.run, words.join(", "))
    }
}

fn names_in_words(counted: Option<&BTreeMap<String, u64>>) -> String {
    match counted {
        None => String::from(UNKNOWN),
        Some(counted) if counted.is_empty() => String::from("none"),
        Some(counted) => counted
            .iter()
            .map(|(name, times)| match times {
                1 => name.clone(),
                times => format!("{name} ({times} times)"),
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

impl Facts {
    pub(crate) fn formats(&self) -> &[Format] {
        self.formats.as_deref().unwrap_or_default()
    }

    pub(crate) fn distrust(&mut self) {
        let unknown: Vec<Fact> = self
            .formats()
            .iter()
            .flat_map(|format| format.unknown.iter().copied())
            .collect();
        for fact in unknown {
            match fact {
                Fact::Models => self.models = None,
                Fact::Times => (self.first_event, self.last_event) = (None, None),
                Fact::Calls => self.calls = None,
                Fact::FailedCalls => self.failed_calls = None,
                Fact::Edits => self.edits = None,
                Fact::Checks => self.checks = None,
                Fact::Ended => self.ended = None,
                Fact::Tokens => {}
            }
        }
    }

    fn app_in_words(&self) -> String {
        match self.formats() {
            [] => self.app.clone(),
            formats => format!(
                "{} {}",
                self.app,
                versions_in_words(formats.iter().map(|format| format.version.as_deref()))
            ),
        }
    }

    fn unfamiliar_in_words(&self) -> String {
        let told: Vec<String> = self
            .formats()
            .iter()
            .filter(|format| !format.is_understood())
            .map(Format::in_words)
            .collect();
        match (&self.formats, told.as_slice()) {
            (None, _) => String::from(UNKNOWN),
            (Some(_), []) => String::from("nothing"),
            (Some(_), told) => told.join("; "),
        }
    }

    pub fn row(&self) -> Vec<String> {
        vec![
            self.session.clone(),
            match self.started_by {
                Some(StartedBy::Lane { unit, .. }) => format!("lane, unit {unit}"),
                started_by => or_unknown(started_by),
            },
            in_seconds(self.first_event),
            in_seconds(self.last_event),
            or_unknown(self.calls),
            or_unknown(self.edits),
            or_unknown(self.checks),
            or_unknown(self.ended),
            self.read_from.to_string(),
        ]
    }

    pub const COLUMNS: &[&str] = &[
        "SESSION",
        "STARTED BY",
        "FIRST EVENT",
        "LAST EVENT",
        "CALLS",
        "EDITS",
        "CHECKS",
        "ENDED",
        "READ FROM",
    ];

    pub fn in_words(&self) -> String {
        let models = match self.models.as_deref() {
            None => String::from(UNKNOWN),
            Some([]) => String::from("none answered"),
            Some(models) => models.join(", "),
        };
        let calls = match (self.calls, self.failed_calls) {
            (Some(calls), Some(failed)) => format!("{calls}, {failed} of them failed"),
            (Some(calls), None) => format!("{calls}, how many failed is unknown"),
            (None, _) => String::from(UNKNOWN),
        };
        let without = match self.broken_lines {
            None | Some(0) => String::new(),
            Some(broken) => format!(", without {broken} lines that could not be read"),
        };
        let unknown = match self.unknown_items {
            None | Some(0) => String::new(),
            Some(unknown) => format!(", with {unknown} items of a kind wf does not know"),
        };
        let read_from = match self.read_from {
            Source::Log => String::from("the log: no transcript of it was found"),
            Source::Transcript => format!("its transcript{without}{unknown}"),
            Source::DeletedTranscript => format!(
                "its transcript{without}{unknown}. That was deleted since, so these kept facts can no longer be checked"
            ),
        };
        [
            ("session", self.session.clone()),
            ("started by", or_unknown(self.started_by)),
            ("app", self.app_in_words()),
            ("models", models),
            ("first event", in_seconds(self.first_event)),
            ("last event", in_seconds(self.last_event)),
            ("calls", calls),
            ("edits", or_unknown(self.edits)),
            ("checks", or_unknown(self.checks)),
            ("guards fired", names_in_words(self.guards.as_ref())),
            ("guides given", names_in_words(self.guides.as_ref())),
            (
                "harness",
                or_unknown(self.harness.as_ref().map(harness::in_words)),
            ),
            (
                "server build",
                or_unknown(
                    self.harness
                        .as_ref()
                        .and_then(|harness| harness.server_build.as_deref()),
                ),
            ),
            ("ended", or_unknown(self.ended)),
            ("read from", read_from),
            ("unfamiliar", self.unfamiliar_in_words()),
        ]
        .map(|(name, fact)| format!("{name:<14}{fact}"))
        .join("\n")
    }
}
