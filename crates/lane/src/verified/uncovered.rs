use super::{AskedAbout, NotCheckedLine, NotCheckedSince, VerifiedLine};
use crate::Error;

const UNCOVERED: &str = "changed files that no check covers";

pub(super) fn lines(about: &mut AskedAbout<'_>) -> Result<Vec<VerifiedLine>, Error> {
    let files = about.needed.covered_by_no_check.clone();
    if files.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![VerifiedLine::NotChecked(NotCheckedLine {
        what: String::from(UNCOVERED),
        reason: NotCheckedSince::NoCheckCovers { files },
    })])
}
