use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::PathBuf;

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;

use crate::line::WRITTEN_BY_CLAUDE_CODE;
use crate::read::{LINE_LIMIT_BYTES, Read, next_line};

const BOUNDARY_NOT_SENT: &str = "__SYSTEM_PROMPT_DYNAMIC_BOUNDARY__";
const ENTRY: &str = "- ";
const HOOK_OF_THE_PROJECT: &str = "ProjectHookText";
const HOOK_OF_THE_PERSON: &str = "SettingsHookText";
const HOOKS_WHOSE_OUTPUT_IS_SENT: [&str; 2] = ["SessionStart", "UserPromptSubmit"];
const STARTS_THAT_GO_ON: [&str; 2] = ["SessionStart:resume", "SessionStart:compact"];
const DERIVED_AND_GOES_ON: [&str; 3] = ["fork", "resume", "compact"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Prompt,
    Context,
    Instructions { path: PathBuf, scope: String },
    Skill(String),
    Agent { name: String, built_in: bool },
    Tool(String),
    ToolName(String),
    ServerInstructions(String),
    Hook { name: String, of_the_project: bool },
    FirstMessage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub what: What,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstRequest {
    pub at: Timestamp,
    pub folder: Option<PathBuf>,
    pub tokens: Option<u64>,
    pub goes_on_from_another: bool,
    pub loaded: Vec<Loaded>,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Attachment {
    Instructions {
        files: Vec<InstructionFile>,
    },
    PromptSnapshot {
        system_prompt: Vec<Value>,
    },
    SkillListing {
        content: String,
        #[serde(default)]
        names: Vec<String>,
    },
    AgentListingDelta {
        added_types: Vec<String>,
        added_lines: Vec<String>,
        #[serde(default)]
        built_in_types: Vec<String>,
        #[serde(default)]
        built_in_plugin_types: Vec<String>,
    },
    DeferredToolsDelta {
        added_names: Vec<String>,
        #[serde(default)]
        added_lines: Vec<String>,
        #[serde(default)]
        wire_hidden_names: Vec<String>,
    },
    McpInstructionsDelta {
        added_names: Vec<String>,
        added_blocks: Vec<String>,
    },
    HookAdditionalContext {
        content: Vec<String>,
        hook_event: String,
        hook_kinds: Option<Vec<String>>,
    },
    HookSuccess {
        #[serde(default)]
        content: String,
        hook_name: String,
        hook_event: String,
        hook_kinds: Option<Vec<String>>,
    },
    SessionContext {
        context: BTreeMap<String, Value>,
    },
    Model {
        #[serde(default)]
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct InstructionFile {
    path: PathBuf,
    #[serde(rename = "type")]
    scope: String,
    content: String,
}

fn size(text: &str) -> u64 {
    text.len() as u64
}

fn text_of(block: &Value) -> &str {
    block
        .as_str()
        .or_else(|| block["text"].as_str())
        .unwrap_or_default()
}

fn bytes_said(content: &Value) -> u64 {
    match content.as_array() {
        Some(blocks) => blocks.iter().map(|block| size(text_of(block))).sum(),
        None => size(text_of(content)),
    }
}

fn is_the_entry_of(line: &str, name: &str) -> bool {
    line.strip_prefix(ENTRY)
        .and_then(|entry| entry.strip_prefix(name))
        .is_some_and(|rest| rest.trim_end().is_empty() || rest.starts_with(':'))
}

fn skills(content: &str, names: &[String]) -> Vec<Loaded> {
    let mut names = names.iter().peekable();
    let mut skills: Vec<Loaded> = Vec::new();
    for line in content.split_inclusive('\n') {
        if let Some(name) = names.next_if(|name| is_the_entry_of(line, name)) {
            skills.push(Loaded {
                what: What::Skill(name.clone()),
                bytes: 0,
            });
        }
        if let Some(skill) = skills.last_mut() {
            skill.bytes += size(line);
        }
    }
    skills
}

fn is_of_the_project(kinds: Option<&Vec<String>>) -> Option<bool> {
    let has = |kind: &str| kinds?.iter().any(|known| known == kind).then_some(());
    has(HOOK_OF_THE_PROJECT)
        .map(|()| true)
        .or_else(|| has(HOOK_OF_THE_PERSON).map(|()| false))
}

fn hook(event: String, kinds: Option<&Vec<String>>, bytes: u64) -> Vec<Loaded> {
    let of_the_project = is_of_the_project(kinds)
        .filter(|_| bytes > 0 && HOOKS_WHOSE_OUTPUT_IS_SENT.contains(&event.as_str()));
    of_the_project
        .map(|of_the_project| Loaded {
            what: What::Hook {
                name: event,
                of_the_project,
            },
            bytes,
        })
        .into_iter()
        .collect()
}

#[derive(Default)]
struct Reading {
    folder: Option<PathBuf>,
    goes_on_from_another: bool,
    prompt: Vec<Loaded>,
    instructions: Vec<Loaded>,
    tools: Vec<Loaded>,
    others: Vec<Loaded>,
}

impl Reading {
    fn take_attachment(&mut self, attachment: Attachment) {
        match attachment {
            Attachment::Instructions { files } => {
                self.instructions = files
                    .into_iter()
                    .map(|file| Loaded {
                        bytes: size(&file.content),
                        what: What::Instructions {
                            path: file.path,
                            scope: file.scope,
                        },
                    })
                    .collect();
            }
            Attachment::PromptSnapshot { system_prompt } => {
                let texts = system_prompt.iter().map(text_of);
                self.prompt = vec![Loaded {
                    what: What::Prompt,
                    bytes: texts
                        .filter(|text| *text != BOUNDARY_NOT_SENT)
                        .map(size)
                        .sum(),
                }];
            }
            Attachment::SkillListing { content, names } => {
                self.others.extend(skills(&content, &names));
            }
            Attachment::AgentListingDelta {
                added_types,
                added_lines,
                built_in_types,
                built_in_plugin_types,
            } => {
                self.others.extend(
                    added_types
                        .into_iter()
                        .zip(&added_lines)
                        .map(|(name, line)| {
                            let built_in = built_in_types.contains(&name)
                                || built_in_plugin_types.contains(&name);
                            Loaded {
                                what: What::Agent { name, built_in },
                                bytes: size(line),
                            }
                        }),
                )
            }
            Attachment::DeferredToolsDelta {
                added_names,
                added_lines,
                wire_hidden_names,
            } => {
                let lines = match added_lines.len() == added_names.len() {
                    true => added_lines,
                    false => added_names.clone(),
                };
                let sent = added_names
                    .into_iter()
                    .zip(lines)
                    .filter(|(name, _)| !wire_hidden_names.contains(name));
                self.others.extend(sent.map(|(name, line)| Loaded {
                    what: What::ToolName(name),
                    bytes: size(&line),
                }));
            }
            Attachment::McpInstructionsDelta {
                added_names,
                added_blocks,
            } => self
                .others
                .extend(
                    added_names
                        .into_iter()
                        .zip(&added_blocks)
                        .map(|(server, block)| Loaded {
                            what: What::ServerInstructions(server),
                            bytes: size(block),
                        }),
                ),
            Attachment::HookAdditionalContext {
                content,
                hook_event,
                hook_kinds,
            } => {
                let bytes = content.iter().map(|text| size(text)).sum();
                self.others
                    .extend(hook(hook_event, hook_kinds.as_ref(), bytes));
            }
            Attachment::HookSuccess {
                content,
                hook_name,
                hook_event,
                hook_kinds,
            } => {
                self.goes_on_from_another |= STARTS_THAT_GO_ON.contains(&hook_name.as_str());
                self.others
                    .extend(hook(hook_event, hook_kinds.as_ref(), size(&content)));
            }
            Attachment::SessionContext { context } => self.others.push(Loaded {
                what: What::Context,
                bytes: context.values().map(|value| size(text_of(value))).sum(),
            }),
            Attachment::Model { text } => self.others.push(Loaded {
                what: What::Context,
                bytes: size(&text),
            }),
            Attachment::Other => {}
        }
    }

    fn take(&mut self, mut line: Value) {
        match line["type"].as_str() {
            Some("attachment") => {
                if let Ok(attachment) = serde_json::from_value(line["attachment"].take()) {
                    self.take_attachment(attachment);
                }
            }
            Some("user") => {
                self.goes_on_from_another |= line["isCompactSummary"] == true;
                self.others.push(Loaded {
                    what: What::FirstMessage,
                    bytes: bytes_said(&line["message"]["content"]),
                });
            }
            Some("api-request-shape") => {
                let tools = line["shape"]["tools"].as_array();
                self.tools = tools
                    .into_iter()
                    .flatten()
                    .filter(|tool| tool["defer_loading"] != true)
                    .filter_map(|tool| {
                        Some(Loaded {
                            what: What::Tool(tool["name"].as_str()?.to_owned()),
                            bytes: size(&tool.to_string()),
                        })
                    })
                    .collect();
            }
            Some("derived-from") => {
                self.goes_on_from_another |= line["sessions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|from| from["via"].as_str())
                    .any(|via| DERIVED_AND_GOES_ON.contains(&via));
            }
            _ => {}
        }
    }

    fn answered(self, at: Timestamp, tokens: Option<u64>) -> FirstRequest {
        let parts = [self.prompt, self.instructions, self.tools, self.others];
        FirstRequest {
            at,
            folder: self.folder,
            tokens,
            goes_on_from_another: self.goes_on_from_another,
            loaded: parts.into_iter().flatten().collect(),
        }
    }
}

fn is_a_reply(line: &Value) -> bool {
    line["type"] == "assistant"
        && line["message"]["model"] != WRITTEN_BY_CLAUDE_CODE
        && line["isApiErrorMessage"] != true
}

fn tokens_sent(reply: &Value) -> Option<u64> {
    [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ]
    .iter()
    .map(|name| reply["message"]["usage"][name].as_u64())
    .sum()
}

pub fn first_request(
    mut lines: impl BufRead,
    of_a_subagent: bool,
) -> std::io::Result<Option<FirstRequest>> {
    let mut reading = Reading::default();
    let mut read = Vec::new();
    loop {
        match next_line(&mut lines, &mut read, LINE_LIMIT_BYTES)? {
            Read::End => return Ok(None),
            Read::TooLong => continue,
            Read::Line => {}
        }
        let Ok(line) = serde_json::from_slice::<Value>(&read) else {
            continue;
        };
        if !of_a_subagent && line["isSidechain"] == true {
            continue;
        }
        if !line["forkedFrom"].is_null() {
            reading.goes_on_from_another = true;
            continue;
        }
        if reading.folder.is_none() {
            reading.folder = line["cwd"].as_str().map(PathBuf::from);
        }
        if !is_a_reply(&line) {
            reading.take(line);
        } else if let Some(at) = line["timestamp"].as_str().and_then(|at| at.parse().ok()) {
            return Ok(Some(reading.answered(at, tokens_sent(&line))));
        } else {
            return Ok(None);
        }
    }
}
