use crate::excerpt::Excerpt;
use crate::frames::where_a_test_failed;
use crate::{Counted, Failure, Format, Found, Place, Shown};

const LIST_OF_FAILURES_AGAIN: &str = "Summary of all failing tests";
const INDENT_OF_A_MESSAGE: &str = "    ";

#[derive(Clone, Default)]
pub struct Jest {
    file: Option<TestFile>,
    block: Option<Block>,
    failures: Vec<Shown>,
    of_this_run: usize,
    lists_them_again: bool,
    counted_suites: bool,
    counted: Vec<Counted>,
}

#[derive(Clone)]
struct TestFile {
    path: String,
    project: Option<String>,
}

#[derive(Clone)]
struct Block {
    file: TestFile,
    test: String,
    first_line: usize,
    last_line: usize,
    message: Excerpt,
    message_ended: bool,
    frames: Vec<Place>,
}

impl TestFile {
    fn after_fail(line: &str) -> Option<TestFile> {
        let named = line.strip_prefix("FAIL ")?.trim();
        let named = named
            .strip_suffix(" s)")
            .and_then(|timed| timed.rsplit_once(" ("))
            .map_or(named, |(named, _)| named);
        let labelled = named
            .split_once(' ')
            .filter(|(label, _)| !label.contains(['/', '.']));
        let (project, path) =
            labelled.map_or((None, named), |(label, path)| (Some(label), path.trim()));
        Some(TestFile {
            path: path.strip_prefix("./").unwrap_or(path).to_owned(),
            project: project.map(str::to_owned),
        })
    }
}

fn is_drawn_source(line: &str) -> bool {
    let line = line.trim_start();
    let numbered = line.strip_prefix("> ").unwrap_or(line);
    numbered
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start()
        .starts_with('|')
        && (numbered.starts_with('|') || numbered.starts_with(|c: char| c.is_ascii_digit()))
}

fn frame(line: &str) -> Option<Place> {
    let at = line.trim().strip_prefix("at ")?;
    let place = at
        .strip_suffix(')')
        .and_then(|called| called.rsplit_once('('))
        .map_or(at, |(_, place)| place);
    Place::parse(place)
}

impl Block {
    fn goes_on(&mut self, number: usize, line: &str) {
        self.last_line = number;
        if let Some(place) = frame(line) {
            self.message_ended = true;
            self.frames.push(place);
        } else if is_drawn_source(line) {
            self.message_ended = true;
        } else if !self.message_ended {
            self.message
                .push(line.strip_prefix(INDENT_OF_A_MESSAGE).unwrap_or(line));
        }
    }

    fn into_failure(self) -> Shown {
        let failure = Failure {
            name: format!("{} › {}", self.file.path, self.test),
            package: self.file.project,
            at: where_a_test_failed(Some(&self.file.path), &self.frames),
            message: self.message.into_lines(),
        };
        Shown::of_a_test(
            self.first_line..=self.last_line,
            Some(self.file.path),
            failure,
        )
    }
}

impl Jest {
    fn end_of_block(&mut self) {
        let Some(read) = self.block.take().map(Block::into_failure) else {
            return;
        };
        let known = self.failures[self.of_this_run..]
            .iter_mut()
            .find(|known| self.lists_them_again && known.failure == read.failure);
        match known {
            Some(known) => known.on.extend(read.on),
            None => self.failures.push(read),
        }
    }

    fn at_the_margin(&mut self, number: usize, line: &str) {
        self.end_of_block();
        self.file = TestFile::after_fail(line);
        if line.trim_end() == LIST_OF_FAILURES_AGAIN {
            self.lists_them_again = true;
        } else if line.starts_with("Test Suites: ") {
            self.counted_suites = true;
        } else if self.counted_suites
            && let Some(counts) = line.strip_prefix("Tests: ")
        {
            self.counted.push(Counted::from_words(
                number,
                counts.trim().split(", "),
                &["passed", "failed"],
                &["skipped", "todo"],
            ));
            self.counted_suites = false;
            self.lists_them_again = false;
            self.of_this_run = self.failures.len();
        }
    }
}

impl Format for Jest {
    fn line(&mut self, number: usize, line: &str) {
        if line.starts_with(|c: char| !c.is_whitespace()) {
            self.at_the_margin(number, line);
        } else if let Some(file) = &self.file
            && let Some(test) = line.strip_prefix("  ● ")
        {
            let file = file.clone();
            self.end_of_block();
            self.block = (test.trim_end() != "Console").then(|| Block {
                file,
                test: test.trim_end().to_owned(),
                first_line: number,
                last_line: number,
                message: Excerpt::default(),
                message_ended: false,
                frames: Vec::new(),
            });
        } else if let Some(block) = &mut self.block {
            block.goes_on(number, line);
        }
    }

    fn is_reading_a_failure(&self) -> bool {
        self.block.is_some()
    }

    fn found_if_recognised(mut self: Box<Self>) -> Option<Found> {
        self.end_of_block();
        (!self.failures.is_empty() || !self.counted.is_empty()).then(|| Found {
            failures: self.failures,
            counted: self.counted,
            ..Found::default()
        })
    }
}
