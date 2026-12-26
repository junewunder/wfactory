use std::fmt;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::evidence::Verdict;
use crate::exchanges::WithThePerson;
use crate::told_whole::told_whole;

pub const MOST_LINES: usize = 60;
pub(crate) const MOST_TYPED: usize = 10;
pub(crate) const MOST_FILES: usize = 8;
pub(crate) const MOST_COMMITS: usize = 5;
pub(crate) const MOST_CHECKS: usize = 8;
pub(crate) const MOST_UNCOMMITTED: usize = 4;
pub(crate) const MOST_RUNNING: usize = 3;
pub(crate) const MOST_SUBAGENTS: usize = 20;
pub(crate) const MOST_FILES_OF_A_SUBAGENT: usize = 2;
const CATEGORIES_THAT_GIVE_WAY: usize = 6;
const ITEM: &str = "- ";
const HEADER_LINES: usize = 3;
const HEADING_AND_CUT: usize = 2;
const HEADING_CUT_AND_NOT_KNOWN: usize = 3;
const OTHERS_LINE: usize = 1;
const OPEN_HEADING: usize = 1;
const FAILED_LINE: usize = 1;
const QUESTION_LINE: usize = 1;
const SHORTER_AND_SHORTER: [(usize, usize); 5] = [(6, 200), (4, 160), (3, 120), (2, 100), (1, 70)];
const CHANGED_FILES: &str = "Changed files";
const CUT_SHORT: &str = "(cut short)";
const LONGEST_RECAP: usize = HEADER_LINES
    + MOST_TYPED
    + HEADING_AND_CUT
    + MOST_FILES
    + HEADING_CUT_AND_NOT_KNOWN
    + MOST_COMMITS
    + HEADING_CUT_AND_NOT_KNOWN
    + MOST_CHECKS
    + HEADING_AND_CUT
    + OPEN_HEADING
    + FAILED_LINE
    + MOST_UNCOMMITTED
    + HEADING_AND_CUT
    + OTHERS_LINE
    + MOST_RUNNING
    + HEADING_AND_CUT
    + QUESTION_LINE;
const _: () = assert!(
    LONGEST_RECAP <= MOST_LINES,
    "Lower one of the MOST_ limits: a recap may not be longer than MOST_LINES"
);
const ITEMS_THAT_GIVE_WAY: usize =
    MOST_TYPED + MOST_FILES + MOST_COMMITS + MOST_CHECKS + MOST_UNCOMMITTED + MOST_RUNNING;
