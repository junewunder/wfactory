use crate::{Failure, Found, Shown};

const ERROR: &str = "##[error]";
const SAYS_ONLY_HOW_IT_ENDED: [(&str, &str); 4] = [
    ("Process completed with exit code ", ""),
    ("The operation was canceled", ""),
    ("The process '", " failed with exit code "),
    ("The action '", " has timed out after "),
];

#[derive(Clone, Default)]
pub struct Annotations(Vec<Shown>);

impl Annotations {
    pub fn taken_off<'l>(&mut self, number: usize, line: &'l str) -> &'l str {
        let Some(said) = line.strip_prefix(ERROR) else {
            return line;
        };
        let name = said.trim();
        if name.is_empty() || says_only_how_it_ended(name) {
            return said;
        }
        let on = number..=number;
        match self.0.iter_mut().find(|known| known.failure.name == name) {
            Some(known) => known.on.push(on),
            None => self.0.push(Shown::of_a_build(
                on,
                Failure {
                    name: name.to_owned(),
                    package: None,
                    at: None,
                    message: Vec::new(),
                },
            )),
        }
        said
    }

    pub fn found_if_any(self) -> Option<Found> {
        (!self.0.is_empty()).then(|| Found {
            failures: self.0,
            ..Found::default()
        })
    }
}

fn says_only_how_it_ended(said: &str) -> bool {
    SAYS_ONLY_HOW_IT_ENDED
        .iter()
        .any(|(begins, then)| said.starts_with(begins) && said.contains(then))
}
