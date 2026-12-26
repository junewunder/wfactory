use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use failures::{SoFar, WhatFailed};
use jiff::SignedDuration;

use crate::Error;
use crate::clock::{Clock, Stopwatch};
use crate::what_failed::{in_short, shown_then_tail};

const GOES_ON: &str = "It already shows a failure. The run goes on and has no verdict yet: a call that keeps waiting for it is not answered early again, whatever else fails.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnswersAt {
    TheEnd,
    TheFirstFailure,
}

struct Settled {
    quiet_for: SignedDuration,
    or_after: SignedDuration,
}

const AFTER_A_WHOLE_FAILURE: Settled = Settled {
    quiet_for: SignedDuration::from_secs(2),
    or_after: SignedDuration::from_secs(5),
};
const WHILE_A_FAILURE_IS_PRINTED: Settled = Settled {
    quiet_for: SignedDuration::from_secs(10),
    or_after: SignedDuration::from_secs(30),
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EarlyFailure {
    LooksFor(Box<Look>),
    Told,
}

#[derive(Clone)]
pub(crate) struct Look {
    read_to: u64,
    line_begun: Vec<u8>,
    so_far: SoFar,
    grew: Stopwatch,
    found: Option<Stopwatch>,
}

impl PartialEq for Look {
    fn eq(&self, other: &Look) -> bool {
        (self.read_to, self.grew, self.found) == (other.read_to, other.grew, other.found)
    }
}

impl Eq for Look {}

impl std::fmt::Debug for Look {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Look")
            .field("read_to", &self.read_to)
            .field("grew", &self.grew)
            .field("found", &self.found)
            .finish_non_exhaustive()
    }
}

impl EarlyFailure {
    pub(crate) fn start(clock: &dyn Clock) -> EarlyFailure {
        EarlyFailure::LooksFor(Box::new(Look::start(clock)))
    }

    pub(crate) fn find_to_tell(
        &mut self,
        output: &Path,
        clock: &dyn Clock,
        answers_anyway: bool,
    ) -> Result<Option<String>, Error> {
        let EarlyFailure::LooksFor(look) = self else {
            return Ok(None);
        };
        look.read_what_is_new(output, clock)
            .map_err(|source| Error::Io {
                what: "read",
                path: output.to_path_buf(),
                source,
            })?;
        let told = look
            .settled(clock, answers_anyway)
            .and_then(|failed| in_short(&failed, &[]));
        if told.is_some() {
            *self = EarlyFailure::Told;
        }
        Ok(told)
    }
}

impl Look {
    fn start(clock: &dyn Clock) -> Look {
        Look {
            read_to: 0,
            line_begun: Vec::new(),
            so_far: SoFar::default(),
            grew: Stopwatch::start(clock),
            found: None,
        }
    }

    fn read_what_is_new(&mut self, output: &Path, clock: &dyn Clock) -> std::io::Result<()> {
        let mut file = match File::open(output) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let length = file.metadata()?.len();
        if length < self.read_to {
            *self = Look::start(clock);
        }
        if length == self.read_to {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.read_to))?;
        let mut new = BufReader::new(file.take(length - self.read_to));
        let mut has_new_lines = false;
        loop {
            let read = new.read_until(b'\n', &mut self.line_begun)?;
            if read == 0 {
                break;
            }
            self.read_to += read as u64;
            self.grew = Stopwatch::start(clock);
            if self.line_begun.pop_if(|last| *last == b'\n').is_some() {
                self.so_far.line(&self.line_begun);
                self.line_begun.clear();
                has_new_lines = true;
            }
        }
        if has_new_lines && self.found.is_none() && self.so_far.what_failed().is_some() {
            self.found = Some(Stopwatch::start(clock));
        }
        Ok(())
    }

    fn settled(&self, clock: &dyn Clock, answers_anyway: bool) -> Option<WhatFailed> {
        let found = self.found?;
        let is_whole = !self.so_far.may_say_more_of_a_failure();
        let settled = match is_whole {
            true => AFTER_A_WHOLE_FAILURE,
            false => WHILE_A_FAILURE_IS_PRINTED,
        };
        let is_settled = self.grew.elapsed(clock) >= settled.quiet_for
            || found.elapsed(clock) >= settled.or_after;
        (is_settled || (answers_anyway && is_whole))
            .then(|| self.so_far.what_failed())
            .flatten()
    }
}

pub(crate) fn output_so_far(failed: Option<&str>, output_tail: &str) -> String {
    match failed {
        Some(failed) => format!("{GOES_ON}\n{}", shown_then_tail(Some(failed), output_tail)),
        None => format!("Its output so far ends:\n{output_tail}"),
    }
}