const _: () = assert!(
    LONGEST_RECAP - ITEMS_THAT_GIVE_WAY
        + CATEGORIES_THAT_GIVE_WAY
        + MOST_SUBAGENTS
        + HEADING_AND_CUT
        <= MOST_LINES,
    "Lower MOST_SUBAGENTS: with one item of everything else, a recap may not be longer than MOST_LINES"
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cut<T> {
    pub shown: Vec<T>,
    pub left_out: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Made {
    AtAStop,
    FromItsTranscript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    Changed,
    Deleted,
    PerhapsChanged,
    ChangedByItOrAnother,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Typed {
    pub at: Timestamp,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub path: String,
    pub how: How,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub subject: String,
    pub surely_its: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangedSince {
    ItsEnd { files: u64, more_may_have: bool },
    ItsBeginning { files: u64, more_may_have: bool },
    NotKnown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub runs: u64,
    pub verdict: Verdict,
    pub changed_while_it_ran: u64,
    pub changed_since: Option<ChangedSince>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uncommitted {
    pub its: Cut<String>,
    pub others: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    pub failed_checks: u64,
    pub uncommitted: Option<Uncommitted>,
    pub end_not_seen: Cut<String>,
    pub question_put_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stands {
    StillRunning,
    Finished,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Report {
    BeginsInItsOwnWords(String),
    NoLongerKept,
    CouldNotBeRead,
    NoneSeen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subagent {
    pub n: u64,
    pub depth: u64,
    pub agent: Option<String>,
    pub description: String,
    pub began: Option<Timestamp>,
    pub ended: Option<Timestamp>,
    pub stands: Stands,
    pub files: Cut<String>,
    pub more_files_may_have_changed: bool,
    pub report: Option<Report>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recap {
    pub app: String,
    pub session: String,
    pub folder: Option<String>,
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
    pub written_at: Timestamp,
    pub made: Made,
    pub unread_lines: u64,
    pub typed: Cut<Typed>,
    pub exchanges: Option<WithThePerson>,
    pub files: Cut<File>,
    pub more_files_may_have_changed: bool,
    pub commits: Cut<Commit>,
    pub some_commits_unread: bool,
    pub checks: Cut<Check>,
    #[serde(default = "Cut::nothing")]
    pub subagents: Cut<Subagent>,
    pub open: Open,
}

impl<T> Cut<T> {
    fn nothing() -> Cut<T> {
        Cut::to(Vec::new(), 0)
    }

    pub fn to(every: Vec<T>, at_most: usize) -> Cut<T> {
        let left_out = every.len().saturating_sub(at_most) as u64;
        let mut shown = every;
        shown.truncate(at_most);
        Cut { shown, left_out }
    }

    pub fn to_the_first_and_the_last(mut every: Vec<T>, at_most: usize) -> Cut<T> {
        let left_out = every.len().saturating_sub(at_most);
        if left_out > 0 {
            every.drain(1..=left_out);
        }
        Cut {
            shown: every,
            left_out: left_out as u64,
        }
    }

    fn fewer(&self, at_most: usize, cut: fn(Vec<T>, usize) -> Cut<T>) -> Cut<T>
    where
        T: Clone,
    {
        let mut fewer = cut(self.shown.clone(), at_most);
        fewer.left_out += self.left_out;
        fewer
    }

    fn count(&self) -> u64 {
        self.shown.len() as u64 + self.left_out
    }
}

impl How {
    pub fn is_surely_its(self) -> bool {
        matches!(self, How::Changed | How::Deleted)
    }
}

pub(crate) fn counted(count: u64, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        _ => format!("{count} {one}s"),
    }
}

pub(crate) fn minute(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

impl fmt::Display for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let how = match self.how {
            How::Changed => "",
            How::Deleted => " (deleted)",
            How::PerhapsChanged => " (perhaps by this session)",
            How::ChangedByItOrAnother => " (by this session or another)",
        };
        write!(f, "{}{how}", self.path)
    }
}

impl fmt::Display for Commit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let perhaps = match self.surely_its {
            true => "",
            false => " (perhaps by this session)",
        };
        write!(f, "{} {}{perhaps}", self.id, self.subject)
    }
}

fn at_least(files: u64, more_may_have: bool) -> String {
    let files = counted(files, "file");
    match more_may_have {
        true => format!("at least {files}"),
        false => files,
    }
}

impl fmt::Display for ChangedSince {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            ChangedSince::ItsEnd {
                files: 0,
                more_may_have: false,
            } => write!(f, ", and no change was seen since"),
            ChangedSince::ItsEnd {
                files: 0,
                more_may_have: true,
            }
            | ChangedSince::NotKnown => {
                write!(f, ", and whether files changed since is not known")
            }
            ChangedSince::ItsEnd {
                files,
                more_may_have,
            } => write!(f, ", then {} changed", at_least(files, more_may_have)),
            ChangedSince::ItsBeginning {
                files,
                more_may_have,
            } => {
                let files = at_least(files, more_may_have);
                write!(f, ", and {files} changed since it began")
            }
        }
    }
}

impl fmt::Display for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let verdict = match self.verdict {
            Verdict::Passed => "passed",
            Verdict::Failed => "failed",
            Verdict::NotKnown => "ended, its verdict is not known",
            Verdict::EndNotSeen => "started, its end was not seen",
        };
        write!(f, "{}: {verdict}", self.name)?;
        if self.changed_while_it_ran > 0 {
            let files = counted(self.changed_while_it_ran, "file");
            write!(f, " with {files} changed while it ran")?;
        }
        if let Some(since) = &self.changed_since {
            write!(f, "{since}")?;
        }
        if self.runs > 1 {
            write!(f, " (the last of {} runs)", self.runs)?;
        }
        Ok(())
    }
}

fn listed<T: fmt::Display>(lines: &mut Vec<String>, heading: &str, cut: &Cut<T>) {
    lines.push(format!("{heading} ({})", cut.count()));
    let indent = match heading.starts_with(ITEM) {
        true => "  - ",
        false => ITEM,
    };
    lines.extend(cut.shown.iter().map(|shown| format!("{indent}{shown}")));
    if cut.left_out > 0 {
        lines.push(format!("{indent}and {} more not shown", cut.left_out));
    }
}

fn lasted(took: SignedDuration) -> String {
    let seconds = took.as_secs().max(0);
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m {seconds}s"),
        (hours, minutes, _) => format!("{hours}h {minutes}m"),
    }
}

impl Subagent {
    pub fn how_it_ended(&self) -> String {
        let how = match self.stands {
            Stands::StillRunning => return String::from("was still running when last seen"),
            Stands::Finished => "finished",
            Stands::Failed => "failed",
            Stands::Stopped => "was stopped",
        };
        match self.began.zip(self.ended) {
            Some((began, ended)) => format!("{how} after {}", lasted(ended.duration_since(began))),
            None => how.to_owned(),
        }
    }

