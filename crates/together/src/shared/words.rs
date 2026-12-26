use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use secrets::Secrets;

use crate::asked::first_asked;
use crate::note::Session;

const NAMED_AT_MOST: usize = 5;
const LETTERS_SHOWN: usize = 120;
const LETTERS_READ: usize = 1000;
const BOTH_MAY_GO_ON: &str = "Both sessions may go on. Read a file as it is now before you change it, and leave what you did not write in place.";

pub struct SharedFile {
    pub name: String,
    pub other: Session,
    pub changed_at: Timestamp,
}

pub fn told(files: Vec<SharedFile>, now: Timestamp) -> String {
    let mut by_session: BTreeMap<Session, Vec<SharedFile>> = BTreeMap::new();
    for file in files {
        by_session.entry(file.other.clone()).or_default().push(file);
    }
    let mut lines: Vec<String> = by_session
        .iter()
        .map(|(other, files)| about(files, start_of_its_request(other).as_deref(), now))
        .collect();
    lines.push(String::from(BOTH_MAY_GO_ON));
    lines.join("\n")
}

fn about(files: &[SharedFile], request: Option<&str>, now: Timestamp) -> String {
    let mut named: Vec<String> = files
        .iter()
        .take(NAMED_AT_MOST)
        .map(|file| format!("{} (last {})", file.name, ago(file.changed_at, now)))
        .collect();
    if files.len() > NAMED_AT_MOST {
        named.push(format!("{} more", files.len() - NAMED_AT_MOST));
    }
    let request = request.map_or_else(String::new, |request| {
        format!(" That session was asked: \"{request}\"")
    });
    format!(
        "Another session open in the same checkout has changed, and not committed, {}.{request}",
        named.join(", ")
    )
}

fn ago(at: Timestamp, now: Timestamp) -> String {
    match now.duration_since(at).as_mins() {
        ..=0 => String::from("less than a minute ago"),
        minutes => format!("{:#} ago", SignedDuration::from_mins(minutes)),
    }
}

fn start_of_its_request(session: &Session) -> Option<String> {
    let asked = first_asked(session, LETTERS_READ).unwrap_or_else(|error| {
        tracing::warn!(name: "together.request_unread", about = session.id, error = format!("{error:#}"), "together.request_unread");
        None
    });
    asked
        .map(|text| on_one_line(&Secrets::default().hide(&text)))
        .filter(|text| !text.is_empty())
}

fn on_one_line(text: &str) -> String {
    let line = text
        .split(|letter: char| letter.is_whitespace() || letter.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    match line.char_indices().nth(LETTERS_SHOWN) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::{Session, SharedFile, about, on_one_line};

    #[test]
    fn many_files_of_one_session_are_one_line_that_names_the_first_few() {
        let now = Timestamp::from_second(100_000).unwrap();
        let files: Vec<SharedFile> = (0..7)
            .map(|nth| SharedFile {
                name: format!("{nth}.md"),
                other: Session {
                    app: String::from("claude-code"),
                    id: String::from("s"),
                },
                changed_at: now - SignedDuration::from_secs(nth * 70),
            })
            .collect();
        assert_eq!(
            about(&files, Some("Fold the paper"), now),
            "Another session open in the same checkout has changed, and not committed, 0.md (last less than a minute ago), 1.md (last 1m ago), 2.md (last 2m ago), 3.md (last 3m ago), 4.md (last 4m ago), 2 more. That session was asked: \"Fold the paper\""
        );
    }

    #[test]
    fn a_long_request_of_several_lines_is_cut_to_one_short_line() {
        let shown = on_one_line(&"é\n\n".repeat(200));
        assert_eq!(shown.chars().count(), 121);
        assert!(shown.starts_with("é é") && shown.ends_with('…'));
    }
}
