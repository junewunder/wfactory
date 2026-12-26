use jiff::{SignedDuration, Timestamp};

use super::at_a_stop::NEVER_RUN;
use super::{
    CheckedLine, FailedLine, KeptRun, LoosenedBy, LoosenedLine, NotCheckedLine, NotCheckedSince,
    QuotedLine, RanTo, SettledNothing, Verified,
};
use crate::check_by_eye::what_to_look_at;
use crate::needed_checks::{FilesOfRun, PATHS_NAMED_PER_CHECK};
use crate::owner_check::{BY_THEIR_PACKAGES_FILES, HoldsBy};
use crate::places::{Places, without_climbing_paths};

const LOOSENED_LINES_SAID: usize = 50;
const LETTERS_QUOTED: usize = 160;
const LETTERS_QUOTED_AFTER: usize = 40;
const CUT: &str = "\u{2026}";
const SOURCE: &str = "This is from wf's own record.";

enum Reader<'a> {
    AtThisMachine,
    OfThePullRequest(&'a Places),
}

impl Reader<'_> {
    fn free(&self, text: &str) -> String {
        let Reader::OfThePullRequest(_) = self else {
            return text.to_owned();
        };
        in_code(&self.plain(text))
    }

    fn file(&self, path: &str) -> String {
        match self {
            Reader::AtThisMachine => path.to_owned(),
            Reader::OfThePullRequest(_) => in_code(path),
        }
    }

    fn plain(&self, text: &str) -> String {
        match self {
            Reader::AtThisMachine => text.replace(char::is_control, " "),
            Reader::OfThePullRequest(places) => {
                without_climbing_paths(&places.first_line_without_paths(text))
            }
        }
    }

    fn quoted(&self, line: &str, seen_at: usize) -> String {
        let up_to_there: String = line.chars().take(seen_at).collect();
        let seen_at = self.plain(&up_to_there).chars().count();
        let quoted = cut_around(&self.plain(line), seen_at);
        match self {
            Reader::AtThisMachine => quoted,
            Reader::OfThePullRequest(_) => in_code(&quoted),
        }
    }

    fn output_of(&self, run: Option<&KeptRun>) -> String {
        match (self, run) {
            (Reader::AtThisMachine, Some(run)) => {
                format!(". Full output of job {}: {}", run.job, run.output.display())
            }
            (Reader::AtThisMachine, None) | (Reader::OfThePullRequest(_), _) => String::new(),
        }
    }
}

pub(super) fn some_of(names: &[String], shown: impl Fn(&str) -> String) -> String {
    let named: Vec<String> = names
        .iter()
        .take(PATHS_NAMED_PER_CHECK)
        .map(|name| shown(name))
        .collect();
    match names.len() - named.len() {
        0 => named.join(", "),
        more => format!("{} and {more} more", named.join(", ")),
    }
}

fn cut_around(line: &str, seen_at: usize) -> String {
    let letters = line.chars().count();
    if letters <= LETTERS_QUOTED {
        return line.to_owned();
    }
    let end = (seen_at + LETTERS_QUOTED_AFTER).clamp(LETTERS_QUOTED, letters);
    let start = end - LETTERS_QUOTED;
    let kept: String = line.chars().skip(start).take(LETTERS_QUOTED).collect();
    let cut_if = |is_cut: bool| if is_cut { CUT } else { "" };
    format!("{}{kept}{}", cut_if(start > 0), cut_if(end < letters))
}

