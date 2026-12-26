use crate::excerpt::Excerpt;
use crate::{Failure, Format, Found, Place, Shown};

const WITHOUT_A_CODE: [&str; 3] = ["invalid-syntax: ", "SyntaxError: ", "unformatted: "];

#[derive(Clone, Default)]
pub struct Ruff {
    headline: Option<(usize, String)>,
    reading: Option<Reading>,
    failures: Vec<Shown>,
}

#[derive(Clone)]
struct Reading {
    first_line: usize,
    last_line: usize,
    name: String,
    at: Place,
    source: Excerpt,
}

fn is_a_code(word: &str) -> bool {
    let digits = word.trim_start_matches(|c: char| c.is_ascii_uppercase());
    digits.len() < word.len()
        && !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn finding(line: &str) -> Option<String> {
    let line = line.trim_end();
    if WITHOUT_A_CODE.iter().any(|kind| line.starts_with(kind)) {
        return Some(line.to_owned());
    }
    let (code, said) = line.split_once(' ')?;
    let said = said.strip_prefix("[*] ").unwrap_or(said);
    is_a_code(code).then(|| format!("{code} {said}"))
}

fn finding_after_its_place(line: &str) -> Option<(Place, String)> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    line.match_indices(": ").find_map(|(found, between)| {
        let at = Place::parse(&line[..found])?;
        Some((at, finding(&line[found + between.len()..])?))
    })
}

pub fn is_a_finding_of_ruff(line: &str) -> bool {
    finding_after_its_place(line).is_some()
}

fn is_drawn_source(line: &str) -> bool {
    line.trim_start()
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start()
        .starts_with('|')
}

impl Reading {
    fn begins(first_line: usize, last_line: usize, at: Place, name: String) -> Reading {
        Reading {
            first_line,
            last_line,
            name,
            at,
            source: Excerpt::default(),
        }
    }
}

impl Ruff {
    fn end_of_finding(&mut self) {
        let Some(read) = self.reading.take() else {
            return;
        };
        self.failures.push(Shown::of_a_build(
            read.first_line..=read.last_line,
            Failure {
                name: read.name,
                package: None,
                at: Some(read.at),
                message: read.source.into_lines(),
            },
        ));
    }
}

impl Format for Ruff {
    fn line(&mut self, number: usize, line: &str) {
        let headline = self.headline.take();
        if let Some(reading) = &mut self.reading
            && is_drawn_source(line)
        {
            reading.last_line = number;
            if line.trim() != "|" {
                reading.source.push(line);
            }
            return;
        }
        self.end_of_finding();
        if let Some((first_line, name)) = headline
            && let Some(at) = line
                .trim_start()
                .strip_prefix("--> ")
                .and_then(Place::parse)
        {
            self.reading = Some(Reading::begins(first_line, number, at, name));
        } else if let Some((at, name)) = finding_after_its_place(line) {
            self.reading = Some(Reading::begins(number, number, at, name));
        } else {
            self.headline = finding(line).map(|name| (number, name));
        }
    }

    fn is_reading_a_failure(&self) -> bool {
        self.reading.is_some()
    }

    fn found_if_recognised(mut self: Box<Self>) -> Option<Found> {
        self.end_of_finding();
        (!self.failures.is_empty()).then(|| Found {
            failures: self.failures,
            ..Found::default()
        })
    }
}
