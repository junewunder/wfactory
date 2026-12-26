use std::path::{Path, PathBuf};

use crate::mentions::{is_a_uuid, uuids_in};

const TRANSCRIPT: &str = ".jsonl";
const NOTES_OF_THE_APP: &str = "memory";
const RECAPS: &str = "recaps";
const RECAP: &str = ".json";
const WRITTEN_AS_TEXT: [&str; 3] = ["md", "txt", "markdown"];
const HANDED_OVER: [&str; 2] = ["handover", "handoff"];
const ENDS_A_WORD: &[char] = &['\'', '"', '`', '(', ')', '<', '>', '|', ';', '&', '='];
const THIS_FOLDER: &str = ".";
const ENDS_A_SENTENCE: &[char] = &[',', ':', '.'];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum App {
    ClaudeCode,
    Codex,
}

impl App {
    pub(super) const ALL: [App; 2] = [App::ClaudeCode, App::Codex];

    pub(super) const fn keeps_transcripts_in(self) -> &'static str {
        match self {
            App::ClaudeCode => ".claude/projects",
            App::Codex => ".codex/sessions",
        }
    }

    pub(super) fn session_of(self, below: &str) -> Option<String> {
        match self {
            App::ClaudeCode => {
                let (_, inside) = below.split_once('/')?;
                let name = inside.split('/').next()?;
                Some(name.strip_suffix(TRANSCRIPT).unwrap_or(name).to_owned())
            }
            App::Codex => {
                let name = below.rsplit('/').next()?.strip_suffix(TRANSCRIPT)?;
                Some(uuids_in(name).last().unwrap_or(name).to_owned())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Named {
    Transcripts { app: App, below: String },
    FolderOfTranscripts { app: App, below: String },
    TranscriptOf(String),
    RecapOf(String),
    HandoverNote(PathBuf),
}

pub(super) fn is_a_pattern(text: &str) -> bool {
    text.contains(['*', '?', '[', '{'])
}

pub(super) fn words_of(text: &str) -> impl Iterator<Item = &str> {
    text.split(|letter: char| letter.is_whitespace() || ENDS_A_WORD.contains(&letter))
        .map(|word| match word {
            THIS_FOLDER => word,
            _ => word.trim_end_matches(ENDS_A_SENTENCE),
        })
        .filter(|word| !word.is_empty())
}

fn with_what_is_filled_in_as_stars(text: &str) -> String {
    let mut filled = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(['$', '{']) {
        let (before, from) = rest.split_at(at);
        filled.push_str(before);
        let name = from.strip_prefix('$').unwrap_or(from);
        let braced = name
            .strip_prefix('{')
            .and_then(|inside| inside.split_once('}'));
        rest = match braced {
            Some((inside, _)) if inside.contains(',') && name.len() == from.len() => {
                let whole = inside.len() + 2;
                filled.push_str(&from[..whole]);
                &from[whole..]
            }
            Some((_, after)) => {
                filled.push('*');
                after
            }
            None => {
                filled.push('*');
                let is_of_a_name = |letter: char| letter.is_ascii_alphanumeric() || letter == '_';
                name.trim_start_matches('{')
                    .trim_start_matches(is_of_a_name)
            }
        };
    }
    filled.push_str(rest);
    filled
}

fn below_a_folder_of_transcripts(path: &str, projects: Option<&Path>) -> Option<(App, String)> {
    let below = |rest: &str| {
        (rest.is_empty() || rest.starts_with('/'))
            .then(|| with_what_is_filled_in_as_stars(rest.trim_matches('/')))
    };
    let configured = projects
        .and_then(|projects| path.strip_prefix(&*projects.to_string_lossy()))
        .and_then(below)
        .map(|below| (App::ClaudeCode, below));
    configured.or_else(|| {
        App::ALL.into_iter().find_map(|app| {
            let (_, rest) = path.split_once(app.keeps_transcripts_in())?;
            Some((app, below(rest)?))
        })
    })
}

fn kept_by(app: App, below: String) -> Option<Named> {
    let parts: Vec<&str> = below
        .split('/')
        .filter(|part| !matches!(*part, "" | THIS_FOLDER))
        .collect();
    let below = parts.join("/");
    let is_a_file_of_transcripts = below.ends_with(TRANSCRIPT);
    let is_transcripts = match (app, parts.as_slice()) {
        (App::ClaudeCode, [_, NOTES_OF_THE_APP, ..]) => return None,
        (App::Codex, _) | (App::ClaudeCode, [_] | []) => is_a_file_of_transcripts,
        (App::ClaudeCode, [_, name]) => is_a_file_of_transcripts || is_a_uuid(name),
        (App::ClaudeCode, [_, name, ..]) => is_a_file_of_transcripts || !is_a_pattern(name),
    };
    let everything = matches!(parts.last(), None | Some(&"*" | &"**"));
    match (is_transcripts, app, parts.len()) {
        (true, _, _) => Some(Named::Transcripts { app, below }),
        (false, App::ClaudeCode, more) if more > 1 && !everything => None,
        (false, _, _) => {
            let below = below.trim_end_matches(['*', '/']).to_owned();
            Some(Named::FolderOfTranscripts { app, below })
        }
    }
}

pub(super) fn named(word: &str, folder: &Path, projects: Option<&Path>) -> Option<Named> {
    let is_whole = word.starts_with(['/', '~', '$', '{']);
    let path = match is_whole {
        true => word.to_owned(),
        false => folder.join(word).to_string_lossy().into_owned(),
    };
    if let Some((app, below)) = below_a_folder_of_transcripts(&path, projects) {
        return kept_by(app, below);
    }
    let path = Path::new(&path);
    let name = path.file_name()?.to_str()?;
    if let Some(stem) = name.strip_suffix(TRANSCRIPT) {
        return uuids_in(stem)
            .last()
            .map(|session| Named::TranscriptOf(session.to_owned()));
    }
    let is_among_recaps = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|folder| folder == RECAPS);
    if is_among_recaps && let Some(stem) = name.strip_suffix(RECAP) {
        let (_, session) = stem.split_once('.')?;
        return Some(Named::RecapOf(session.to_owned()));
    }
    name.split(['{', ',', '}'])
        .any(is_a_handover_note)
        .then(|| Named::HandoverNote(with_home_filled_in(path)))
}

fn with_home_filled_in(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::home_dir()) {
        (Ok(below), Some(home)) => home.join(below),
        _ => path.to_path_buf(),
    }
}

fn is_a_handover_note(name: &str) -> bool {
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    let letters: String = stem
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    WRITTEN_AS_TEXT.contains(&extension) && HANDED_OVER.iter().any(|words| letters.contains(words))
}

pub(super) fn is_left_open_below_its_top(word: &str) -> bool {
    word.split('/').skip(1).any(|part| part.contains('$'))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{App, Named, named};

    const ID: &str = "0a1b2c3d-0000-4000-8000-000000000001";

    fn read_in(folder: &str, word: &str) -> Option<Named> {
        named(word, Path::new(folder), Some(Path::new("/config/projects")))
    }

    fn below(word: &str) -> Option<String> {
        match read_in("/w", word) {
            Some(Named::Transcripts { below, .. }) => Some(below),
            _ => None,
        }
    }

    #[test]
    fn a_transcript_is_known_wherever_its_folder_is_written() {
        for (word, kept) in [
            ("~/.claude/projects/-w/a.jsonl", "-w/a.jsonl"),
            ("/config/projects/-w/a.jsonl", "-w/a.jsonl"),
            ("$HOME/.claude/projects/-w/a*.jsonl", "-w/a*.jsonl"),
            ("{home}/.claude/projects/{p}/*.jsonl", "*/*.jsonl"),
            ("~/.claude/projects/-w/${id}.jsonl", "-w/*.jsonl"),
            ("~/.claude/projects/-w/{a,b}.jsonl", "-w/{a,b}.jsonl"),
            (
                "~/.claude/projects/-w/a/tool-results/b.txt",
                "-w/a/tool-results/b.txt",
            ),
        ] {
            assert_eq!(below(word).as_deref(), Some(kept), "{word}");
        }
        let there = read_in("/h/.claude/projects/-w", "a.jsonl");
        let is_there =
            matches!(there, Some(Named::Transcripts { below, .. }) if below == "-w/a.jsonl");
        assert!(is_there);
        let copy = read_in("/w", &format!("/tmp/{ID}.jsonl"));
        assert_eq!(copy, Some(Named::TranscriptOf(ID.to_owned())));
    }

    #[test]
    fn notes_beside_transcripts_and_other_files_name_no_session() {
        for word in [
            "~/.claude/projects/-w/memory/MEMORY.md",
            "~/.claude/projects/-w/memory",
            "~/.claude/projects/-w/memory/*.md",
            "/config/projects/-w/memory/a.md",
            "data/rows.jsonl",
            "crates/recaps/src/recap.rs",
            "crates/lane/tests/hand_over.rs",
            "docs/harness.md",
        ] {
            assert_eq!(read_in("/w", word), None, "{word}");
        }
    }

    #[test]
    fn a_folder_of_transcripts_a_recap_and_a_handover_note_are_told_apart() {
        let folder = |below: &str| {
            Some(Named::FolderOfTranscripts {
                app: App::ClaudeCode,
                below: below.to_owned(),
            })
        };
        assert_eq!(read_in("/w", "~/.claude/projects/-w/"), folder("-w"));
        assert_eq!(read_in("/w", "~/.claude/projects"), folder(""));
        assert_eq!(read_in("/h/.claude/projects", "."), folder(""));
        assert_eq!(
            read_in("/w", ".wf/recaps/claude-code.a.json"),
            Some(Named::RecapOf(String::from("a")))
        );
        for note in [
            "docs/HANDOVER.md",
            "hand-off_2.txt",
            "/tmp/hand_over.md",
            "docs/{queue.txt,handover-notes.md,gate.md}",
        ] {
            let whole = Path::new("/w").join(note);
            assert_eq!(
                read_in("/w", note),
                Some(Named::HandoverNote(whole)),
                "{note}"
            );
        }
    }

    #[test]
    fn a_codex_transcript_is_known_by_the_id_that_ends_its_name() {
        let name = format!("2026/01/02/rollout-2026-01-02T03-04-05-{ID}.jsonl");
        assert_eq!(App::Codex.session_of(&name).as_deref(), Some(ID));
    }
}