fn in_code(text: &str) -> String {
    let plain: String = text
        .chars()
        .map(|c| match c {
            '`' => '\'',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    format!("`{plain}`")
}

fn time(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M:%S UTC").to_string()
}

fn after(took: Option<SignedDuration>) -> String {
    match took.map(|took| took.as_secs()) {
        None => String::new(),
        Some(0) => String::from(", in under a second"),
        Some(seconds) => format!(", in {:#}", SignedDuration::from_secs(seconds)),
    }
}

fn files_changed(count: usize) -> String {
    match count {
        1 => String::from("1 file changed since"),
        count => format!("{count} files changed since"),
    }
}

impl RanTo {
    fn said(&self, reader: &Reader<'_>) -> String {
        match self {
            RanTo::Passed => String::from("passed"),
            RanTo::Failed { why } => format!("failed ({})", reader.free(why)),
            RanTo::NoVerdict { why } => format!("gave no verdict ({})", reader.free(why)),
        }
    }
}

impl CheckedLine {
    fn said(&self, reader: &Reader<'_>) -> String {
        if let Some(seen) = &self.seen {
            return format!(
                "{}: a person saw at {} that it is as it should be: {}",
                reader.free(&self.what),
                time(self.at),
                reader.free(seen)
            );
        }
        format!(
            "{}: passed at {}{}{}{}",
            reader.free(&self.what),
            time(self.at),
            after(self.took),
            match self.holds_by {
                Some(HoldsBy::PackageFiles) =>
                    format!(", on {}", HoldsBy::PackageFiles.which_files()),
                Some(HoldsBy::ExactFiles) | None => String::new(),
            },
            reader.output_of(self.run.as_ref())
        )
    }
}

impl FailedLine {
    fn said(&self, reader: &Reader<'_>) -> String {
        let failures = match self.failures.as_slice() {
            [] => String::new(),
            named => format!(": {}", some_of(named, |name| reader.free(name))),
        };
        format!(
            "{}: failed at {}{} ({}){failures}{}",
            reader.free(&self.what),
            time(self.at),
            after(self.took),
            reader.free(&self.why),
            reader.output_of(self.run.as_ref())
        )
    }
}

impl NotCheckedLine {
    fn said(&self, reader: &Reader<'_>) -> String {
        format!("{}: {}", reader.free(&self.what), self.reason.said(reader))
    }
}

impl NotCheckedSince {
    fn said(&self, reader: &Reader<'_>) -> String {
        match self {
            NotCheckedSince::NeverRan => String::from(NEVER_RUN),
            NotCheckedSince::RanOnEarlierFiles {
                ran,
                at,
                files_changed_since,
                run,
            } => {
                let since = files_changed_since.map_or_else(
                    || {
                        String::from(
                            "which git no longer keeps, so how many files changed since is not known",
                        )
                    },
                    files_changed,
                );
                format!(
                    "{} at {} on earlier files, {since}{}",
                    ran.said(reader),
                    time(*at),
                    reader.output_of(run.as_ref())
                )
            }
            NotCheckedSince::RanOnFilesFromElsewhere {
                ran,
                at,
                files_that_differ,
                run,
            } => {
                let differ = match files_that_differ {
                    None => String::from(
                        "which git no longer keeps, so how many files differ is not known",
                    ),
                    Some(1) => String::from("1 file differs"),
                    Some(count) => format!("{count} files differ"),
                };
                format!(
                    "{} at {} on files of neither this checkout nor a commit behind it, {differ}{}",
                    ran.said(reader),
                    time(*at),
                    reader.output_of(run.as_ref())
                )
            }
            NotCheckedSince::RanOnUnknownFiles { ran, at, run } => format!(
                "{} at {}, but which files it ran on is not on record{}",
                ran.said(reader),
                time(*at),
                reader.output_of(run.as_ref())
            ),
            NotCheckedSince::PassedWhileFilesChanged { at, run } => format!(
                "passed at {}, but the files changed while it ran, or could not be read when it ended{}",
                time(*at),
                reader.output_of(run.as_ref())
            ),
            NotCheckedSince::NoVerdict { why, at, run } => format!(
                "gave no verdict at {} ({}){}",
                time(*at),
                reader.free(why),
                reader.output_of(run.as_ref())
            ),
            NotCheckedSince::PassSetAside {
                at,
                run,
                later: None,
            } => format!(
                "passed at {}, but a restart set that pass aside and no verdict has come since{}",
                time(*at),
                reader.output_of(run.as_ref())
            ),
            NotCheckedSince::PassSetAside {
                at,
                run,
                later:
                    Some(SettledNothing {
                        why,
                        at: later_at,
                        run: later_run,
                    }),
            } => format!(
                "passed at {}, but a restart set that pass aside, and the latest run on these files gave no verdict at {} ({}){}{}",
                time(*at),
                time(*later_at),
                reader.free(why),
                reader.output_of(run.as_ref()),
                reader.output_of(later_run.as_ref())
            ),
            NotCheckedSince::NotHeardYet { job, started_on } => {
                let named = match reader {
                    Reader::AtThisMachine => format!(" as job {job}"),
                    Reader::OfThePullRequest(_) => String::new(),
                };
                let on = match started_on {
                    FilesOfRun::AsTheyStand => "",
                    FilesOfRun::ChangedSince => " on earlier files",
                    FilesOfRun::Unknown => " on files that are not on record",
                };
                format!("started{named}{on}, and no verdict has been read yet")
            }
            NotCheckedSince::WaitsForAPerson {
                do_this,
                should_see,
            } => format!(
                "waits for a person. {}",
                reader.free(&what_to_look_at(do_this, should_see))
            ),
            NotCheckedSince::NoCheckCovers { files } => some_of(files, |path| reader.file(path)),
        }
    }
}

impl LoosenedLine {
    fn said(&self, reader: &Reader<'_>) -> String {
        let file = reader.file(&self.file);
        let on_a_line = |what: &str, quoted: &QuotedLine| {
            format!(
                "{}: {what}: {}",
                reader.file(&format!("{}:{}", self.file, quoted.line)),
                reader.quoted(&quoted.text, quoted.seen_at)
            )
        };
        match &self.by {
            LoosenedBy::TestFileRemoved { held: None } => {
                format!("{file}: test file removed, whose tests wf cannot count")
            }
            LoosenedBy::TestFileRemoved { held: Some(held) } => {
                let tests = match held.tests {
                    1 => String::from("1 test"),
                    tests => format!("{tests} tests"),
                };
                let elsewhere = match held.now_elsewhere {
                    0 => String::new(),
                    1 => String::from(", 1 of them now elsewhere"),
                    count => format!(", {count} of them now elsewhere"),
                };
                format!("{file}: test file removed, which held {tests}{elsewhere}")
            }
            LoosenedBy::TestRemoved { test } => {
                format!("{file}: test removed: {}", reader.quoted(test, 0))
            }
            LoosenedBy::TestSkipped(quoted) => on_a_line("a test newly skipped", quoted),
            LoosenedBy::OtherTestsSkipped(quoted) => {
                on_a_line("only this is run, so other tests are newly skipped", quoted)
            }
            LoosenedBy::LintAllowed(quoted) => on_a_line("a lint newly allowed", quoted),
            LoosenedBy::DecidesTheChecks => {
                format!("{file}: changed, and it decides what the checks do")
            }
        }
    }
}

impl Verified {
    pub(super) fn in_one_line(&self) -> String {
        if self.changed == 0 {
            return format!(
                "No file differs from commit {}, where this branch left the default branch, so there is no change to check.",
                self.since
            );
        }
        let not_passed = format!(
            "failed: {}, not checked: {}",
            self.failed.len(),
            self.not_checked.len()
        );
        if self.checked.is_empty() {
            return format!(
                "Nothing about these changes was checked: no check passed on the files as they stand ({not_passed})."
            );
        }
        let by_package = |line: &CheckedLine| line.holds_by == Some(HoldsBy::PackageFiles);
        if self.checked.iter().any(by_package) {
            let passed = match self.failed.is_empty() && self.not_checked.is_empty() {
                true => String::from("Every check these changes call for passed"),
                false => format!(
                    "Only part of what these changes call for passed (passed: {}, {not_passed})",
                    self.checked.len()
                ),
            };
            return format!("{passed}, some only {BY_THEIR_PACKAGES_FILES}.");
        }
        if self.failed.is_empty() && self.not_checked.is_empty() {
            return String::from(
                "Every check these changes call for passed on the files as they stand.",
            );
        }
        format!(
            "Only part of what these changes call for passed on the files as they stand (passed: {}, {not_passed}).",
            self.checked.len()
        )
    }

    fn change(&self) -> String {
        let differ = match self.changed {
            1 => String::from("1 file differs"),
            changed => format!("{changed} files differ"),
        };
        format!(
            "{differ} from commit {}, where this branch left the default branch, counting what is uncommitted and untracked.",
            self.since
        )
    }

    fn loosened_lines(&self, reader: &Reader<'_>) -> Vec<String> {
        let mut said: Vec<String> = self
            .loosened
            .iter()
            .take(LOOSENED_LINES_SAID)
            .map(|line| line.said(reader))
            .collect();
        if let Some(more) = self.loosened.len().checked_sub(said.len() + 1) {
            said.push(format!(
                "and {} more, which verified --json lists",
                more + 1
            ));
        }
        said
    }

    fn lists(&self, reader: &Reader<'_>) -> [(&'static str, Vec<String>); 4] {
        [
            (
                "Checked",
                self.checked.iter().map(|line| line.said(reader)).collect(),
            ),
            (
                "Failed",
                self.failed.iter().map(|line| line.said(reader)).collect(),
            ),
            (
                "Not checked",
                self.not_checked
                    .iter()
                    .map(|line| line.said(reader))
                    .collect(),
            ),
            ("Loosened by this change", self.loosened_lines(reader)),
        ]
    }

    pub fn in_words(&self) -> String {
        if self.changed == 0 {
            return self.headline.clone();
        }
        let mut said = vec![self.headline.clone(), self.change()];
        for (list, lines) in self.lists(&Reader::AtThisMachine) {
            if lines.is_empty() {
                said.push(format!("{list}: none."));
                continue;
            }
            said.push(format!("{list}:"));
            said.extend(lines.iter().map(|line| format!("- {line}")));
        }
        said.join("\n")
    }

    pub fn for_a_pull_request(&self, places: &Places) -> String {
        if self.changed == 0 {
            return format!("**{}**\n\n{SOURCE}", self.headline);
        }
        let mut said = vec![
            format!("**{}**", self.headline),
            format!(
                "{SOURCE} {} The files as they stand are git tree `{}`.",
                self.change(),
                self.tree
            ),
        ];
        for (list, lines) in self.lists(&Reader::OfThePullRequest(places)) {
            let lines = if lines.is_empty() {
                String::from("- none")
            } else {
                lines
                    .iter()
                    .map(|line| format!("- {line}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            said.push(format!("**{list}**\n\n{lines}"));
        }
        said.join("\n\n")
    }
}
