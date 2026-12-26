use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use lane::{MadeFrom, PullRequestOfCommit};
use serde::Serialize;
use together::Session;
use tracker::UnitId;

use super::asked::Asked;
use crate::of_commit::{named, on_one_line, short};
use crate::recap::{counted, minute};

const LONGEST_MESSAGE_SHOWN: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    MadeTheCommit,
    MadeACommitItReplaced,
    HadChangedTheFile,
    MadeACommitOfThePullRequest,
    LeftTheFileAsTheCommitHoldsIt,
    ChangedTheFileSince,
}

#[derive(Debug, Serialize)]
pub struct BySession {
    #[serde(flatten)]
    pub session: Session,
    pub how: How,
    pub perhaps: bool,
    pub is_open: Option<bool>,
    #[serde(flatten)]
    pub asked: Asked,
}

#[derive(Debug, Serialize)]
pub struct UnitOfIt {
    pub id: UnitId,
    pub title: String,
    pub key: Option<String>,
    pub command: String,
}

#[derive(Debug, Serialize)]
pub struct PullRequests {
    pub found: Option<Vec<PullRequestOfCommit>>,
    not_known_because: Option<String>,
    number_in_the_title: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct Commit {
    pub id: String,
    pub subject: String,
    pub at: Timestamp,
    pub is_to_be_ignored: bool,
    pub pull_requests: PullRequests,
}

#[derive(Debug, Serialize)]
pub struct ShownPart {
    pub lines: Vec<usize>,
    pub file_then: String,
    pub commit: Option<Commit>,
    pub units: Vec<UnitOfIt>,
    pub claimed_elsewhere: BTreeSet<String>,
    pub sessions: Vec<BySession>,
    pub changed_since_by_someone_not_known: bool,
}

#[derive(Debug, Serialize)]
pub struct Why {
    pub file: String,
    pub work_tree: String,
    pub parts: Vec<ShownPart>,
}

type ToldAlready = BTreeMap<Session, Timestamp>;

fn number_in(subject: &str) -> Option<u64> {
    let (_, number) = subject.trim_end().strip_suffix(')')?.rsplit_once("(#")?;
    number.parse().ok()
}

impl PullRequests {
    pub fn found(found: Vec<PullRequestOfCommit>) -> PullRequests {
        PullRequests {
            found: Some(found),
            not_known_because: None,
            number_in_the_title: None,
        }
    }

    pub fn not_known(why: &str, subject: &str) -> PullRequests {
        PullRequests {
            found: None,
            not_known_because: Some(on_one_line(why)),
            number_in_the_title: number_in(subject),
        }
    }

    fn lines(&self) -> Vec<String> {
        let Some(found) = &self.found else {
            let why = self.not_known_because.as_deref().unwrap_or_default();
            let in_the_title = self
                .number_in_the_title
                .map(|number| format!("the commit's title names #{number}; "))
                .unwrap_or_default();
            return vec![format!("  Pull request: not known, {in_the_title}{why}")];
        };
        if found.is_empty() {
            return vec![String::from("  Pull request: none that GitHub knows")];
        }
        found
            .iter()
            .map(|one| {
                let made = match &one.commit_made_from {
                    Some(MadeFrom::AllItsCommits) => {
                        let all = one.commits.len() as u64 + one.commits_not_listed;
                        let not_looked_at = match one.commits_not_listed {
                            0 => String::new(),
                            more => format!(", {more} of them not looked at"),
                        };
                        format!(
                            ", whose {} GitHub made into this one{not_looked_at}",
                            counted(all, "commit")
                        )
                    }
                    Some(MadeFrom::Only(before)) => {
                        format!(", where it was {} before a rebase", short(before))
                    }
                    None => String::new(),
                };
                let open = if one.is_merged { "" } else { ", not merged" };
                format!(
                    "  Pull request #{}{open}{made}: {}",
                    one.number,
                    on_one_line(&one.url)
                )
            })
            .collect()
    }
}

fn ranges(lines: &[usize]) -> String {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for line in lines {
        match ranges.last_mut() {
            Some((_, last)) if *last + 1 == *line => *last = *line,
            _ => ranges.push((*line, *line)),
        }
    }
    let shown: Vec<String> = ranges
        .iter()
        .map(|(first, last)| match first == last {
            true => first.to_string(),
            false => format!("{first}-{last}"),
        })
        .collect();
    let noun = if lines.len() == 1 { "Line" } else { "Lines" };
    format!("{noun} {}", shown.join(", "))
}

fn shortened(text: &str) -> String {
    let letters = text.chars().count();
    if letters <= LONGEST_MESSAGE_SHOWN {
        return text.to_owned();
    }
    let start: String = text.chars().take(LONGEST_MESSAGE_SHOWN).collect();
    let more = counted((letters - LONGEST_MESSAGE_SHOWN) as u64, "more letter");
    format!("{start}… (+{more}, which --json prints)")
}

impl BySession {
    fn head(&self) -> String {
        let session = named(&self.session);
        let perhaps = |surely: &str, perhaps: &str| match self.perhaps {
            true => format!("  {perhaps} {session}"),
            false => format!("  {surely} {session}"),
        };
        match self.how {
            How::MadeTheCommit => perhaps("By", "Perhaps by"),
            How::MadeACommitItReplaced => {
                perhaps("It replaced a commit by", "It replaced a commit perhaps by")
            }
            How::HadChangedTheFile => perhaps(
                "It holds changes to this file by",
                "It holds changes to this file perhaps by",
            ),
            How::MadeACommitOfThePullRequest => perhaps(
                "A commit of the pull request is by",
                "A commit of the pull request is perhaps by",
            ),
            How::LeftTheFileAsTheCommitHoldsIt => format!(
                "  Who made it is not known, but it holds this file just as {session} left it"
            ),
            How::ChangedTheFileSince => {
                let changed = perhaps("The file was changed by", "The file was perhaps changed by");
                let stands = match self.is_open {
                    Some(true) => "is open now",
                    _ => "is no longer open",
                };
                format!("{changed}, which {stands}")
            }
        }
    }

