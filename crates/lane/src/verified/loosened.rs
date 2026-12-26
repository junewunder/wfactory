use proof::LineAt;

use super::{AskedAbout, LoosenedBy, LoosenedLine, QuotedLine, VerifiedLine};
use crate::git::Git;
use crate::needed_checks::changed_files;
use crate::{DEFAULT_GIT_LIMIT, Error};

type SaysHow = fn(QuotedLine) -> LoosenedBy;

pub(super) fn lines(about: &mut AskedAbout<'_>) -> Result<Vec<VerifiedLine>, Error> {
    let since = &about.needed.since;
    let found = proof::loosened(about.checkout, since, about.tree).map_err(|error| {
        Error::LoosenedNotRead {
            since: since.clone(),
            why: format!("{error:#}"),
        }
    })?;
    let on_lines = |lines: Vec<LineAt>, how: SaysHow| {
        lines.into_iter().map(move |at| {
            let quoted = QuotedLine {
                line: at.line,
                text: at.text,
                seen_at: at.seen_at,
            };
            (at.file, how(quoted))
        })
    };
    let mut loosened: Vec<(String, LoosenedBy)> = found
        .removed_files
        .into_iter()
        .map(|gone| (gone.file, LoosenedBy::TestFileRemoved { held: gone.held }))
        .collect();
    loosened.extend(
        found
            .removed
            .into_iter()
            .map(|at| (at.file, LoosenedBy::TestRemoved { test: at.name })),
    );
    loosened.extend(on_lines(found.skipped, LoosenedBy::TestSkipped));
    loosened.extend(on_lines(found.runs_alone, LoosenedBy::OtherTestsSkipped));
    loosened.extend(on_lines(found.lints_allowed, LoosenedBy::LintAllowed));
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let changed = changed_files(&git, about.checkout, since, about.tree)?;
    loosened.extend(
        changed
            .into_iter()
            .filter(|path| about.scope.decides_what_checks_do(path))
            .map(|path| (path, LoosenedBy::DecidesTheChecks)),
    );
    Ok(loosened
        .into_iter()
        .map(|(file, by)| VerifiedLine::Loosened(LoosenedLine { file, by }))
        .collect())
}
