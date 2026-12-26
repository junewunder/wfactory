pub mod alike;
pub mod issues;

use std::ops::Range;
use std::path::Path;

use lane::Gh;
use serde::{Deserialize, Serialize};

use crate::body::{LEFT_ENDS, LEFT_STARTS, digest, left_part, put, put_before_the_checked_part};
use crate::reading::{OfPullRequest, OfRepository, asked};

pub const LOCK_FILE: &str = "pr-left-notes.lock";
const HEADING: &str = "## Left for later";
const ITEM: &str = "- ";
const NAMED: &str = " <!-- wf:note ";
const NAMED_ENDS: &str = " -->";
const REASON: &str = "- Why: ";
const PLACE: &str = "- Where: ";
const ISSUE: &str = "- Issue: ";
const PERMISSIONS_THAT_PUSH: [&str; 3] = ["ADMIN", "MAINTAIN", "WRITE"];

const NOTED: &str = "query=query PullRequestNotes($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){nameWithOwner pullRequest(number:$number){\
    url state body viewerDidAuthor}}}";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LeftNotes {
    #[default]
    Shown,
    Filed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    pub name: String,
    pub title: String,
    pub reason: String,
    pub place: String,
    pub issue: Option<String>,
    #[serde(skip)]
    lines: Range<usize>,
}

