use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use jiff::SignedDuration;
use jobs::Ended;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::journal::InFlight;
use crate::session::Candidate;
use crate::wait::{Launch, run_ms};
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub const OUTPUT_TAIL_BYTES: u64 = 4000;
pub const NOT_AT_CANDIDATE: &str = "the workspace is not at the candidate";
pub const NO_CHECKS: &str = "no checks were given";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub command: Vec<String>,
    pub time_limit: SignedDuration,
    pub memory_max: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Checked {
    commit: String,
    checks: Vec<String>,
}

impl Checked {
    pub(crate) fn of(commit: String, checks: Vec<String>) -> Checked {
        Checked { commit, checks }
    }

    pub fn commit(&self) -> &str {
        &self.commit
    }

    pub fn checks(&self) -> &[String] {
        &self.checks
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Findings {
    pub check: String,
    pub exit: Option<i32>,
    pub why: String,
    pub output_tail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass(Checked),
    Fail(Findings),
    NoVerdict { check: String, why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Judged {
    Pass,
    Fail { exit: Option<i32>, why: String },
    NoVerdict { why: String },
}

impl Judged {
    fn name(&self) -> &'static str {
        match self {
            Judged::Pass => "pass",
            Judged::Fail { .. } => "fail",
            Judged::NoVerdict { .. } => "no_verdict",
        }
    }
}

pub const COULD_NOT_RUN: [i32; 3] = [75, 126, 127];

pub fn verdict_of(ended: &Ended, timed_out: bool, limit: SignedDuration) -> Judged {
    match ended {
        Ended::Exited { code: 0 } => Judged::Pass,
        Ended::Exited { code } if COULD_NOT_RUN.contains(code) => Judged::NoVerdict {
            why: format!("could not run: exit {code}"),
        },
        Ended::Exited { code } => Judged::Fail {
            exit: Some(*code),
            why: format!("exit {code}"),
        },
        _ if timed_out => Judged::Fail {
            exit: None,
            why: format!("ran past its limit of {limit:#}"),
        },
        other => Judged::NoVerdict {
            why: other.to_string(),
        },
    }
}

#[derive(Serialize)]
struct CheckInput<'a> {
    name: &'a str,
    command: &'a [String],
    time_limit: SignedDuration,
    memory_max: Option<u64>,
    commit: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CheckRecord {
    #[serde(flatten)]
    judged: Judged,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reused_from: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_tail: Option<String>,
}

impl Cx<'_> {
    pub fn check(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        checks: &[Check],
    ) -> Result<Verdict, Stop> {
        if checks.is_empty() {
            return Ok(Verdict::NoVerdict {
                check: String::new(),
                why: String::from(NO_CHECKS),
            });
        }
        let mut passed = Vec::new();
        for check in checks {
            let input = CheckInput {
                name: &check.name,
                command: &check.command,
                time_limit: check.time_limit,
                memory_max: check.memory_max,
                commit: candidate.commit(),
            };
            let record: CheckRecord = self.step("check", &input, |cx, in_flight| {
                cx.run_check(workspace, candidate, check, in_flight)
            })?;
            match record.judged {
                Judged::Pass => passed.push(check.name.clone()),
                Judged::Fail { exit, why } => {
                    return Ok(Verdict::Fail(Findings {
                        check: check.name.clone(),
                        exit,
                        why,
                        output_tail: record.output_tail.unwrap_or_default(),
                    }));
                }
                Judged::NoVerdict { why } => {
                    return Ok(Verdict::NoVerdict {
                        check: check.name.clone(),
                        why,
                    });
                }
            }
        }
        Ok(Verdict::Pass(Checked {
            commit: candidate.commit().to_owned(),
            checks: passed,
        }))
    }

    fn run_check(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        check: &Check,
        in_flight: InFlight,
    ) -> Result<CheckRecord, Stop> {
        let job = match self.found_by_tag(in_flight.seq)? {
            Some(job) => job,
            None => {
                let git = self.git();
                let at_candidate = git.head(&workspace.path).map_err(Error::from)?
                    == candidate.commit()
                    && git.is_clean(&workspace.path).map_err(Error::from)?;
                if !at_candidate {
                    let record = CheckRecord {
                        judged: Judged::NoVerdict {
                            why: String::from(NOT_AT_CANDIDATE),
                        },
                        job: None,
                        reused_from: None,
                        output_tail: None,
                    };
                    self.log_check(check, &record, 0);
                    return Ok(record);
                }
                if let Some(effect) = self.passed_before(check, candidate)? {
                    tracing::info!(
                        name: "check.reused",
                        task = self.task.id.0,
                        attempt = self.attempt,
                        check = check.name,
                        commit = candidate.commit(),
                        from_effect = effect,
                        "check.reused"
                    );
                    return Ok(CheckRecord {
                        judged: Judged::Pass,
                        job: None,
                        reused_from: Some(effect),
                        output_tail: None,
                    });
                }
                self.launch(
                    in_flight.seq,
                    Launch {
                        command: check.command.clone(),
                        dir: &workspace.path,
                        env: BTreeMap::new(),
                        memory_max: check.memory_max,
                    },
                )?
            }
        };
        let waited = self.wait(job.id, check.time_limit)?;
        self.git()
            .restore(&workspace.path, candidate.commit())
            .map_err(Error::from)?;
        let ended = waited.job.ending.as_ref().map_or_else(
            || Ended::Lost {
                why: String::from("no ending recorded"),
            },
            |ending| ending.ended.clone(),
        );
        let judged = verdict_of(&ended, waited.timed_out, check.time_limit);
        let output_tail = match judged {
            Judged::Fail { .. } => Some(output_tail(&waited.job.spec.output)?),
            _ => None,
        };
        let record = CheckRecord {
            judged,
            job: Some(waited.job.id.0),
            reused_from: None,
            output_tail,
        };
        self.log_check(check, &record, run_ms(&waited.job));
        Ok(record)
    }

    fn passed_before(&self, check: &Check, candidate: &Candidate) -> Result<Option<i64>, Error> {
        let rows: Vec<(i64, String, String)> = self
            .store
            .sql()
            .prepare(
                "SELECT id, input, result FROM effect
                 WHERE task = ?1 AND kind = 'check' AND result IS NOT NULL ORDER BY id",
            )?
            .query_map(params![self.task.id.0], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        let command = serde_json::to_value(&check.command)?;
        for (id, input, result) in rows {
            let input: Value = serde_json::from_str(&input).map_err(|_| Error::Corrupt {
                effect: id,
                column: "input",
                value: input.clone(),
            })?;
            let same = input["name"] == check.name.as_str()
                && input["command"] == command
                && input["commit"] == candidate.commit();
            let passed = serde_json::from_str::<CheckRecord>(&result)
                .is_ok_and(|record| record.judged == Judged::Pass);
            if same && passed {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    fn log_check(&self, check: &Check, record: &CheckRecord, run_ms: i64) {
        tracing::info!(
            name: "check.ended",
            task = self.task.id.0,
            attempt = self.attempt,
            check = check.name,
            verdict = record.judged.name(),
            job = record.job,
            run_ms,
            "check.ended"
        );
    }
}

fn output_tail(path: &Path) -> Result<String, Error> {
    let io = |source| Error::Io {
        what: "read",
        path: path.to_path_buf(),
        source,
    };
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(io(error)),
    };
    let length = file.metadata().map_err(io)?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(OUTPUT_TAIL_BYTES)))
        .map_err(io)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(io)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use jobs::Ended;

    use super::{Judged, verdict_of};

    #[test]
    fn every_ending_has_one_verdict() {
        let limit = SignedDuration::from_mins(5);
        let fail = |exit: Option<i32>, why: &str| Judged::Fail {
            exit,
            why: why.to_owned(),
        };
        let none = |why: &str| Judged::NoVerdict {
            why: why.to_owned(),
        };
        let lost = Ended::Lost {
            why: String::from("vanished"),
        };
        let table = [
            (Ended::Exited { code: 0 }, false, Judged::Pass),
            (Ended::Exited { code: 1 }, false, fail(Some(1), "exit 1")),
            (Ended::Exited { code: 2 }, false, fail(Some(2), "exit 2")),
            (
                Ended::Exited { code: 75 },
                false,
                none("could not run: exit 75"),
            ),
            (
                Ended::Exited { code: 126 },
                false,
                none("could not run: exit 126"),
            ),
            (
                Ended::Exited { code: 127 },
                false,
                none("could not run: exit 127"),
            ),
            (Ended::Stopped, true, fail(None, "ran past its limit of 5m")),
            (
                Ended::Signaled { signal: 9 },
                true,
                fail(None, "ran past its limit of 5m"),
            ),
            (Ended::Stopped, false, none("stopped")),
            (Ended::Signaled { signal: 9 }, false, none("signal 9")),
            (Ended::OutOfMemory, false, none("out of memory")),
            (lost.clone(), false, none("lost: vanished")),
            (Ended::Exited { code: 0 }, true, Judged::Pass),
        ];
        for (ended, timed_out, expected) in table {
            assert_eq!(
                verdict_of(&ended, timed_out, limit),
                expected,
                "{ended} timed out {timed_out}"
            );
        }
    }
}
