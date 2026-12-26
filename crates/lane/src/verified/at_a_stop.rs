use super::in_words::some_of;
use super::{CheckedLine, NotCheckedLine, NotCheckedSince, Verified};
use crate::owner_check::HoldsBy;

const NAMED_ONE_BY_ONE: usize = 4;
pub(super) const NEVER_RUN: &str = "never run";
const ONLY_BY_PACKAGE: &str =
    "Checked only on the files of their packages, while other files differ";
const NO_CHECK_CALLED_FOR: &str = "No check was called for: no file differs from where this branch left the default branch. This does not say that any check passed.";

impl NotCheckedSince {
    fn in_a_few_words(&self) -> &'static str {
        match self {
            NotCheckedSince::NeverRan => NEVER_RUN,
            NotCheckedSince::RanOnEarlierFiles { .. } => "last ran on earlier files",
            NotCheckedSince::RanOnFilesFromElsewhere { .. } => "last ran on other files",
            NotCheckedSince::RanOnUnknownFiles { .. } => "last ran on files not on record",
            NotCheckedSince::PassedWhileFilesChanged { .. } => {
                "the files changed while it ran, or could not be read when it ended"
            }
            NotCheckedSince::NoVerdict { .. } => "gave no verdict",
            NotCheckedSince::PassSetAside { .. } => "its pass was set aside by a restart",
            NotCheckedSince::NotHeardYet { .. } => "started, no verdict read yet",
            NotCheckedSince::WaitsForAPerson { .. } => "waits for a person",
            NotCheckedSince::NoCheckCovers { .. } => "no check covers them",
        }
    }
}

fn names<'a>(lines: impl Iterator<Item = &'a String>) -> Vec<String> {
    lines.cloned().collect()
}

impl Verified {
    pub fn at_a_stop(&self) -> String {
        if self.changed == 0 {
            return String::from(NO_CHECK_CALLED_FOR);
        }
        let mut without_a_check = 0;
        let mut not_checked: Vec<&NotCheckedLine> = Vec::new();
        for line in &self.not_checked {
            match &line.reason {
                NotCheckedSince::NoCheckCovers { files } => without_a_check += files.len(),
                _ => not_checked.push(line),
            }
        }
        let failed = names(self.failed.iter().map(|line| &line.what));
        let all = self.checked.len() + failed.len() + not_checked.len();
        let mut said = if all > NAMED_ONE_BY_ONE {
            self.counted(all, &failed, &not_checked)
        } else {
            self.named(&failed, &not_checked)
        };
        match without_a_check {
            0 => {}
            1 => said.push(String::from("1 changed file has no check.")),
            files => said.push(format!("{files} changed files have no check.")),
        }
        let words: Vec<String> = said
            .iter()
            .flat_map(|sentence| sentence.split_whitespace())
            .map(str::to_owned)
            .collect();
        words.join(" ")
    }

    fn checked_by(&self) -> (Vec<String>, Vec<String>) {
        let by_package = |line: &&CheckedLine| line.holds_by == Some(HoldsBy::PackageFiles);
        let (by_package, exactly): (Vec<_>, Vec<_>) = self.checked.iter().partition(by_package);
        let names = |lines: Vec<&CheckedLine>| lines.iter().map(|line| line.what.clone()).collect();
        (names(exactly), names(by_package))
    }

    fn named(&self, failed: &[String], not_checked: &[&NotCheckedLine]) -> Vec<String> {
        let (exactly, by_package) = self.checked_by();
        let mut said = vec![match exactly.is_empty() {
            true => String::from("Checked on these files: nothing."),
            false => format!("Checked on these files: {}.", exactly.join(", ")),
        }];
        if !by_package.is_empty() {
            said.push(format!("{ONLY_BY_PACKAGE}: {}.", by_package.join(", ")));
        }
        if !failed.is_empty() {
            said.push(format!("Failed: {}.", failed.join(", ")));
        }
        if !not_checked.is_empty() {
            let each: Vec<String> = not_checked
                .iter()
                .map(|line| format!("{} ({})", line.what, line.reason.in_a_few_words()))
                .collect();
            said.push(format!("Not checked: {}.", each.join(", ")));
        }
        said
    }

    fn counted(
        &self,
        all: usize,
        failed: &[String],
        not_checked: &[&NotCheckedLine],
    ) -> Vec<String> {
        let (exactly, by_package) = self.checked_by();
        let mut said = vec![format!(
            "Checked on these files: {} of {all}.",
            exactly.len()
        )];
        if !by_package.is_empty() {
            said.push(format!("{ONLY_BY_PACKAGE}: {}.", by_package.len()));
        }
        if !failed.is_empty() {
            said.push(format!(
                "Failed: {} ({}).",
                failed.len(),
                some_of(failed, str::to_owned)
            ));
        }
        if !not_checked.is_empty() {
            let never_ran = names(
                not_checked
                    .iter()
                    .filter(|line| line.reason == NotCheckedSince::NeverRan)
                    .map(|line| &line.what),
            );
            let named = if never_ran.is_empty() {
                String::new()
            } else {
                format!(" ({NEVER_RUN}: {})", some_of(&never_ran, str::to_owned))
            };
            said.push(format!("Not checked: {}{named}.", not_checked.len()));
        }
        said
    }
}
