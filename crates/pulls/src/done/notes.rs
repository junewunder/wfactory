use anyhow::Context;
use lane::Issues;

use crate::done::{Fate, Finishing, Part};
use crate::held::held;
use crate::left::alike::are_close;
use crate::left::issues::{Created, Issue, changed_since, file, newest_open};
use crate::left::{LOCK_FILE, LeftForLater, LeftNotes, Note, noted, write};

impl Finishing<'_, '_> {
    pub(super) fn notes(&mut self) -> anyhow::Result<()> {
        let merged = self.merged;
        let left = LeftForLater::read(&merged.body)?;
        let waiting = left.waiting().count();
        if waiting == 0 {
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
            for note in left.waiting() {
                let what = format!("file the note \"{}\" as an issue", note.title);
                self.says(Part::Note, Fate::Would, what, None);
            }
            return Ok(());
        }
        self.files_the_notes()
    }

    fn files_the_notes(&mut self) -> anyhow::Result<()> {
        let (gh, root, merged) = (self.gh, self.here.root(), self.merged);
        let _held = held(self.here.state_dir(), LOCK_FILE)?;
        let waiting: Vec<Note> = noted(gh, root, merged.number)?
            .left
            .waiting()
            .cloned()
            .collect();
        if waiting.is_empty() {
            return Ok(());
        }
        let since = changed_since(gh, root, &merged.merged_at)?;
        let open = newest_open(gh, root)?;
        let mut settled: Vec<(&Note, u64)> = Vec::new();
        let mut filed: Vec<(&Note, Created)> = Vec::new();
        for note in &waiting {
            if let Some(issue) = first_of(&since, merged.number, note) {
                let what = format!(
                    "the note \"{}\" was filed before, as issue #{}",
                    note.title, issue.number
                );
                self.keeps(Part::Note, what, None);
                settled.push((note, issue.number));
                continue;
            }
            let close = open.iter().find(|issue| {
                !issue.is_of_any_note(merged.number) && are_close(&issue.title, &note.title)
            });
            if let Some(issue) = close {
                let what = format!(
                    "the note \"{}\" is not filed, since the open issue #{} has a close title: {}",
                    note.title, issue.number, issue.url
                );
                self.keeps(Part::Note, what, None);
                settled.push((note, issue.number));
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
                Ok(created) => filed.push((note, created)),
                Err(error) => {
                    let what = format!("the note \"{}\" was not filed: {error:#}", note.title);
                    self.says(Part::Note, Fate::Failed, what, None);
                }
            }
        }
        if !filed.is_empty() {
            let since = changed_since(gh, root, &merged.merged_at);
            for (note, created) in filed {
                let earlier = match &since {
                    Ok(since) => first_of(since, merged.number, note)
                        .filter(|first| first.number < created.number),
                    Err(_) => None,
                };
                let what = format!(
                    "filed the note \"{}\" as issue #{}: {}",
                    note.title, created.number, created.html_url
                );
                self.says(Part::Note, Fate::Did, what, None);
                let Some(first) = earlier else {
                    settled.push((note, created.number));
                    continue;
                };
                let comment = format!(
                    "#{} was filed for the same note at the same time.",
                    first.number
                );
                Issues::new(gh, root, &merged.repository).close(created.number, &comment)?;
                let what = format!(
                    "closed issue #{}, since another session filed the same note as #{}",
                    created.number, first.number
                );
                self.says(Part::Note, Fate::Did, what, None);
                settled.push((note, first.number));
            }
            since.context(
                "the notes are filed, but whether another session filed them too could not be told",
            )?;
        }
        if settled.is_empty() {
            return Ok(());
        }
        let left = noted(gh, root, merged.number)?.left;
        let left = settled
            .into_iter()
            .try_fold(left, |left, (note, issue)| left.settled(&note.name, issue))?;
        write(gh, root, merged.number, &left).context(
            "the issues of the notes could not be written into the description: make the same call again, which files nothing twice",
        )
    }
}

fn first_of<'i>(issues: &'i [Issue], pull_request: u64, note: &Note) -> Option<&'i Issue> {
    issues
        .iter()
        .filter(|issue| issue.is_of(pull_request, note))
        .min_by_key(|issue| issue.number)
}
