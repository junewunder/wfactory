use crate::packages::Packages;
use crate::{Format, Together, WhatFailed, Whole, clean, formats, found_in};

#[derive(Clone)]
pub struct Reader {
    unprefixed: Vec<Box<dyn Format>>,
    packages: Packages,
    of_packages: Vec<Vec<Box<dyn Format>>>,
    lines: usize,
}

impl Default for Reader {
    fn default() -> Self {
        Reader {
            unprefixed: formats(),
            packages: Packages::default(),
            of_packages: Vec::new(),
            lines: 0,
        }
    }
}

impl Reader {
    pub fn raw_line(&mut self, raw: &[u8], mut sees: impl FnMut(&str)) {
        for line in clean::lines_in(raw) {
            sees(&line);
            let (formats, line) = match self.packages.split(&line) {
                Some((package, line)) => {
                    if package == self.of_packages.len() {
                        self.of_packages.push(formats());
                    }
                    (&mut self.of_packages[package], line)
                }
                None => (&mut self.unprefixed, line.as_str()),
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
        for (package, formats) in self.packages.names().zip(self.of_packages) {
            all.add(Some(&package), found_in(formats), &printed_by_all);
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
