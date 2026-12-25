use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::Context;
use facts::line::Line;

use crate::note::Session;

pub fn first_asked(session: &Session, at_most_letters: usize) -> anyhow::Result<Option<String>> {
    match lane::default_projects_dir() {
        Some(projects) => first_asked_in(&projects, session, at_most_letters),
        None => Ok(None),
    }
}

fn first_asked_in(
    projects: &Path,
    session: &Session,
    at_most_letters: usize,
) -> anyhow::Result<Option<String>> {
    let Some(transcript) = transcript_of(projects, &session.id)? else {
        return Ok(None);
    };
    let unread = || format!("cannot read the transcript {}", transcript.display());
    let mut lines = BufReader::new(File::open(&transcript).with_context(unread)?);
    let mut line = Vec::new();
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line).with_context(unread)? == 0 {
            return Ok(None);
        }
        let typed = match serde_json::from_slice(&line) {
            Ok(Line::User(user)) if !user.head.is_sidechain => user.typed(),
            Ok(Line::Attachment(attached)) if !attached.head.is_sidechain => attached.typed(),
            _ => None,
        };
        if let Some(text) = typed {
            return Ok(Some(text.trim().chars().take(at_most_letters).collect()));
        }
    }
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
    use wf::hook::App;

    use super::{Session, first_asked_in};

    #[test]
    fn the_start_of_the_first_thing_a_person_typed_is_told() {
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
            line(r#""isMeta":true,"#, "a caveat"),
            line(r#""isSidechain":true,"#, "a subagent's task"),
            line("", "Größe the paper, please"),
            line("", "and staple it"),
        ];
        std::fs::write(folder.join("s1.jsonl"), lines.join("\n")).unwrap();
        let asked = |id: &str| {
            first_asked_in(projects.path(), &Session::new(App::ClaudeCode, id), 9).unwrap()
        };
        assert_eq!(asked("s1").as_deref(), Some("Größe the"));
        assert_eq!(asked("s2"), None);
        assert_eq!(asked("../-a-checkout/s1"), None);
    }
}