pub fn words_of(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn place_of(text: &str) -> String {
    words_of(&text.replace('`', ""))
}

impl Note {
    pub fn new(title: &str, reason: &str, place: &str) -> Note {
        let (title, reason, place) = (words_of(title), words_of(reason), place_of(place));
        Note {
            name: digest(&[title.as_str(), &reason, &place].join("\n")),
            title,
            reason,
            place,
            issue: None,
            lines: 0..0,
        }
    }

    pub fn texts(&self) -> [(&'static str, &str); 3] {
        [
            ("the title", &self.title),
            ("the reason", &self.reason),
            ("the place", &self.place),
        ]
    }

    pub fn human(&self) -> String {
        let place = match self.place.is_empty() {
            true => String::new(),
            false => format!(" ({})", self.place),
        };
        let reason = match self.reason.is_empty() {
            true => String::new(),
            false => format!(": {}", self.reason),
        };
        format!("{}{place}{reason}", self.title)
    }

    pub fn names_one_of(&self, issues: &[u64]) -> bool {
        let named = self.issue.as_deref();
        named.is_some_and(|named| issues.iter().any(|issue| named == format!("#{issue}")))
    }

    fn written(&self) -> String {
        let Note {
            name,
            title,
            reason,
            place,
            ..
        } = self;
        format!("{ITEM}{title}{NAMED}{name}{NAMED_ENDS}\n  {REASON}{reason}\n  {PLACE}`{place}`")
    }

    fn begun_by(item: &str, lines: Range<usize>) -> Note {
        let named = item
            .split_once(NAMED)
            .and_then(|(title, rest)| Some((title, rest.split_once(NAMED_ENDS)?.0)));
        let (title, name) = named.unwrap_or((item, ""));
        let title = words_of(title);
        Note {
            name: match name {
                "" => digest(&title),
                name => name.to_owned(),
            },
            title,
            reason: String::new(),
            place: String::new(),
            issue: None,
            lines,
        }
    }

    fn takes(&mut self, line: &str) {
        let line = line.trim();
        if let Some(reason) = line.strip_prefix(REASON) {
            self.reason = words_of(reason);
        } else if let Some(place) = line.strip_prefix(PLACE) {
            self.place = place_of(place);
        } else if let Some(issue) = line.strip_prefix(ISSUE) {
            self.issue = Some(words_of(issue));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftForLater {
    pub body: String,
    part: Option<Range<usize>>,
    pub notes: Vec<Note>,
}

impl LeftForLater {
    pub fn read(body: &str) -> anyhow::Result<LeftForLater> {
        let body = body.replace("\r\n", "\n");
        let part = left_part(&body)?;
        let mut notes: Vec<Note> = Vec::new();
        if let Some(part) = &part {
            let ends = part.end - LEFT_ENDS.len();
            let mut at = part.start + LEFT_STARTS.len();
            for line in body[at..ends].split_inclusive('\n') {
                let lines = at..at + line.len();
                at = lines.end;
                if let Some(item) = line.strip_prefix(ITEM) {
                    notes.push(Note::begun_by(item, lines));
                } else if let Some(note) = notes.last_mut()
                    && !line.trim().is_empty()
                {
                    note.takes(line);
                    note.lines.end = lines.end;
                }
            }
        }
        Ok(LeftForLater { body, part, notes })
    }

    pub fn waiting(&self) -> impl Iterator<Item = &Note> {
        self.notes.iter().filter(|note| note.issue.is_none())
    }

    pub fn with(mut self, note: &Note) -> anyhow::Result<LeftForLater> {
        let written = note.written();
        match (&self.part, self.notes.last()) {
            (_, Some(last)) => {
                let before = self.body[..last.lines.end].trim_end().len();
                self.body.insert_str(before, &format!("\n{written}"));
            }
            (Some(part), None) => {
                let ends = part.end - LEFT_ENDS.len();
                put(&mut self.body, ends, &written);
            }
            (None, None) => {
                let block = format!("{LEFT_STARTS}\n\n{HEADING}\n\n{written}\n\n{LEFT_ENDS}");
                put_before_the_checked_part(&mut self.body, &block)?;
            }
        }
        LeftForLater::read(&self.body)
    }

    pub fn without(mut self, name: &str) -> anyhow::Result<LeftForLater> {
        let gone = self.notes.iter().find(|note| note.name == name);
        if let Some(gone) = gone {
            self.body.replace_range(gone.lines.clone(), "");
        }
        if let Some(part) = left_part(&self.body)? {
            let within = part.start + LEFT_STARTS.len()..part.end - LEFT_ENDS.len();
            let left = self.body[within].trim();
            if left.is_empty() || left == HEADING {
                let at = part.start;
                self.body.replace_range(part, "");
                put(&mut self.body, at, "");
            }
        }
        LeftForLater::read(&self.body)
    }

    pub fn settled(
        mut self,
        name: &str,
        issue: u64,
        doubles: &[u64],
    ) -> anyhow::Result<LeftForLater> {
        let Some(note) = self.notes.iter().find(|note| note.name == name) else {
            return Ok(self);
        };
        let lines = note.lines.clone();
        match &note.issue {
            None => {
                let end = self.body[..lines.end].trim_end().len();
                self.body.insert_str(end, &format!("\n  {ISSUE}#{issue}"));
            }
            Some(named) if note.names_one_of(doubles) => {
                let named = format!("{ISSUE}{named}");
                let written = self.body[lines.clone()].replace(&named, &format!("{ISSUE}#{issue}"));
                self.body.replace_range(lines, &written);
            }
            Some(_) => {}
        }
        LeftForLater::read(&self.body)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Holding {
    name_with_owner: String,
    #[serde(flatten)]
    of: OfPullRequest<Described>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Described {
    url: String,
    state: String,
    body: String,
    viewer_did_author: bool,
}

pub struct Noted {
    pub repository: String,
    pub url: String,
    pub is_open: bool,
    pub is_by_the_viewer: bool,
    pub left: LeftForLater,
}

pub fn noted(gh: &Gh, root: &Path, number: u64) -> anyhow::Result<Noted> {
    let of = format!("number={number}");
    let answer: OfRepository<Holding> = asked(gh, root, NOTED, &["-F", &of], &[])?;
    let Holding {
        name_with_owner,
        of: OfPullRequest { pull_request },
    } = answer.repository;
    Ok(Noted {
        repository: name_with_owner,
        url: pull_request.url,
        is_open: pull_request.state == "OPEN",
        is_by_the_viewer: pull_request.viewer_did_author,
        left: LeftForLater::read(&pull_request.body)?,
    })
}

pub fn write(gh: &Gh, root: &Path, number: u64, left: &LeftForLater) -> anyhow::Result<()> {
    let number = number.to_string();
    gh.run(root, &["pr", "edit", &number, "--body", &left.body])?;
    Ok(())
}

pub fn may_push(permission: Option<&str>) -> bool {
    permission.is_some_and(|permission| PERMISSIONS_THAT_PUSH.contains(&permission))
}

#[cfg(test)]
mod tests {
    use super::{LeftForLater, Note};
    use crate::body::{CHECKED_ENDS, CHECKED_STARTS, LEFT_STARTS, Part, merged};

    fn after(
        body: &str,
        change: impl FnOnce(LeftForLater) -> anyhow::Result<LeftForLater>,
    ) -> LeftForLater {
        LeftForLater::read(body)
            .and_then(change)
            .unwrap_or_else(|_| unreachable!())
    }

    #[test]
    fn notes_come_and_go_and_every_other_word_of_the_description_stays() {
        let body = format!("## What\n\nIt\n\n{CHECKED_STARTS}\n\ngreen\n\n{CHECKED_ENDS}");
        let one = Note::new("Retry\nthe upload", "It needs a clock", "`src/send.rs:40`");
        let two = Note::new("Name the lamp", "It has none", "src/lamp.rs");
        let left = after(&body, |left| left.with(&one)?.with(&two));
        let said: Vec<String> = left.notes.iter().map(Note::human).collect();
        assert_eq!(
            said,
            [
                "Retry the upload (src/send.rs:40): It needs a clock",
                "Name the lamp (src/lamp.rs): It has none"
            ]
        );
        assert!(left.body.find(LEFT_STARTS) < left.body.find(CHECKED_STARTS));

        let by_hand = left
            .body
            .replace("It has none", "It has none\n  A person's word")
            .replace('\n', "\r\n");
        let left = after(&by_hand, |left| {
            left.settled(&two.name, 12, &[])?.without(&one.name)
        });
        assert!(left.body.contains("`src/lamp.rs`\n  - Issue: #12"));
        assert!(left.body.contains("A person's word"));
        assert_eq!(left.waiting().count(), 0);
        assert_eq!(left.notes[0].issue.as_deref(), Some("#12"));
        assert_eq!(after(&left.body, |left| left.without(&two.name)).body, body);
    }

    #[test]
    fn texts_written_again_leave_the_notes_and_are_never_put_among_them() {
        let part = |heading: &str, text: &str| Part {
            line: format!("## {heading}"),
            heading: heading.to_owned(),
            own: String::new(),
            text: Some(text.to_owned()),
        };
        let write = |body: &str, parts: &[Part]| {
            merged(body, parts, "green", || None)
                .unwrap_or_else(|_| unreachable!())
                .body
        };
        let first = write("", &[part("What", "Old")]);
        let note = Note::new("Retry the upload", "It needs a clock", "src/send.rs");
        let left = after(&first, |left| left.with(&note));
        let again = write(
            &left.body,
            &[part("What", "New"), part("Left for later", "Nothing")],
        );
        let kept = after(&again, Ok);
        assert_eq!(kept.notes.len(), 1);
        assert_eq!(kept.notes[0].human(), note.human());
        assert!(again.contains("New") && !again.contains("Old"), "{again}");
        assert!(again.find("Nothing") < again.find(LEFT_STARTS), "{again}");
    }
}
