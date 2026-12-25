mod cargo_test;
mod clean;
mod excerpt;
mod rustc;

use std::io::BufRead;
use std::ops::RangeInclusive;

pub use crate::clean::lines_in;
pub use crate::excerpt::{MESSAGE_LINE_CHARS, MESSAGE_LINES};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub file: String,
    pub line: u32,
}

impl Place {
    fn parse(at: &str) -> Option<Place> {
        let mut from_the_end = at.trim().trim_end_matches(':').rsplitn(3, ':');
        let _column: u32 = from_the_end.next()?.parse().ok()?;
        let line = from_the_end.next()?.parse().ok()?;
        let file = from_the_end.next().filter(|file| !file.is_empty())?;
        Some(Place {
            file: file.to_owned(),
            line,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Failure {
    pub name: String,
    pub at: Option<Place>,
    pub message: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WhatFailed {
    pub failures: Vec<Failure>,
    pub started_and_not_finished: Vec<String>,
    pub tests_ran: Option<u64>,
}

struct Shown {
    on: Vec<RangeInclusive<usize>>,
    failure: Failure,
}

#[derive(Default)]
struct Found {
    failures: Vec<Shown>,
    printed_by_passing_tests: Vec<RangeInclusive<usize>>,
    started_and_not_finished: Vec<String>,
    tests_ran: Option<u64>,
}

trait Format {
    fn line(&mut self, number: usize, line: &str);

    fn found_if_recognised(self: Box<Self>) -> Option<Found>;
}

fn formats() -> Vec<Box<dyn Format>> {
    vec![
        Box::new(cargo_test::CargoTest::default()),
        Box::new(rustc::Rustc::default()),
    ]
}

pub fn read(output: impl BufRead) -> std::io::Result<Option<WhatFailed>> {
    let mut formats = formats();
    let mut number = 0;
    for raw in output.split(b'\n') {
        for line in clean::lines_in(&raw?) {
            for format in &mut formats {
                format.line(number, &line);
            }
            number += 1;
        }
    }
    let found: Vec<Found> = formats
        .into_iter()
        .filter_map(Format::found_if_recognised)
        .collect();
    Ok((!found.is_empty()).then(|| together(found)))
}

pub fn first_error(output: impl BufRead) -> std::io::Result<Option<String>> {
    for raw in output.split(b'\n') {
        for line in clean::lines_in(&raw?) {
            let lower = line.to_lowercase();
            if lower.contains("error:") || lower.contains("error[") {
                return Ok(Some(line.trim().to_owned()));
            }
        }
    }
    Ok(None)
}

fn together(found: Vec<Found>) -> WhatFailed {
    let mut shown: Vec<Shown> = Vec::new();
    let mut printed_by_passing_tests: Vec<RangeInclusive<usize>> = Vec::new();
    let mut all = WhatFailed::default();
    for format in found {
        let printed_by_a_test = |on: &RangeInclusive<usize>| {
            shown
                .iter()
                .flat_map(|outer| &outer.on)
                .chain(&printed_by_passing_tests)
                .any(|outer| outer.contains(on.start()) && outer.contains(on.end()))
        };
        let of_its_own: Vec<Shown> = format
            .failures
            .into_iter()
            .filter_map(|mut inner| {
                inner.on.retain(|on| !printed_by_a_test(on));
                (!inner.on.is_empty()).then_some(inner)
            })
            .collect();
        shown.extend(of_its_own);
        printed_by_passing_tests.extend(format.printed_by_passing_tests);
        all.started_and_not_finished
            .extend(format.started_and_not_finished);
        if let Some(ran) = format.tests_ran {
            *all.tests_ran.get_or_insert(0) += ran;
        }
    }
    shown.sort_by_key(|shown| shown.on.first().map(|on| *on.start()));
    all.failures = shown.into_iter().map(|shown| shown.failure).collect();
    all
}
