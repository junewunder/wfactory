use anyhow::Context;

use crate::done::{Fate, Finishing, Part};
use crate::held::held;
use crate::left::alike::are_close;
use crate::left::issues::{Created, Issue, Issues, changed_since, file, newest_open};
use crate::left::{LOCK_FILE, LeftForLater, LeftNotes, Note, noted, write};

struct Settled<'n> {
    note: &'n Note,
    issue: u64,
    doubles: Vec<u64>,
}

impl Finishing<'_, '_> {
    pub(super) fn notes(&mut self) -> anyhow::Result<()> {
        let merged = self.merged;
        let left = LeftForLater::read(&merged.body)?;
        let waiting = left.waiting().count();
        let may_file = merged.is_by_the_viewer()
            && merged.viewer_may_push
            && self.left_notes == LeftNotes::Filed;
        if left.notes.is_empty() || (waiting == 0 && !may_file) {
            return Ok(());
        }
        if !merged.is_by_the_viewer() {
            let what = format!(
                "another account opened #{} and left {waiting} for later in its description, so nothing is filed for them: {}",
                merged.number, merged.url
            );
            self.keeps(Part::Note, what, None);
            return Ok(());
        }
        let not_filed = match self.left_notes {
            LeftNotes::Shown => Some(String::new()),
            LeftNotes::Filed if !merged.viewer_may_push => Some(format!(
                " and not filed, since this account may not push to {}",
                merged.repository
            )),
            LeftNotes::Filed => None,
        };
        if let Some(why) = not_filed {
            for note in left.waiting() {
                let what = format!("left for later{why}: {}", note.human());
                self.keeps(Part::Note, what, None);
            }
            return Ok(());
        }
        if !self.doing {
            self.settles_what_was_filed(&left.notes)?;
            return Ok(());
        }
        let (gh, root) = (self.gh, self.here.root());
        let _held = held(self.here.state_dir(), LOCK_FILE)?;
        let notes = noted(gh, root, merged.number)?.left.notes;
        let (mut settled, to_file) = self.settles_what_was_filed(&notes)?;
        if !to_file.is_empty() {
            self.files(&to_file, &mut settled)?;
        }
        if settled.is_empty() {
            return Ok(());
        }
        let left = noted(gh, root, merged.number)?.left;
        let before = left.body.clone();
        let left = settled.into_iter().try_fold(left, |left, settled| {
            left.settled(&settled.note.name, settled.issue, &settled.doubles)
        })?;
        if left.body == before {
            return Ok(());
        }
        write(gh, root, merged.number, &left).context(
            "the issues of the notes could not be written into the description: make the same call again, which files nothing twice",
        )
    }