    pub fn what_it_changed(&self) -> String {
        let more = self.more_files_may_have_changed;
        if self.files.shown.is_empty() {
            return String::from(match more {
                true => "changed files not known",
                false => "changed no file",
            });
        }
        let at_least = if more { "at least " } else { "" };
        let shown = self.files.shown.join(", ");
        match self.files.left_out {
            0 => format!("changed {at_least}{shown}"),
            left_out => {
                let left_out = counted(left_out, "more file");
                format!("changed {at_least}{shown} and {left_out}")
            }
        }
    }
}

impl fmt::Display for Subagent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let how = self.how_it_ended();
        let changed = self.what_it_changed();
        write!(f, "{}. {}: {how}, {changed}, ", self.n, self.description)?;
        match &self.report {
            None => write!(f, "no report"),
            Some(Report::BeginsInItsOwnWords(start)) => {
                write!(f, "reported in its words: \"{start}\"")
            }
            Some(Report::NoLongerKept) => write!(f, "its report is no longer kept"),
            Some(Report::CouldNotBeRead) => write!(f, "its report could not be read"),
            Some(Report::NoneSeen) => write!(f, "no report was seen"),
        }
    }
}

pub(crate) fn letters_in(lines: &[String]) -> usize {
    lines.iter().map(|line| line.chars().count() + 1).sum()
}

