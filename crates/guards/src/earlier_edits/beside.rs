use std::path::Path;

use together::{Claim, Session, first_asked};

use crate::git_words::named;

const LETTERS_OF_A_REQUEST: usize = 80;
const LETTERS_READ_TO_HIDE_IN: usize = 10_000;
const LETTERS_OF_AN_ID: usize = 8;

pub struct TheirFile<'a> {
    pub path: &'a Path,
    pub sessions: &'a [Session],
}

pub fn others_file<'a>(path: &'a Path, claim: &'a Claim) -> Option<TheirFile<'a>> {
    match claim {
        Claim::Others(sessions) => Some(TheirFile { path, sessions }),
        _ => None,
    }
}

pub fn shared_file<'a>(path: &'a Path, claim: &'a Claim) -> Option<TheirFile<'a>> {
    match claim {
        Claim::Shared(sessions) => Some(TheirFile { path, sessions }),
        _ => None,
    }
}

pub fn named_with_their_sessions(files: &[TheirFile<'_>]) -> String {
    let mut groups: Vec<(&[Session], Vec<&Path>)> = Vec::new();
    for file in files {
        match groups
            .iter_mut()
            .find(|(sessions, _)| *sessions == file.sessions)
        {
            Some((_, paths)) => paths.push(file.path),
            None => groups.push((file.sessions, vec![file.path])),
        }
    }
    groups
        .into_iter()
        .map(|(sessions, paths)| {
            let sessions: Vec<String> = sessions.iter().map(in_words).collect();
            format!("{} ({})", named(&paths), sessions.join(" and "))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn in_words(session: &Session) -> String {
    let asked = first_asked(session).unwrap_or_else(|error| {
        tracing::info!(name: "guard.request_unread", error = format!("{error:#}"), "guard.request_unread");
        None
    });
    match asked.filter(|text| !text.is_empty()) {
        Some(text) => {
            let text: String = text.chars().take(LETTERS_READ_TO_HIDE_IN).collect();
            let to_hide = lane::to_hide_in_the_log();
            let shown = to_hide.hide_in_a_call(&text);
            let in_one_line = shown.split_whitespace().collect::<Vec<_>>().join(" ");
            let shown = to_hide.hide_in_a_call(&in_one_line);
            let is_cut = shown.chars().count() > LETTERS_OF_A_REQUEST;
            let start: String = shown.chars().take(LETTERS_OF_A_REQUEST).collect();
            let more = if is_cut { "…" } else { "" };
            format!("the session asked \"{start}{more}\"")
        }
        None => {
            let id: String = session.id.chars().take(LETTERS_OF_AN_ID).collect();
            format!("the {} session {id}", session.app)
        }
    }
}