    fn settles_what_was_filed<'n>(
        &mut self,
        notes: &'n [Note],
    ) -> anyhow::Result<(Vec<Settled<'n>>, Vec<&'n Note>)> {
        let Issues { read, cut } =
            changed_since(self.gh, self.here.root(), &self.merged.merged_at)?;
        let (mut settled, mut to_file) = (Vec::new(), Vec::new());
        for note in notes {
            let is_waiting = note.issue.is_none();
            match self.keeps_one_issue(&read, note, None) {
                Some(one) if is_waiting => {
                    let what = format!(
                        "the note \"{}\" was filed before, as issue #{}",
                        note.title, one.issue
                    );
                    self.keeps(Part::Note, what, None);
                    settled.push(one);
                }
                Some(one) if note.names_one_of(&one.doubles) => settled.push(one),
                None if is_waiting => to_file.push(note),
                Some(_) | None => {}
            }
        }
        match cut {
            Some(cut) if !to_file.is_empty() => {
                let what = format!(
                    "{} not filed, since whether they were filed before cannot be told: {cut}",
                    match to_file.len() {
                        1 => String::from("1 note was"),
                        many => format!("{many} notes were"),
                    }
                );
                self.says(Part::Note, Fate::Failed, what, None);
                to_file.clear();
            }
            Some(cut) => {
                let what = format!("a second issue for a note may stand open unseen, since {cut}");
                self.keeps(Part::Note, what, None);
            }
            None => {}
        }
        if !self.doing {
            for note in &to_file {
                let what = format!("file the note \"{}\" as an issue", note.title);
                self.says(Part::Note, Fate::Would, what, None);
            }
        }
        Ok((settled, to_file))
    }

    fn files<'n>(
        &mut self,
        notes: &[&'n Note],
        settled: &mut Vec<Settled<'n>>,
    ) -> anyhow::Result<()> {
        let (gh, root, merged) = (self.gh, self.here.root(), self.merged);
        let open = newest_open(gh, root)?;
        let mut filed: Vec<(&Note, Created)> = Vec::new();
        for note in notes {
            let close = open.read.iter().find(|issue| {
                !issue.is_of_any_note(merged.number) && are_close(&issue.title, &note.title)
            });
            if let Some(issue) = close {
                let what = format!(
                    "the note \"{}\" is not filed, since the open issue #{} has a close title: {}",
                    note.title, issue.number, issue.url
                );
                self.keeps(Part::Note, what, None);
                settled.push(Settled {
                    note,
                    issue: issue.number,
                    doubles: Vec::new(),
                });
                continue;
            }
            match file(
                gh,
                root,
                &merged.repository,
                merged.number,
                &merged.url,
                note,
            ) {
                Ok(created) => {
                    let what = format!(
                        "filed the note \"{}\" as issue #{}: {}",
                        note.title, created.number, created.html_url
                    );
                    self.says(Part::Note, Fate::Did, what, None);
                    filed.push((note, created));
                }
                Err(error) => {
                    let what = format!("the note \"{}\" was not filed: {error:#}", note.title);
                    self.says(Part::Note, Fate::Failed, what, None);
                }
            }
        }
        if filed.is_empty() {
            return Ok(());
        }
        if let Some(cut) = open.cut {
            let what = format!(
                "an older open issue may say the same as a note filed now, since only the newest were compared: {cut}"
            );
            self.keeps(Part::Note, what, None);
        }
        let not_told = match changed_since(gh, root, &merged.merged_at) {
            Ok(Issues { read, cut }) => {
                for (note, created) in filed {
                    let one = self.keeps_one_issue(&read, note, Some(created.number));
                    settled.extend(one);
                }
                cut
            }
            Err(error) => Some(format!("{error:#}")),
        };
        if let Some(why) = not_told {
            let what = format!(
                "the notes are filed, but whether another session filed them too could not be told: make the same call again, which closes what was filed twice: {why}"
            );
            self.says(Part::Note, Fate::Failed, what, None);
        }
        Ok(())
    }

    fn keeps_one_issue<'n>(
        &mut self,
        issues: &[Issue],
        note: &'n Note,
        just_filed: Option<u64>,
    ) -> Option<Settled<'n>> {
        let merged = self.merged;
        let mut of_the_note: Vec<(bool, u64)> = issues
            .iter()
            .filter(|issue| issue.is_of(merged.number, note))
            .map(|issue| (!issue.is_open(), issue.number))
            .collect();
        let is_listed = |number: &u64| of_the_note.iter().any(|(_, listed)| listed == number);
        if let Some(number) = just_filed.filter(|number| !is_listed(number)) {
            of_the_note.push((false, number));
        }
        of_the_note.sort_unstable();
        let (&(_, kept), doubles) = of_the_note.split_first()?;
        for (_, double) in doubles.iter().filter(|(is_closed, _)| !is_closed) {
            self.closes_the_double(*double, kept);
        }
        Some(Settled {
            note,
            issue: kept,
            doubles: doubles.iter().map(|(_, number)| *number).collect(),
        })
    }

    fn closes_the_double(&mut self, double: u64, kept: u64) {
        let repository = &self.merged.repository;
        let why = format!("since issue #{kept} was filed for the same note");
        if !self.doing {
            let what = format!("close issue #{double}, {why}");
            self.says(Part::Note, Fate::Would, what, None);
            return;
        }
        let comment = format!("#{kept} was filed for the same note.");
        let issues = lane::Issues::new(self.gh, self.here.root(), repository);
        match issues.close(double, &comment) {
            Ok(()) => {
                let what = format!("closed issue #{double}, {why}");
                self.says(Part::Note, Fate::Did, what, None);
            }
            Err(error) => {
                let what = format!("issue #{double} is still open, {why}: {error:#}");
                let later = format!("gh issue close {double} --repo {repository}");
                self.says(Part::Note, Fate::Failed, what, Some(later));
            }
        }
    }
}
