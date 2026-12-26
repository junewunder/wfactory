use crate::annotations::Annotations;
use crate::packages::Packages;
use crate::{Format, Together, WhatFailed, Whole, clean, formats, found_in};

#[derive(Clone)]
pub struct Reader {
    unprefixed: Vec<Box<dyn Format>>,
    packages: Packages,
    of_packages: Vec<Vec<Box<dyn Format>>>,
    annotations: Option<Annotations>,
    lines: usize,
}

impl Default for Reader {
    fn default() -> Self {
        Reader {
            unprefixed: formats(),
            packages: Packages::default(),
            of_packages: Vec::new(),
            annotations: None,
            lines: 0,
        }
    }
}

impl Reader {
    pub fn of_an_actions_log() -> Reader {
        Reader {
            annotations: Some(Annotations::default()),
            ..Reader::default()
        }
    }

    pub fn message(&mut self, message: &str) {
        for raw in message.split('\n') {
            self.raw_line(raw.as_bytes(), |_| {});
        }
        if let Some(annotations) = &mut self.annotations {
            annotations.message_ends();
        }
    }

    pub fn raw_line(&mut self, raw: &[u8], mut sees: impl FnMut(&str)) {
        for line in clean::lines_in(raw) {
            sees(&line);
            let line = match &mut self.annotations {
                Some(annotations) => annotations.taken_off(self.lines, &line),
                None => line.as_str(),
            };
            let (formats, line) = match self.packages.split(line) {
                Some((package, line)) => {
                    if package == self.of_packages.len() {
                        self.of_packages.push(formats());
                    }
                    (&mut self.of_packages[package], line)
                }
                None => (&mut self.unprefixed, line),
            };
            for format in formats {
                format.line(self.lines, line);
            }
            self.lines += 1;
        }
    }

    fn is_reading_a_failure(&self) -> bool {
        self.of_packages
            .iter()
            .flatten()
            .chain(&self.unprefixed)
            .any(|format| format.is_reading_a_failure())
    }

    pub fn into_whole(self) -> Option<Whole> {
        let mut all = Together::default();
        let printed_by_all = all.add(None, found_in(self.unprefixed), &[]);
        let mut printed = printed_by_all.clone();
        for (package, formats) in self.packages.names().zip(self.of_packages) {
            printed.extend(all.add(Some(&package), found_in(formats), &printed_by_all));
        }
        if let Some(annotated) = self.annotations.and_then(Annotations::found_if_any) {
            all.add(None, vec![annotated], &printed);
        }
        all.into_whole()
    }
}

#[derive(Clone, Default)]
pub struct SoFar(Reader);

impl SoFar {
    pub fn line(&mut self, raw: &[u8]) {
        self.0.raw_line(raw, |_| {});
    }

    pub fn what_failed(&self) -> Option<WhatFailed> {
        let read = self.0.clone().into_whole()?.what_failed;
        (!read.failures.is_empty()).then(|| WhatFailed {
            started_and_not_finished: Vec::new(),
            ..read
        })
    }

    pub fn may_say_more_of_a_failure(&self) -> bool {
        self.0.is_reading_a_failure()
    }
}
