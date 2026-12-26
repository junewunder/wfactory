use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use crate::line::{Line, PersonsAnswers, RefusedByAPerson, Said, Sender, Usage};

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub at: Timestamp,
    pub by_subagent: bool,
    pub subagent: Option<String>,
    pub headless: Option<bool>,
    pub folder: Option<PathBuf>,
    pub branch: Option<String>,
    pub is_copied_from_another_session: bool,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq)]
pub enum What {
    Message {
        from: Sender,
        text: String,
    },
    Answer {
        ends_the_turn: bool,
        text: String,
    },
    Call {
        id: Option<String>,
        tool: String,
        input: Value,
        cwd: Option<PathBuf>,
    },
    Result {
        call: Option<String>,
        failed: bool,
        refused: bool,
        refused_by_a_person: Option<RefusedByAPerson>,
        answers: Option<PersonsAnswers>,
        exit: Option<i32>,
        left_running: Option<String>,
        said: String,
    },
    Tokens {
        reply: Option<String>,
        model: Option<String>,
        used: Option<Usage>,
        is_its_last_count: bool,
    },
    HookAnswered {
        call: Option<String>,
        command: String,
        took: SignedDuration,
    },
    Compaction {
        tokens_before: Option<u64>,
        tokens_after: Option<u64>,
    },
    Interruption,
    ProviderError {
        ends_the_turn: bool,
    },
}

pub(crate) fn events_of(line: Line) -> Vec<Event> {
    let (head, what) = match line {
        Line::User(user) => {
            let mut what: Vec<What> = user
                .answers()
                .map(|answered| What::Result {
                    call: answered.call,
                    failed: answered.failed,
                    refused: answered.refused,
                    refused_by_a_person: answered.refused_by_a_person,
                    answers: answered.answers,
                    exit: answered.exit,
                    left_running: answered.left_running,
                    said: answered.said,
                })
                .collect();
            if user.interrupts() {
                what.push(What::Interruption);
            } else {
                what.extend(user.sender().map(|from| What::Message {
                    from,
                    text: user.words(),
                }));
            }
            (user.head, what)
        }
        Line::Attachment(attached) => {
            let what = attached.hook_before_a_call().or_else(|| {
                attached.sender().map(|from| What::Message {
                    from,
                    text: attached.words(),
                })
            });
            (attached.head, what.into_iter().collect())
        }
        Line::System(system) => {
            let what = if system.compacts() {
                Some(What::Compaction {
                    tokens_before: system.tokens_before_it_compacted(),
                    tokens_after: system.tokens_after_it_compacted(),
                })
            } else {
                system
                    .tells_of_a_provider_error()
                    .then_some(What::ProviderError {
                        ends_the_turn: false,
                    })
            };
            (system.head, what.into_iter().collect())
        }
        Line::Assistant(assistant) if assistant.is_a_provider_error() => {
            let what = What::ProviderError {
                ends_the_turn: true,
            };
            (assistant.head, vec![what])
        }
        Line::Assistant(assistant) if assistant.is_a_turn() => {
            let ends_the_turn = assistant.ends_the_turn();
            let head = assistant.head.clone();
            let mut what = vec![What::Tokens {
                reply: assistant.reply().map(str::to_owned),
                model: assistant.model().map(str::to_owned),
                used: assistant.usage().cloned(),
                is_its_last_count: assistant.has_its_last_count(),
            }];
            what.extend(assistant.into_said().into_iter().map(|said| match said {
                Said::Text(text) => What::Answer {
                    ends_the_turn,
                    text,
                },
                Said::Call { id, tool, input } => What::Call {
                    id,
                    tool,
                    input,
                    cwd: head.cwd.clone(),
                },
            }));
            (head, what)
        }
        Line::Assistant(_) | Line::CostState(_) | Line::HoldsNoFact | Line::Other => {
            return Vec::new();
        }
    };
    what.into_iter()
        .map(|what| Event {
            at: head.timestamp,
            by_subagent: head.is_sidechain,
            subagent: head.agent_id.clone(),
            headless: head.headless(),
            folder: head.cwd.clone(),
            branch: head.git_branch.clone(),
            is_copied_from_another_session: head.is_copied_from_another_session(),
            what,
        })
        .collect()
}
