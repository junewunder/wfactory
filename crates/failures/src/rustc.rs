use std::collections::HashMap;
use std::collections::hash_map::Entry;

use crate::excerpt::Excerpt;
use crate::ruff::is_a_finding_of_ruff;
use crate::{Failure, Format, Found, Place, Shown};

#[derive(Clone, Default)]
pub struct Rustc {
    reading: Option<Diagnostic>,
    failures: Vec<Shown>,
    seen: HashMap<Failure, usize>,
}

#[derive(Clone)]
struct Diagnostic {
    first_line: usize,
    last_line: usize,
    headline: String,
    drawn_as_rustc_draws: bool,
    at: Option<Place>,
    message: Excerpt,
}

impl Diagnostic {
    fn begins(number: usize, line: &str) -> Option<Diagnostic> {
        let coded = has_an_error_code(line);
        (coded || line.starts_with("error: ")).then(|| Diagnostic {
            first_line: number,
            last_line: number,
            headline: line.trim_end().to_owned(),
            drawn_as_rustc_draws: coded,
            at: None,
            message: Excerpt::default(),
        })
    }

    fn goes_on(&mut self, number: usize, line: &str) {
        self.last_line = number;
        let drawn = line.trim();
        if let Some(at) = drawn.strip_prefix("--> ") {
            self.drawn_as_rustc_draws = true;
            self.at = self.at.take().or_else(|| Place::parse(at));
        } else if drawn == "|" {
            self.drawn_as_rustc_draws = true;
        } else {
            self.message.push(line);
        }
    }
}

fn has_an_error_code(line: &str) -> bool {
    line.strip_prefix("error[E")
        .and_then(|coded| coded.split_once("]: "))
        .is_some_and(|(digits, _)| {
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        })
}

impl Rustc {
    fn end_of_diagnostic(&mut self) {
        let Some(read) = self.reading.take().filter(|read| read.drawn_as_rustc_draws) else {
            return;
        };
        let failure = Failure {
            name: read.headline,
            package: None,
            at: read.at,
            message: read.message.into_lines(),
        };
        let on = read.first_line..=read.last_line;
        match self.seen.entry(failure) {
            Entry::Occupied(known) => self.failures[*known.get()].on.push(on),
            Entry::Vacant(new) => {
                self.failures.push(Shown::of_a_build(on, new.key().clone()));
                new.insert(self.failures.len() - 1);
            }
        }
    }
}

impl Format for Rustc {
    fn line(&mut self, number: usize, line: &str) {
        if let Some(begun) = Diagnostic::begins(number, line) {
            self.end_of_diagnostic();
            self.reading = Some(begun);
        } else if line.trim().is_empty()
            || line.starts_with("warning")
            || is_a_finding_of_ruff(line)
        {
            self.end_of_diagnostic();
        } else if let Some(reading) = &mut self.reading {
            reading.goes_on(number, line);
        }
    }

    fn is_reading_a_failure(&self) -> bool {
        self.reading
            .as_ref()
            .is_some_and(|read| read.drawn_as_rustc_draws)
    }

    fn found_if_recognised(mut self: Box<Self>) -> Option<Found> {
        self.end_of_diagnostic();
        (!self.failures.is_empty()).then(|| Found {
            failures: self.failures,
            ..Found::default()
        })
    }
}
