use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::Context;
use facts::line::Line;
use serde::Deserialize;
use wf::hook::App;

use crate::note::Session;

const ADDED_BY_AN_EDITOR: &str = "# Context from my IDE setup:";
const REQUEST_BELOW_WHAT_AN_EDITOR_ADDED: &str = "## My request for Codex:";

#[derive(Deserialize)]
struct CodexLine {
    payload: CodexEvent,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CodexEvent {
    UserMessage {
        message: String,
    },
    ItemCompleted {
        item: CodexItem,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum CodexItem {
    UserMessage {
        content: Vec<CodexPart>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct CodexPart {
    text: Option<String>,
}

pub fn first_asked(session: &Session) -> anyhow::Result<Option<String>> {
    if session.app == App::ClaudeCode.to_string() {
        let Some(projects) = lane::default_projects_dir() else {
            return Ok(None);
        };
        return match transcript_of(&projects, &session.id)? {
            Some(transcript) => first_in(&transcript, typed_in_claude_code),
            None => Ok(None),
        };
    }
    if session.app == App::Codex.to_string() {
        return match lane::Codex::new("").history_of(&session.id) {
            Some(history) => first_in(&history, typed_in_codex),
            None => Ok(None),
        };
    }
    Ok(None)
}

fn first_in(
    transcript: &Path,
    typed_in: impl Fn(&[u8]) -> Option<String>,
) -> anyhow::Result<Option<String>> {
    let unread = || format!("cannot read the transcript {}", transcript.display());
    let mut lines = BufReader::new(File::open(transcript).with_context(unread)?);
    let mut line = Vec::new();
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line).with_context(unread)? == 0 {
            return Ok(None);
        }
        if let Some(text) = typed_in(&line) {
            return Ok(Some(text.trim().to_owned()));
        }
    }
}

fn typed_in_claude_code(line: &[u8]) -> Option<String> {
    match serde_json::from_slice(line).ok()? {
        Line::User(user) if !user.head.is_sidechain => user.typed(),
        Line::Attachment(attached) if !attached.head.is_sidechain => attached.typed(),
        _ => None,
    }
}

fn typed_in_codex(line: &[u8]) -> Option<String> {
    let line: CodexLine = serde_json::from_slice(line).ok()?;
    let message = match line.payload {
        CodexEvent::UserMessage { message } => message,
        CodexEvent::ItemCompleted {
            item: CodexItem::UserMessage { content },
        } => {
            let texts: Vec<String> = content.into_iter().filter_map(|part| part.text).collect();
            texts.join("\n")
        }
        _ => return None,
    };
    let typed = match message.trim_start().starts_with(ADDED_BY_AN_EDITOR) {
        true => message.split_once(REQUEST_BELOW_WHAT_AN_EDITOR_ADDED)?.1,
        false => message.as_str(),
    }
    .trim();
    (!typed.is_empty()).then(|| typed.to_owned())
}

pub fn transcript_of(projects: &Path, session: &str) -> anyhow::Result<Option<PathBuf>> {
    if session.contains('/') || !projects.is_dir() {
        return Ok(None);
    }
    let unread = || format!("cannot list {}", projects.display());
    let name = format!("{session}.{}", lane::TRANSCRIPT_EXTENSION);
    for project in projects.read_dir().with_context(unread)? {
        let transcript = project.with_context(unread)?.path().join(&name);
        if transcript.is_file() {
            return Ok(Some(transcript));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::{first_in, transcript_of, typed_in_claude_code, typed_in_codex};

    #[test]
    fn the_first_thing_a_person_typed_is_told_without_what_was_put_in_front_of_it() {
        let projects = tempfile::tempdir().unwrap();
        let folder = projects.path().join("-a-checkout");
        std::fs::create_dir(&folder).unwrap();
        let line = |more: &str, text: &str| {
            format!(
                r#"{{"type":"user","uuid":"u","sessionId":"s1","timestamp":"2026-01-01T00:00:00Z",{more}"message":{{"role":"user","content":"{text}"}}}}"#
            )
        };
        let lines = [
            String::from(r#"{"type":"summary"}"#),
            line(r#""isMeta":true,"#, "a caveat, or the text of a skill"),
            line(r#""isSidechain":true,"#, "a subagent's task"),
            line("", "<system-reminder>only a hook</system-reminder>"),
            line(
                "",
                "<system-reminder>a hook</system-reminder>\\n<ide_opened_file>a.rs</ide_opened_file>\\nGröße the paper",
            ),
            line("", "and staple it"),
        ];
        std::fs::write(folder.join("s1.jsonl"), lines.join("\n")).unwrap();
        let transcript = transcript_of(projects.path(), "s1").unwrap().unwrap();
        assert_eq!(
            first_in(&transcript, typed_in_claude_code)
                .unwrap()
                .as_deref(),
            Some("Größe the paper")
        );
        for unknown in ["s2", "../-a-checkout/s1"] {
            assert_eq!(transcript_of(projects.path(), unknown).unwrap(), None);
        }
    }

    #[test]
    fn a_codex_request_is_read_from_what_was_typed_and_not_from_what_codex_added() {
        let added = r##"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions"}]}}"##;
        assert_eq!(typed_in_codex(added.as_bytes()), None);
        for typed in [
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"fold it"}}"#,
            r###"{"type":"event_msg","payload":{"type":"user_message","message":"# Context from my IDE setup:\n\n## My request for Codex:\nfold it\n"}}"###,
            r#"{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"fold it"}]}}}"#,
        ] {
            assert_eq!(typed_in_codex(typed.as_bytes()).as_deref(), Some("fold it"));
        }
    }
}
