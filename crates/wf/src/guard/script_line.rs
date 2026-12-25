use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{Asked, Found, Guard, LooksAgain};
use crate::report::shell::{ScriptRun, UpTo};

const LOOKS_THAT_MUST_STILL_FIT: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScriptLine {
    file: PathBuf,
    line: usize,
}

impl fmt::Display for ScriptLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.file.display(), self.line)
    }
}

struct Time {
    answer_by: Option<Instant>,
    longest_look: Duration,
}

impl Time {
    fn is_left(&self) -> bool {
        self.answer_by.is_none_or(|by| {
            let left = by.saturating_duration_since(os::call_began());
            left > self.longest_look.saturating_mul(LOOKS_THAT_MUST_STILL_FIT)
        })
    }

    fn look(&mut self, looks: impl FnOnce() -> bool) -> Option<bool> {
        if !self.is_left() {
            return None;
        }
        let began = os::call_began();
        let found = looks();
        self.longest_look = self.longest_look.max(began.elapsed());
        Some(found)
    }
}

fn after_lines(scripts: &[ScriptRun], mut lines: usize) -> UpTo {
    for (nth, script) in scripts.iter().enumerate() {
        if lines <= script.lines {
            return UpTo { script: nth, lines };
        }
        lines -= script.lines;
    }
    UpTo {
        script: scripts.len(),
        lines: 0,
    }
}

fn first_that_finds(
    mut finds_nothing: usize,
    mut finds: usize,
    mut look: impl FnMut(usize) -> Option<bool>,
) -> Option<usize> {
    while finds - finds_nothing > 1 {
        let between = finds_nothing.midpoint(finds);
        if look(between)? {
            finds = between;
        } else {
            finds_nothing = between;
        }
    }
    Some(finds)
}

impl Guard {
    pub(super) fn script_line(
        &self,
        (asked, answer_by): (&Asked<'_>, Option<Instant>),
        found: &Found,
        first_look: Duration,
        look_again: impl Fn(LooksAgain, &Asked<'_>) -> anyhow::Result<Option<Found>>,
    ) -> Option<ScriptLine> {
        let scripts = &asked.read().scripts;
        let all = scripts.iter().map(|script| script.lines).sum();
        if all == 0 {
            return None;
        }
        let reading = |lines| {
            let up_to = after_lines(scripts, lines);
            asked.reading_scripts_up_to(up_to, asked.answer_by)
        };
        let named = |lines| (lines > 0).then(|| named(scripts, lines, &asked.event.folder));
        let mut time = Time {
            answer_by,
            longest_look: Duration::ZERO,
        };
        let mut by_words =
            |lines| time.look(|| self.stops.matches(&reading(lines)).unwrap_or(false));
        let first = if by_words(0)? {
            0
        } else {
            first_that_finds(0, all, by_words)?
        };
        let Some(looks) = self.looks_again.filter(|_| found.answer.holds_the_call()) else {
            return named(first);
        };
        let mut time = Time {
            answer_by,
            longest_look: first_look,
        };
        let mut by_a_look = |lines| {
            time.look(|| {
                look_again(looks, &reading(lines))
                    .is_ok_and(|found| found.is_some_and(|found| found.answer.holds_the_call()))
            })
        };
        match by_a_look(first) {
            Some(false) if first < all => {
                named(first_that_finds(first, all, by_a_look).unwrap_or(first))
            }
            _ => named(first),
        }
    }
}

fn named(scripts: &[ScriptRun], lines: usize, folder: &Path) -> ScriptLine {
    let UpTo { script, lines } = after_lines(scripts, lines);
    let file = scripts
        .get(script)
        .map_or(Path::new(""), |script| &script.file);
    ScriptLine {
        file: file.strip_prefix(folder).unwrap_or(file).to_path_buf(),
        line: lines,
    }
}
