use crate::excerpt::Excerpt;
use crate::frames::where_a_test_failed;
use crate::runs::Run;
use crate::{Counted, Failure, Found, FoundIn, Place, Shown};

const RAN: [&str; 4] = ["passed", "failed", "xfailed", "xpassed"];
const SKIPPED: [&str; 1] = ["skipped"];
const OTHER_COUNTS: [&str; 5] = ["error", "errors", "deselected", "warning", "warnings"];
const ANOTHER_EXCEPTION_FOLLOWS: [&str; 2] = [
    "During handling of the above exception, another exception occurred:",
    "The above exception was the direct cause of the following exception:",
];

#[derive(Clone, Default)]
pub struct Pytest {
    section: Section,
    blocks: Vec<Block>,
    listed: Vec<Listed>,
    beginning_was_seen: bool,
    width: Option<usize>,
    totals: Option<Totals>,
}

#[derive(Clone, Default)]
enum Section {
    #[default]
    Other,
    Blocks(Kind),
    Summary,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Failed,
    Error,
}

#[derive(Clone)]
struct Totals {
    counted: Counted,
    failed: usize,
    errors: usize,
}

impl Totals {
    fn of(&self, kind: Kind) -> usize {
        match kind {
            Kind::Failed => self.failed,
            Kind::Error => self.errors,
        }
    }
}

#[derive(Clone)]
struct Block {
    kind: Kind,
    heading: String,
    first_line: usize,
    last_line: usize,
    message: Excerpt,
    indent: Option<usize>,
    frames: Vec<Place>,
    is_past_the_traceback: bool,
}

#[derive(Clone)]
struct Listed {
    on: usize,
    kind: Kind,
    name: String,
    file: String,
    headings: [String; 2],
    reason: Option<String>,
}

fn banner(line: &str, drawn: char) -> Option<&str> {
    let line = line.trim_end();
    let inner = line.trim_matches(drawn);
    (line.starts_with(drawn)
        && line.ends_with(drawn)
        && inner.starts_with(' ')
        && inner.ends_with(' '))
    .then(|| inner.trim())
    .filter(|title| !title.trim_matches([drawn, ' ']).is_empty())
}

fn fills(line: &str, title: &str, width: usize) -> bool {
    let drawn = line.trim_end().chars().count();
    let at_its_shortest = title.chars().count() + "= ".len() + " =".len();
    drawn == width.max(at_its_shortest)
}

fn section_titled(title: &str) -> Option<Section> {
    match title {
        "FAILURES" => Some(Section::Blocks(Kind::Failed)),
        "ERRORS" => Some(Section::Blocks(Kind::Error)),
        "short test summary info" => Some(Section::Summary),
        "XFAILURES"
        | "PASSES"
        | "XPASSES"
        | "warnings summary"
        | "warnings summary (final)"
        | "rerun test summary info"
        | "tests coverage"
        | "Sending information to Paste Service" => Some(Section::Other),
        _ => (title.starts_with("slowest ") && title.ends_with("durations"))
            .then_some(Section::Other),
    }
}

fn totals(number: usize, said: &str) -> Option<Totals> {
    let (counts, time) = said.rsplit_once(" in ")?;
    let (seconds, hundredths) = time.split('s').next()?.split_once('.')?;
    seconds.parse::<u64>().ok()?;
    hundredths.parse::<u64>().ok()?;
    let is_a_count = |count: &str| {
        count.split_once(' ').is_some_and(|(count, what)| {
            count.parse::<u64>().is_ok()
                && (RAN.contains(&what)
                    || SKIPPED.contains(&what)
                    || OTHER_COUNTS.contains(&what)
                    || what.starts_with("subtests ")
                    || what.starts_with("rerun"))
        })
    };
    (counts == "no tests ran" || counts.split(", ").all(is_a_count)).then(|| {
        let sum = |of: &[&str]| {
            counts
                .split(", ")
                .filter_map(|count| count.split_once(' '))
                .filter(|(_, what)| of.contains(what))
                .filter_map(|(count, _)| count.parse::<usize>().ok())
                .sum()
        };
        Totals {
            counted: Counted::from_words(number, counts.split(", "), &RAN, &SKIPPED),
            failed: sum(&["failed", "subtests failed"]),
            errors: sum(&["error", "errors"]),
        }
    })
}

fn place_in_a_file(line: &str) -> Option<Place> {
    let (file, after) = line
        .trim()
        .strip_prefix("File \"")?
        .split_once("\", line ")?;
    let line = after.split(',').next()?.parse().ok()?;
    Some(Place {
        file: file.to_owned(),
        line,
    })
}

