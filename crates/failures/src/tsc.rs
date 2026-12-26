use crate::excerpt::Excerpt;
use crate::{Failure, Format, Found, Place, Shown};

#[derive(Clone, Default)]
pub struct Tsc {
    reading: Option<Reading>,
    failures: Vec<Shown>,
}

#[derive(Clone)]
struct Reading {
    first_line: usize,
    last_line: usize,
    name: String,
    at: Option<Place>,
    explanation: Excerpt,
}

fn place_in_brackets(at: &str) -> Option<Place> {
    let (file, place) = at.strip_suffix(')')?.rsplit_once('(')?;
    let (line, column) = place.split_once(',')?;
    column.parse::<u32>().ok()?;
    Some(Place {
        file: file.to_owned(),
        line: line.parse().ok()?,
    })
}

fn is_coded(error: &str) -> bool {
    error
        .strip_prefix("error TS")
        .and_then(|coded| coded.split_once(": "))
        .is_some_and(|(code, _)| code.parse::<u32>().is_ok())
}

fn error_on(line: &str) -> Option<(Option<Place>, &str)> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    if is_coded(line) {
        return Some((None, line));
    }
    let after = |between: &str| {
        let begins = line.find(&format!("{between}error TS"))?;
        let error = &line[begins + between.len()..];
        is_coded(error).then_some((&line[..begins], error))
    };
    if let Some((at, error)) = after(": ") {
        return Some((Some(place_in_brackets(at)?), error));
    }
    let (at, error) = after(" - ")?;
    Some((Some(Place::parse(at)?), error))
}

impl Tsc {
    fn end_of_error(&mut self) {
        let Some(read) = self.reading.take() else {
            return;
        };
        self.failures.push(Shown::of_a_build(
            read.first_line..=read.last_line,
            Failure {
                name: read.name,
                package: None,
                at: read.at,
                message: read.explanation.into_lines(),
            },
        ));
    }
}

impl Format for Tsc {
    fn line(&mut self, number: usize, line: &str) {
        if let Some((at, error)) = error_on(line) {
            self.end_of_error();
            self.reading = Some(Reading {
                first_line: number,
                last_line: number,
                name: error.trim_end().to_owned(),
                at,
                explanation: Excerpt::default(),
            });
        } else if let Some(reading) = &mut self.reading
            && line.starts_with("  ")
        {
            reading.last_line = number;
            reading.explanation.push(line);
        } else {
            self.end_of_error();
        }
    }

    fn is_reading_a_failure(&self) -> bool {
        self.reading.is_some()
    }

    fn found_if_recognised(mut self: Box<Self>) -> Option<Found> {
        self.end_of_error();
        (!self.failures.is_empty()).then(|| Found {
            failures: self.failures,
            ..Found::default()
        })
    }
}
