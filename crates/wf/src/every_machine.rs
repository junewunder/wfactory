use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::factories_here::on_one_line;
use crate::hosts::{Hosts, Place, hosts_file};
use crate::no_state::NO_STATE_EXIT;
use crate::on_machine::SSH_FAILED;
use crate::output::{Output, Render};

mod doing;
mod kept;
mod needs;
mod stack_landers;

use self::doing::Doing;
use self::kept::{Kept, LastKnown};
use self::needs::{Need, Who};
use self::stack_landers::StackLanders;

pub const NOT_ALL_ANSWERED_EXIT: u8 = 5;
pub const ANSWERS_WITHIN: SignedDuration = SignedDuration::from_secs(30);
const TO_END_WHAT_WAS_ASKED: Duration = Duration::from_secs(1);

pub struct Asks<'a> {
    pub factory: &'a str,
    pub names_a_stack_lander: bool,
    pub state_dir: &'a Path,
    pub limit: SignedDuration,
}

#[derive(Debug, Clone)]
enum Reach {
    Here {
        program: PathBuf,
        state_dir: PathBuf,
    },
    Ssh {
        host: String,
        place: Place,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
enum Answer {
    Status {
        status: Value,
    },
    NoState {
        why: String,
    },
    #[serde(rename = "no_answer")]
    Silent {
        why: String,
    },
    Failed {
        why: String,
    },
}

#[derive(Debug, Serialize)]
struct Asked {
    #[serde(skip)]
    name: String,
    this_machine: bool,
    #[serde(flatten)]
    answer: Answer,
    last_known: Option<LastKnown>,
}

#[derive(Debug, Serialize)]
struct EveryMachine {
    #[serde(serialize_with = "by_name")]
    machines: Vec<Asked>,
    needs_the_operator: Vec<Need>,
    stack_landers: StackLanders,
    #[serde(skip)]
    factory: String,
    #[serde(skip)]
    now: Timestamp,
}

fn by_name<S: Serializer>(machines: &[Asked], to: S) -> Result<S::Ok, S::Error> {
    to.collect_map(machines.iter().map(|asked| (&asked.name, asked)))
}

impl Reach {
    fn ask(&self, limit: Duration) -> Result<os::Ran, os::RunError> {
        let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
        let status = words(&["--json", "status"]);
        match self {
            Reach::Here { program, state_dir } => {
                let mut arguments = words(&["--state-dir"]);
                arguments.push(state_dir.into());
                arguments.extend(status);
                os::run(program, &arguments, limit)
            }
            Reach::Ssh { host, place } => {
                crate::on_machine::ask_within(host, place, &status, limit)
            }
        }
    }
}

impl Answer {
    fn asked_of(reach: &Reach, limit: Duration) -> Answer {
        let asked = reach.clone();
        let ran = crate::status::within(limit.saturating_add(TO_END_WHAT_WAS_ASKED), move || {
            asked.ask(limit)
        });
        match ran {
            None | Some(Err(os::RunError::NoAnswer(_))) => Answer::Silent {
                why: format!("no answer within {limit:?}"),
            },
            Some(Err(os::RunError::Failed(why))) => Answer::Failed {
                why: on_one_line(&why),
            },
            Some(Ok(ran)) => Answer::read(&ran, matches!(reach, Reach::Ssh { .. })),
        }
    }

    fn read(ran: &os::Ran, over_ssh: bool) -> Answer {
        let said = on_one_line(&ran.stderr);
        if over_ssh && ran.code == Some(SSH_FAILED) {
            let why = if said.is_empty() {
                format!("ssh ended with {SSH_FAILED} and gave no reason")
            } else {
                said
            };
            return Answer::Silent { why };
        }
        let printed = serde_json::from_str::<Value>(&ran.stdout)
            .ok()
            .filter(Value::is_object);
        match (ran.code, printed) {
            (Some(0), Some(status)) => Answer::Status { status },
            (Some(0), None) => Answer::Failed {
                why: String::from("its status --json printed something other than one JSON object"),
            },
            (Some(code), Some(printed))
                if code == i32::from(NO_STATE_EXIT) && printed.get("no_state").is_some() =>
            {
                Answer::NoState {
                    why: on_one_line(
                        printed["no_state"]["message"]
                            .as_str()
                            .unwrap_or("there is no factory state"),
                    ),
                }
            }
            (code, _) => {
                let ended = code.map_or_else(
                    || String::from("its status was killed"),
                    |code| format!("its status ended with exit code {code}"),
                );
                Answer::Failed {
                    why: if said.is_empty() {
                        ended
                    } else {
                        format!("{ended}: {said}")
                    },
                }
            }
        }
    }

    fn is_missing(&self) -> bool {
        matches!(self, Answer::Silent { .. } | Answer::Failed { .. })
    }

    fn doing(&self, now: Timestamp) -> Option<Doing> {
        match self {
            Answer::Status { status } => Some(Doing::of(status, now)),
            Answer::NoState { .. } => Some(Doing::with_no_state()),
            Answer::Silent { .. } | Answer::Failed { .. } => None,
        }
    }
}

impl Asked {
    fn line(&self, now: Timestamp) -> String {
        let name = &self.name;
        let missing = match &self.answer {
            Answer::Silent { why } => format!("{name} did not answer: {why}"),
            Answer::Failed { why } => format!("{name} gave no status: {why}"),
            Answer::Status { .. } | Answer::NoState { .. } => {
                let here = if self.this_machine {
                    " (this machine)"
                } else {
                    ""
                };
                let does = self.answer.doing(now).map(|doing| doing.says);
                return format!("{name}{here}: {}\n", does.unwrap_or_default());
            }
        };
        let last = self.last_known.as_ref().map_or_else(
            || String::from("Its state was never read from here"),
            LastKnown::says,
        );
        format!("{missing}. {last}\n")
    }
}

impl Render for EveryMachine {
    fn human(&self) -> String {
        let mut text: String = self
            .machines
            .iter()
            .map(|asked| asked.line(self.now))
            .collect();
        if self.machines.len() == 1 {
            text.push_str(&format!(
                "no other machine is listed for this factory: {} hosts add names one\n",
                self.factory
            ));
        }
        if self.needs_the_operator.is_empty() {
            text.push_str(
                if self.machines.iter().any(|asked| asked.answer.is_missing()) {
                    "nothing needs you on the machines that answered\n"
                } else {
                    "nothing needs you\n"
                },
            );
        } else {
            text.push_str("needs you:\n");
            for need in &self.needs_the_operator {
                text.push_str(&need.lines());
            }
        }
        if let Some(line) = self.stack_landers.line(&self.factory) {
            text.push_str(&line);
        }
        text
    }
}

fn reached(asks: &Asks<'_>, hosts: &Hosts) -> anyhow::Result<Vec<(String, Reach)>> {
    let this_machine = os::machine_name();
    let here = Reach::Here {
        program: os::executable().context("cannot run this machine's own status")?,
        state_dir: std::path::absolute(asks.state_dir)?,
    };
    let others: Vec<(String, Reach)> = hosts
        .others(asks.factory, &this_machine)
        .map(|(name, reached)| {
            let reach = Reach::Ssh {
                host: reached.ssh.to_owned(),
                place: reached.place.clone(),
            };
            (name.to_owned(), reach)
        })
        .collect();
    Ok(std::iter::once((this_machine, here))
        .chain(others)
        .collect())
}

fn ask_all(machines: &[(String, Reach)], limit: Duration) -> Vec<Answer> {
    std::thread::scope(|scope| {
        let asking: Vec<_> = machines
            .iter()
            .map(|(name, reach)| {
                let span = tracing::info_span!("status.machine", machine = name);
                scope.spawn(move || span.in_scope(|| Answer::asked_of(reach, limit)))
            })
            .collect();
        asking
            .into_iter()
            .map(|asked| {
                asked.join().unwrap_or_else(|_| Answer::Failed {
                    why: String::from("asking it panicked: the log has the reason"),
                })
            })
            .collect()
    })
}

pub fn show(
    asks: &Asks<'_>,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let machines = reached(asks, &Hosts::read(&hosts_file())?)?;
    let answers = ask_all(&machines, asks.limit.unsigned_abs());
    let now = clock();
    let mut kept = Kept::read(asks.state_dir);
    let mut asked = Vec::new();
    let mut needs = Vec::new();
    for ((name, reach), answer) in machines.into_iter().zip(answers) {
        match &answer {
            Answer::Silent { why } | Answer::Failed { why } => tracing::info!(
                name: "status.machine_not_read",
                machine = name,
                why,
                "status.machine_not_read"
            ),
            Answer::Status { status } => {
                let ssh = match &reach {
                    Reach::Here { .. } => None,
                    Reach::Ssh { host, .. } => Some(host.as_str()),
                };
                needs.extend(needs::of(
                    status,
                    &Who {
                        factory: asks.factory,
                        machine: &name,
                        ssh,
                    },
                ));
            }
            Answer::NoState { .. } => {}
        }
        if let Some(doing) = answer.doing(now) {
            kept.keep(&name, &doing, now);
        }
        asked.push(Asked {
            this_machine: matches!(reach, Reach::Here { .. }),
            last_known: answer
                .is_missing()
                .then(|| kept.last_known(&name, now))
                .flatten(),
            answer,
            name,
        });
    }
    kept.write(asks.state_dir);
    let keeps = asked
        .iter()
        .map(|asked| (asked.name.as_str(), asked.answer.doing(now)));
    let every = EveryMachine {
        stack_landers: StackLanders::of(keeps, asks.names_a_stack_lander),
        needs_the_operator: needs,
        factory: asks.factory.to_owned(),
        now,
        machines: asked,
    };
    out.show(&every)?;
    let missing = every.machines.iter().any(|asked| asked.answer.is_missing());
    Ok(if missing {
        ExitCode::from(NOT_ALL_ANSWERED_EXIT)
    } else {
        ExitCode::SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::Answer;

    fn read(code: i32, stdout: &str, over_ssh: bool) -> Answer {
        let ran = os::Ran {
            code: Some(code),
            stdout: stdout.to_owned(),
            stderr: String::from("why it\nfailed\n"),
        };
        Answer::read(&ran, over_ssh)
    }

    #[test]
    fn only_a_status_or_no_state_counts_as_an_answer() {
        assert!(matches!(read(0, "{}", true), Answer::Status { .. }));
        let no_state = r#"{"no_state":{"message":"there is none"}}"#;
        assert!(
            matches!(read(4, no_state, true), Answer::NoState { why } if why == "there is none")
        );
        assert!(matches!(read(255, "", true), Answer::Silent { why } if why == "why it failed"));
        for (code, stdout, over_ssh) in [
            (0, "welcome", true),
            (0, "[]", true),
            (4, "{}", true),
            (1, "{}", true),
            (255, "", false),
        ] {
            let answer = read(code, stdout, over_ssh);
            assert!(
                matches!(answer, Answer::Failed { .. }) && answer.is_missing(),
                "{code} {stdout:?}: {answer:?}"
            );
        }
    }
}
