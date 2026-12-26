use crate::{Failure, Format, Found, Place, Shown};

#[derive(Clone, Default)]
pub struct Eslint {
    file: Option<String>,
    failures: Vec<Shown>,
}

fn named(message: &str, rule: Option<&str>) -> String {
    let message = message.trim();
    let message = message.strip_suffix('.').unwrap_or(message);
    rule.map_or_else(
        || message.to_owned(),
        |rule| format!("{message} ({})", rule.trim()),
    )
}

fn row(line: &str) -> Option<(u32, String)> {
    let (at, problem) = line.strip_prefix("  ")?.trim_start().split_once(' ')?;
    let (row, column) = at.split_once(':')?;
    column.parse::<u32>().ok()?;
    let said = problem.trim().strip_prefix("error  ")?;
    let name = match said.rsplit_once("  ") {
        Some((message, rule)) => named(message, Some(rule)),
        None => named(said, None),
    };
    Some((row.parse().ok()?, name))
}

fn compact(line: &str) -> Option<(Place, String)> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let (at, said) = line.split_once(", Error - ")?;
    let (at, column) = at.rsplit_once(", col ")?;
    column.parse::<u32>().ok()?;
    let (file, row) = at.rsplit_once(": line ")?;
    let place = Place {
        file: file.to_owned(),
        line: row.parse().ok()?,
    };
    let ruled = said
        .trim_end()
        .strip_suffix(')')
        .and_then(|said| said.rsplit_once(" ("))
        .filter(|(_, rule)| !rule.contains(' '));
    let name = match ruled {
        Some((message, rule)) => named(message, Some(rule)),
        None => named(said, None),
    };
    Some((place, name))
}

impl Eslint {
    fn error(&mut self, number: usize, at: Place, name: String) {
        self.failures.push(Shown::of_a_build(
            number..=number,
            Failure {
                name,
                package: None,
                at: Some(at),
                message: Vec::new(),
            },
        ));
    }
}

impl Format for Eslint {
    fn line(&mut self, number: usize, line: &str) {
        if let Some((at, name)) = compact(line) {
            self.error(number, at, name);
        } else if let Some(file) = &self.file
            && let Some((row, name)) = row(line)
        {
            let at = Place {
                file: file.clone(),
                line: row,
            };
            self.error(number, at, name);
        } else if line.trim().is_empty() {
            self.file = None;
        } else if !line.starts_with(char::is_whitespace) {
            self.file = Some(line.trim_end().to_owned());
        }
    }

    fn is_reading_a_failure(&self) -> bool {
        false
    }

    fn found_if_recognised(self: Box<Self>) -> Option<Found> {
        (!self.failures.is_empty()).then(|| Found {
            failures: self.failures,
            ..Found::default()
        })
    }
}