pub(crate) fn on_one_line(text: &str) -> String {
    text.split(|letter: char| letter.is_whitespace() || letter.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn cut_to(line: &str, longest: usize) -> String {
    if line.chars().count() <= longest {
        return line.to_owned();
    }
    let start: String = line.chars().take(longest.saturating_sub(1)).collect();
    format!("{start}…")
}

impl Recap {
    pub(crate) fn fitted(self) -> Recap {
        let mut fitted = self.clone();
        for items in (1..MOST_TYPED).rev() {
            if fitted.lines_around(Vec::new()).len() <= MOST_LINES {
                break;
            }
            fitted = Recap {
                subagents: self.subagents.clone(),
                ..self.with_at_most(items)
            };
        }
        fitted
    }

    pub fn within(&self, letters: usize) -> Vec<String> {
        let whole = self.lines();
        if letters_in(&whole) <= letters {
            return whole;
        }
        let exchanges = told_whole(self, Some(letters / 2));
        let letters = letters.saturating_sub(letters_in(&exchanges));
        let mut lines = self.shortened_to(letters);
        let after_the_typed = lines
            .iter()
            .position(|line| line.starts_with(CHANGED_FILES))
            .unwrap_or(lines.len());
        lines.splice(after_the_typed..after_the_typed, exchanges);
        lines
    }

    fn shortened_to(&self, letters: usize) -> Vec<String> {
        let mut lines = self.lines_around(Vec::new());
        for (most_items, longest_line) in SHORTER_AND_SHORTER {
            if letters_in(&lines) <= letters {
                return lines;
            }
            lines = self.with_at_most(most_items).lines_around(Vec::new());
            for line in &mut lines {
                *line = cut_to(line, longest_line);
            }
        }
        if letters_in(&lines) <= letters {
            return lines;
        }
        lines.push(CUT_SHORT.to_owned());
        while lines.len() > 1 && letters_in(&lines) > letters {
            lines.remove(lines.len() - 2);
        }
        lines
    }

    fn with_at_most(&self, items: usize) -> Recap {
        let open = &self.open;
        Recap {
            typed: self.typed.fewer(items, Cut::to_the_first_and_the_last),
            files: self.files.fewer(items, Cut::to),
            commits: self.commits.fewer(items, Cut::to),
            checks: self.checks.fewer(items, Cut::to),
            subagents: self.subagents.fewer(items, Cut::to),
            open: Open {
                uncommitted: open.uncommitted.as_ref().map(|uncommitted| Uncommitted {
                    its: uncommitted.its.fewer(items, Cut::to),
                    others: uncommitted.others,
                }),
                end_not_seen: open.end_not_seen.fewer(items, Cut::to),
                ..open.clone()
            },
            ..self.clone()
        }
    }

    pub fn lines(&self) -> Vec<String> {
        self.lines_around(told_whole(self, None))
    }

    fn lines_around(&self, exchanges: Vec<String>) -> Vec<String> {
        let mut lines = self.header();
        self.say_what_was_typed(&mut lines);
        lines.extend(exchanges);
        self.say_what_changed(&mut lines);
        self.say_what_was_checked(&mut lines);
        self.say_what_subagents_did(&mut lines);
        self.say_what_is_open(&mut lines);
        lines
    }

    fn header(&self) -> Vec<String> {
        let mut lines = vec![format!("Recap of the session {}", self.session)];
        let folder = self.folder.as_deref().unwrap_or("a folder not known");
        let when = match (self.first, self.last) {
            (Some(first), Some(last)) => format!("{} to {}", minute(first), minute(last)),
            _ => String::from("at a time not known"),
        };
        lines.push(format!("{folder}, {when}"));
        let written = minute(self.written_at);
        let mut made = match self.made {
            Made::AtAStop => format!("Written after its stop, {written}."),
            Made::FromItsTranscript => format!("Made from its transcript, {written}."),
        };
        if self.unread_lines > 0 {
            let unread = counted(self.unread_lines, "line");
            made = format!("{made} {unread} of the transcript could not be read.");
        }
        lines.push(made);
        lines
    }

    fn say_what_was_typed(&self, lines: &mut Vec<String>) {
        if self.typed.shown.is_empty() {
            lines.push(String::from("Asked: no message typed by a person was seen"));
            return;
        }
        lines.push(format!("Asked ({})", self.typed.count()));
        for (nth, typed) in self.typed.shown.iter().enumerate() {
            lines.push(format!("- {}", typed.text));
            if nth == 0 && self.typed.left_out > 0 {
                let left_out = counted(self.typed.left_out, "message");
                lines.push(format!("- {left_out} not shown here"));
            }
        }
    }

    fn say_what_changed(&self, lines: &mut Vec<String>) {
        if self.files.shown.is_empty() {
            lines.push(format!("{CHANGED_FILES}: no change was seen"));
        } else {
            listed(lines, CHANGED_FILES, &self.files);
        }
        if self.more_files_may_have_changed {
            lines.push(String::from(
                "- what its commands and subagents changed is not known",
            ));
        }
        if !self.commits.shown.is_empty() {
            listed(lines, "Commits", &self.commits);
        } else if !self.some_commits_unread {
            lines.push(String::from("Commits: no commit was seen"));
        }
        if self.some_commits_unread {
            lines.push(String::from(match self.commits.shown.is_empty() {
                true => "Commits: not known",
                false => "- whether there are more is not known",
            }));
        }
    }

    fn say_what_was_checked(&self, lines: &mut Vec<String>) {
        if self.checks.shown.is_empty() {
            lines.push(String::from("Checks: no run of a known check was seen"));
        } else {
            listed(lines, "Checks", &self.checks);
        }
    }

    fn say_what_subagents_did(&self, lines: &mut Vec<String>) {
        if self.subagents.shown.is_empty() {
            return;
        }
        let count = self.subagents.count();
        lines.push(format!(
            "Subagents ({count}), a report in quotes being an agent's words that nothing checked"
        ));
        for subagent in &self.subagents.shown {
            let indent = "  ".repeat(usize::try_from(subagent.depth).unwrap_or(0));
            lines.push(format!("{indent}{ITEM}{subagent}"));
        }
        if self.subagents.left_out > 0 {
            let left_out = self.subagents.left_out;
            lines.push(format!("{ITEM}and {left_out} more not shown"));
        }
    }

    fn say_what_is_open(&self, lines: &mut Vec<String>) {
        lines.push(String::from("Open"));
        let open = &self.open;
        if open.failed_checks > 0 {
            let failed = counted(open.failed_checks, "check");
            lines.push(format!("- {failed} failed when last run"));
        }
        match (&open.uncommitted, self.made) {
            (None, Made::AtAStop) => {
                lines.push(String::from("- which files are uncommitted is not known"));
            }
            (None, Made::FromItsTranscript) => lines.push(String::from(
                "- which files it left uncommitted is not known: a transcript does not say",
            )),
            (Some(uncommitted), _) => {
                if uncommitted.its.shown.is_empty() {
                    let what = "- no uncommitted file was seen that this session changed";
                    lines.push(String::from(what));
                } else {
                    listed(lines, "- uncommitted", &uncommitted.its);
                }
                if uncommitted.others > 0 {
                    let others = counted(uncommitted.others, "other uncommitted file");
                    lines.push(format!("- {others}, not seen changed by this session"));
                }
            }
        }
        if !open.end_not_seen.shown.is_empty() {
            let what = "- started, and their end was not seen";
            listed(lines, what, &open.end_not_seen);
        }
        if let Some(at) = open.question_put_at {
            let at = minute(at);
            lines.push(format!("- a question put at {at} has no answer"));
        }
    }
}

impl fmt::Display for Recap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.lines().join("\n"))
    }
}
