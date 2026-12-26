use std::ops::RangeInclusive;

use crate::{Format, Found};

pub trait Run: Clone + Default + Send + Sync + 'static {
    const PRINTS_ALL_BETWEEN_ITS_ENDS: bool;

    fn begun_by(line: &str) -> Option<Self>;

    fn ends_with(&mut self, number: usize, line: &str) -> bool;

    fn is_reading_a_failure(&self) -> bool;

    fn found(self) -> Option<Found>;
}

#[derive(Clone)]
struct Open<R> {
    first_line: usize,
    beginning_was_seen: bool,
    run: R,
    ended_inside: Vec<Ended<R>>,
}

#[derive(Clone)]
struct Ended<R> {
    on: RangeInclusive<usize>,
    prints_all: bool,
    run: R,
    quoted: Vec<RangeInclusive<usize>>,
}

#[derive(Clone)]
pub struct Runs<R> {
    open: Vec<Open<R>>,
    ended: Vec<Ended<R>>,
}

impl<R> Default for Runs<R> {
    fn default() -> Self {
        Runs {
            open: Vec::new(),
            ended: Vec::new(),
        }
    }
}

impl<R: Run> Open<R> {
    fn at(first_line: usize, begun: Option<R>) -> Open<R> {
        Open {
            first_line,
            beginning_was_seen: begun.is_some(),
            run: begun.unwrap_or_default(),
            ended_inside: Vec::new(),
        }
    }

    fn ended(self, last_line: usize) -> Ended<R> {
        Ended {
            on: self.first_line..=last_line,
            prints_all: self.beginning_was_seen && R::PRINTS_ALL_BETWEEN_ITS_ENDS,
            run: self.run,
            quoted: self.ended_inside.into_iter().map(|run| run.on).collect(),
        }
    }
}

impl<R: Run> Runs<R> {
    fn end_the_last(&mut self, number: usize) {
        let Some(run) = self.open.pop() else {
            return;
        };
        let ended = run.ended(number);
        match self.open.last_mut() {
            Some(outer) => outer.ended_inside.push(ended),
            None => self.ended.push(ended),
        }
    }
}

impl<R: Run> Format for Runs<R> {
    fn line(&mut self, number: usize, line: &str) {
        let begun = R::begun_by(line);
        if begun.is_some() {
            if self.open.last().is_some_and(|run| !run.beginning_was_seen) {
                self.end_the_last(number);
            }
            self.open.push(Open::at(number, begun));
            return;
        }
        if self.open.is_empty() {
            self.open.push(Open::at(number, None));
        }
        if let Some(last) = self.open.last_mut()
            && last.run.ends_with(number, line)
        {
            self.end_the_last(number);
        }
    }

    fn is_reading_a_failure(&self) -> bool {
        self.open.iter().any(|open| open.run.is_reading_a_failure())
    }

    fn found_if_recognised(self: Box<Self>) -> Option<Found> {
        let mut all: Option<Found> = None;
        let mut add = |found: Option<Found>| {
            if let Some(found) = found {
                let all = all.get_or_insert_default();
                all.failures.extend(found.failures);
                all.counted.extend(found.counted);
                all.printed_by_passing_tests
                    .extend(found.printed_by_passing_tests);
            }
        };
        let mut ended = self.ended;
        for open in self.open {
            add(open.run.found());
            ended.extend(open.ended_inside);
        }
        for run in ended {
            let mut printed = run.quoted;
            printed.extend(run.prints_all.then_some(run.on));
            add(run.run.found().map(|mut found| {
                found.printed_by_passing_tests.extend(printed);
                found
            }));
        }
        all
    }
}