fn frame(line: &str) -> Option<Place> {
    if line.starts_with(char::is_whitespace) {
        return place_in_a_file(line);
    }
    let line = line.trim_end();
    let at = line
        .split_once(": ")
        .map(|(at, _)| at)
        .or_else(|| line.strip_suffix(':'))?;
    let (file, line) = at.rsplit_once(':')?;
    Some(Place {
        file: file.to_owned(),
        line: line.parse().ok()?,
    })
    .filter(|place| !place.file.is_empty())
}

impl Block {
    fn headed(kind: Kind, heading: &str, number: usize) -> Block {
        Block {
            kind,
            heading: heading.to_owned(),
            first_line: number,
            last_line: number,
            message: Excerpt::default(),
            indent: None,
            frames: Vec::new(),
            is_past_the_traceback: false,
        }
    }

    fn is_only_a_heading(&self) -> bool {
        self.first_line == self.last_line
    }

    fn has_a_traceback(&self) -> bool {
        self.indent.is_some() || !self.frames.is_empty()
    }

    fn goes_on(&mut self, number: usize, line: &str) {
        self.last_line = number;
        if banner(line, '-').is_some_and(|title| title.starts_with("Captured "))
            || banner(line, '=').is_some()
        {
            self.is_past_the_traceback = true;
        }
        if self.is_past_the_traceback {
            return;
        }
        if ANOTHER_EXCEPTION_FOLLOWS.contains(&line.trim()) {
            self.message = Excerpt::default();
            self.indent = None;
            self.frames.clear();
        } else if let Some(said) = line
            .strip_prefix('E')
            .filter(|said| said.is_empty() || said.starts_with(' '))
        {
            self.frames.extend(place_in_a_file(said));
            let spaces = said.len() - said.trim_start().len();
            let indent = *self.indent.get_or_insert(spaces);
            self.message.push(&said[spaces.min(indent)..]);
        } else {
            self.frames.extend(frame(line));
        }
    }
}

fn name_and_reason(line: &str) -> (&str, Option<&str>) {
    let line = line.trim_end();
    let split = |at: &str, kept: usize| {
        line.find(at)
            .map(|found| (&line[..found + kept], Some(&line[found + at.len()..])))
    };
    let plain = split(" - ", 0);
    let has_parameters = plain.map_or(line, |(name, _)| name).contains('[');
    if has_parameters {
        split("] - ", 1).unwrap_or((line, None))
    } else {
        plain.unwrap_or((line, None))
    }
}

impl Listed {
    fn parse(number: usize, line: &str) -> Option<Listed> {
        let (subtest, after) = if let Some(after) = line.strip_prefix("SUBFAILED") {
            let id = after[..after.find("::")?].rfind(' ')? + 1;
            (after[..id].trim(), &after[id..])
        } else {
            let after = line
                .strip_prefix("FAILED ")
                .or_else(|| line.strip_prefix("ERROR "))?;
            ("", after)
        };
        let (id, reason) = name_and_reason(after);
        let joined = |one: &str, other: &str| format!("{one} {other}").trim_end().to_owned();
        let (file, headings) = match id.split_once("::") {
            Some((file, test)) => {
                let test = match test.split_once('[') {
                    Some((test, parameters)) => {
                        format!("{}[{parameters}", test.replace("::", "."))
                    }
                    None => test.replace("::", "."),
                };
                let heading = joined(&test, subtest);
                let of_a_docstring = format!("[doctest] {heading}");
                (file, [heading, of_a_docstring])
            }
            None => (id, [format!("ERROR collecting {id}"), id.to_owned()]),
        };
        Some(Listed {
            on: number,
            kind: if line.starts_with("ERROR ") {
                Kind::Error
            } else {
                Kind::Failed
            },
            name: joined(id, subtest),
            file: file.to_owned(),
            headings,
            reason: reason.map(str::to_owned),
        })
    }

    fn is_of(&self, block: &Block) -> bool {
        if self.kind != block.kind {
            return false;
        }
        let around_the_test = block
            .heading
            .strip_prefix("ERROR at ")
            .and_then(|at| at.split_once(" of "));
        let heading = match around_the_test {
            Some((_, test)) => test,
            None => &block.heading,
        };
        self.headings.iter().any(|expected| expected == heading)
    }

    fn block_among(&self, blocks: &mut Vec<Block>) -> Option<Block> {
        let place = |block: &Block| where_a_test_failed(Some(&self.file), &block.frames);
        let fits = |block: &Block| self.is_of(block);
        let in_its_file = blocks.iter().position(|block| {
            fits(block) && place(block).is_some_and(|place| place.file == self.file)
        });
        let at = in_its_file.or_else(|| blocks.iter().position(fits))?;
        Some(blocks.remove(at))
    }

