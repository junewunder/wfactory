use crate::excerpt::Excerpt;
use crate::{Failure, Found, Shown};

const ERROR: &str = "##[error]";
const NAME_OF_AN_ERROR_OBJECT: &str = "Error: ";
const SAYS_ONLY_HOW_IT_ENDED: [(&str, &str); 4] = [
    ("Process completed with exit code ", ""),
    ("The operation was canceled", ""),
    ("The process '", " failed with exit code "),
    ("The action '", " has timed out after "),
];

#[derive(Clone, Default)]
pub struct Annotations {
    read: Vec<Shown>,
    reading: Option<Annotation>,
}

#[derive(Clone)]
struct Annotation {
    on: usize,
    name: String,
    message: Excerpt,
}

impl Annotations {
    pub fn message_ends(&mut self) {
        let Some(Annotation { on, name, message }) = self.reading.take() else {
            return;
        };
        let on = on..=on;
        let failure = Failure {
            name,
            package: None,
            at: None,
            message: message.into_lines(),
        };
        match self.read.iter_mut().find(|known| known.failure == failure) {
            Some(known) => known.on.push(on),
            None => self.read.push(Shown::of_a_build(on, failure)),
        }
    }

    pub fn taken_off<'l>(&mut self, number: usize, line: &'l str) -> &'l str {
        let Some(said) = line.strip_prefix(ERROR) else {
            if let Some(reading) = &mut self.reading {
                reading.message.push(line);
            }
            return line;
        };
        self.message_ends();
        let name = said.trim();
        if !name.is_empty() && !says_only_how_it_ended(name) {
            self.reading = Some(Annotation {
                on: number,
                name: name.to_owned(),
                message: Excerpt::default(),
            });
        }
        said
    }

    pub fn found_if_any(mut self) -> Option<Found> {
        self.message_ends();
        (!self.read.is_empty()).then(|| Found {
            failures: self.read,
            ..Found::default()
        })
    }
}

fn says_only_how_it_ended(said: &str) -> bool {
    let said = said.strip_prefix(NAME_OF_AN_ERROR_OBJECT).unwrap_or(said);
    SAYS_ONLY_HOW_IT_ENDED
        .iter()
        .any(|(begins, then)| said.starts_with(begins) && said.contains(then))
}
