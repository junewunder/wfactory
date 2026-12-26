use super::{AskedAbout, CheckedLine, FailedLine, NotCheckedLine, NotCheckedSince, VerifiedLine};
use crate::Error;
use crate::check_by_eye::{NeededByEye, SeenOnTheseFiles};

pub(super) fn lines(about: &mut AskedAbout<'_>) -> Result<Vec<VerifiedLine>, Error> {
    Ok(about.needed.by_eye.iter().map(line).collect())
}

fn line(needed: &NeededByEye) -> VerifiedLine {
    let what = needed.check.clone();
    match &needed.on_these_files {
        SeenOnTheseFiles::AsItShouldBe(person) => VerifiedLine::Checked(CheckedLine {
            what,
            at: person.at,
            took: None,
            run: None,
            holds_by: None,
            seen: Some(person.said.clone()),
        }),
        SeenOnTheseFiles::NotAsItShouldBe(person) => VerifiedLine::Failed(FailedLine {
            what,
            at: person.at,
            took: None,
            why: format!(
                "a person saw that it is not as it should be: {}",
                person.said
            ),
            failures: Vec::new(),
            run: None,
        }),
        SeenOnTheseFiles::WaitsForAPerson => VerifiedLine::NotChecked(NotCheckedLine {
            what,
            reason: NotCheckedSince::WaitsForAPerson {
                do_this: needed.do_this.clone(),
                should_see: needed.should_see.clone(),
            },
        }),
    }
}