    fn lines(&self, told_already: &mut ToldAlready) -> Vec<String> {
        let mut lines = vec![self.head()];
        let asked = &self.asked;
        let (Some(message), Some(change)) = (&asked.message, asked.first_changed_the_file_at)
        else {
            let why = asked.not_known_because.as_deref().unwrap_or_default();
            lines.push(format!("    Asked: not known, {}", on_one_line(why)));
            return lines;
        };
        let at = minute(message.at);
        if told_already.insert(self.session.clone(), message.at) == Some(message.at) {
            lines.push(format!("    Asked {at}, as told above"));
            return lines;
        }
        let left_out = match message.later_ones_may_be_left_out {
            true => " (its recap leaves out messages after this one)",
            false => "",
        };
        lines.push(format!(
            "    Asked {at}, last before it first changed this file {}{left_out}:",
            minute(change)
        ));
        let text = shortened(&message.text);
        lines.extend(text.lines().map(|line| format!("      {line}")));
        lines
    }
}

impl ShownPart {
    fn lines(&self, file_now: &str, told_already: &mut ToldAlready) -> Vec<String> {
        let then = match self.file_then == file_now {
            true => String::new(),
            false => format!(", then in {}", on_one_line(&self.file_then)),
        };
        let head = ranges(&self.lines);
        let mut lines = Vec::new();
        match &self.commit {
            None => lines.push(format!("{head}: in no commit yet")),
            Some(commit) => {
                lines.push(format!(
                    "{head}: commit {} {:?}, made {}{then}",
                    short(&commit.id),
                    commit.subject,
                    minute(commit.at)
                ));
                if commit.is_to_be_ignored {
                    lines.push(String::from(
                        "  It is one of the commits to ignore, but git found no earlier line that this one came from",
                    ));
                }
                lines.extend(commit.pull_requests.lines());
            }
        }
        for unit in &self.units {
            let key = unit.key.as_ref().map(|key| format!(" ({key})"));
            lines.push(format!(
                "  By unit {} {:?}{}: {}",
                unit.id,
                on_one_line(&unit.title),
                key.unwrap_or_default(),
                unit.command
            ));
        }
        for key in &self.claimed_elsewhere {
            lines.push(format!("  By a unit that is not in this state, for {key}"));
        }
        for session in &self.sessions {
            lines.extend(session.lines(told_already));
        }
        if self.changed_since_by_someone_not_known {
            lines.push(String::from(
                "  The file was changed again since, by no session known",
            ));
        }
        let nobody =
            self.sessions.is_empty() && self.units.is_empty() && self.claimed_elsewhere.is_empty();
        if nobody {
            lines.push(String::from("  Session: not known"));
        }
        lines
    }
}

impl Why {
    pub fn in_words(&self) -> String {
        let mut told_already = ToldAlready::new();
        let mut lines = vec![on_one_line(&self.file)];
        for part in &self.parts {
            lines.extend(part.lines(&self.file, &mut told_already));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::{number_in, ranges};

    #[test]
    fn lines_beside_each_other_are_told_as_a_range() {
        assert_eq!(ranges(&[4]), "Line 4");
        assert_eq!(ranges(&[1, 2, 3, 7, 9, 10]), "Lines 1-3, 7, 9-10");
    }

    #[test]
    fn a_number_is_read_from_the_end_of_a_title_alone() {
        assert_eq!(number_in("Fold the paper (#12)"), Some(12));
        for none in ["Fold (#12) again", "Fold #12", "Fold (12)"] {
            assert_eq!(number_in(none), None, "{none}");
        }
    }
}