    fn into_failure(self, blocks: &mut Vec<Block>) -> Shown {
        let block = self.block_among(blocks);
        let mut on = Vec::new();
        let mut at = None;
        let mut message = Vec::new();
        if let Some(block) = block {
            on.push(block.first_line..=block.last_line);
            at = where_a_test_failed(Some(&self.file), &block.frames);
            message = block.message.into_lines();
        }
        on.push(self.on..=self.on);
        if message.is_empty() {
            message.extend(self.reason);
        }
        Shown {
            on,
            failure: Failure {
                name: self.name,
                package: None,
                at,
                message,
            },
            found_in: FoundIn::Test {
                binary: Some(self.file),
            },
        }
    }
}

impl Block {
    fn into_failure(self) -> Shown {
        let failure = Failure {
            name: self.heading,
            package: None,
            at: where_a_test_failed(None, &self.frames),
            message: self.message.into_lines(),
        };
        Shown::of_a_test(self.first_line..=self.last_line, None, failure)
    }
}

fn leave_out_headings_a_test_printed(blocks: &mut Vec<Block>, kind: Kind, totals: &Totals) {
    let read = blocks.iter().filter(|block| block.kind == kind).count();
    for _ in totals.of(kind)..read {
        let last = |fits: fn(&Block) -> bool| {
            blocks
                .iter()
                .rposition(|block| block.kind == kind && fits(block))
        };
        let printed =
            last(Block::is_only_a_heading).or_else(|| last(|block| !block.has_a_traceback()));
        let Some(printed) = printed else {
            return;
        };
        blocks.remove(printed);
    }
}

impl Pytest {
    fn heading<'l>(&self, line: &'l str, drawn: char) -> Option<&'l str> {
        banner(line, drawn).filter(|title| self.width.is_none_or(|width| fills(line, title, width)))
    }

    fn listed_and_unlisted(&mut self) -> (Vec<Block>, Vec<Block>) {
        let (listed, mut unlisted): (Vec<_>, Vec<_>) = std::mem::take(&mut self.blocks)
            .into_iter()
            .partition(|block| self.listed.iter().any(|listed| listed.kind == block.kind));
        if let Some(totals) = &self.totals {
            for kind in [Kind::Failed, Kind::Error] {
                leave_out_headings_a_test_printed(&mut unlisted, kind, totals);
            }
        }
        (listed, unlisted)
    }
}

impl Run for Pytest {
    const PRINTS_ALL_BETWEEN_ITS_ENDS: bool = true;

    fn begun_by(line: &str) -> Option<Pytest> {
        (banner(line, '=') == Some("test session starts")).then(|| Pytest {
            beginning_was_seen: true,
            width: Some(line.trim_end().chars().count()),
            ..Pytest::default()
        })
    }

    fn ends_with(&mut self, number: usize, line: &str) -> bool {
        let title = self.heading(line, '=');
        let without_a_banner = (!self.beginning_was_seen).then_some(line);
        if let Some(totals) = title
            .or(without_a_banner)
            .and_then(|said| totals(number, said))
        {
            self.totals = Some(totals);
            return true;
        }
        if let Some(section) = title.and_then(section_titled) {
            self.width
                .get_or_insert_with(|| line.trim_end().chars().count());
            self.section = section;
            return false;
        }
        match self.section {
            Section::Other => {}
            Section::Summary if title.is_some() => self.section = Section::Other,
            Section::Summary => self.listed.extend(Listed::parse(number, line)),
            Section::Blocks(kind) => {
                if let Some(heading) = self.heading(line, '_') {
                    self.blocks.push(Block::headed(kind, heading, number));
                } else if let Some(block) = self.blocks.last_mut() {
                    block.goes_on(number, line);
                }
            }
        }
        false
    }

    fn is_reading_a_failure(&self) -> bool {
        matches!(self.section, Section::Blocks(_) | Section::Summary)
    }

    fn found(mut self) -> Option<Found> {
        let (mut listed, unlisted) = self.listed_and_unlisted();
        let mut failures: Vec<Shown> = self
            .listed
            .into_iter()
            .map(|one| one.into_failure(&mut listed))
            .collect();
        failures.extend(unlisted.into_iter().map(Block::into_failure));
        (!failures.is_empty() || self.totals.is_some()).then(|| Found {
            failures,
            counted: self
                .totals
                .into_iter()
                .map(|totals| totals.counted)
                .collect(),
            ..Found::default()
        })
    }
}
