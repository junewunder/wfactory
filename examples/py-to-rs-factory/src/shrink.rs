use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bench::{
    Bench, Difference, GAVE_NO_ANSWER, Original, PROGRAM, Side, Silence, folder_in,
};
use crate::draw::{Kind, Plain};
use crate::exchange::{Exchanged, read_input, written_input};
use crate::rulings::Rulings;

const PORT_FOLDER: &str = "shrinks";
const LARGEST_WITH_EVERY_WHOLE_BELOW: f64 = 9_007_199_254_740_992.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchEnd {
    NothingSmallerDiffers,
    OwnerRuledOnIt,
    AtTheLimit,
    GaveUp { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shrunk {
    pub input: String,
    pub original: String,
    pub port: String,
    pub is_smaller: bool,
    pub tries: usize,
    pub end: SearchEnd,
}

pub struct Shrinker<'a> {
    takes: Vec<Kind>,
    rulings: &'a Rulings,
    sides: Sides<'a>,
}

impl Bench {
    pub fn shrinker<'a>(
        &'a self,
        original: Original<'a>,
        port: &Path,
        takes: Vec<Kind>,
        rulings: &'a Rulings,
    ) -> Result<Shrinker<'a>, String> {
        let scratch = self.scratch()?;
        let program = folder_in(scratch.path(), PORT_FOLDER)?;
        let code = std::fs::read(port).map_err(|error| format!("{}: {error}", port.display()))?;
        if let Some(output) = self.build(&program, original.function, takes.len(), &code)? {
            return Err(format!("the port did not build again: {output}"));
        }
        Ok(Shrinker {
            takes,
            rulings,
            sides: Sides {
                bench: self,
                original,
                program,
                scratch,
                started: 0,
                first_run: None,
                later_run: None,
                port: None,
            },
        })
    }
}

impl Shrinker<'_> {
    pub fn shrink(&mut self, difference: &Difference, most_tries: usize) -> Shrunk {
        let mut search = Search {
            sides: &mut self.sides,
            rulings: self.rulings,
            fault: Fault {
                original: way_of(&difference.original),
                port: way_of(&difference.port),
            },
            input: read_input(&difference.input).unwrap_or_default(),
            found: None,
            tried: BTreeSet::new(),
            most_tries,
        };
        let end = if self.rulings.cover(&difference.input) {
            SearchEnd::OwnerRuledOnIt
        } else if difference.port.starts_with(GAVE_NO_ANSWER) {
            SearchEnd::GaveUp {
                why: String::from("a smaller input could take the port as long"),
            }
        } else {
            search.every_argument(&self.takes)
        };
        let tries = search.tried.len();
        let is_smaller = search.found.is_some();
        let Answers { original, port } = search.found.unwrap_or_else(|| Answers {
            original: difference.original.clone(),
            port: difference.port.clone(),
        });
        Shrunk {
            input: match is_smaller {
                true => written_input(&search.input),
                false => difference.input.clone(),
            },
            original,
            port,
            is_smaller,
            tries,
            end,
        }
    }
}

struct Answers {
    original: String,
    port: String,
}

struct Fault {
    original: String,
    port: String,
}

fn way_of(answer: &str) -> String {
    let until = |ends: &[char]| {
        let end = answer.find(ends).unwrap_or(answer.len());
        String::from(&answer[..end])
    };
    match answer.split(' ').next().unwrap_or_default() {
        "text" | "whole" | "real" | "truth" | "nothing" => until(&[' ']),
        "panics" => until(&[
            '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '"', '\'', '\\',
        ]),
        "ended" => until(&[')']),
        "cannot" => match answer.rsplit_once(" as ") {
            Some((_, taken_as)) => format!("cannot take as {taken_as}"),
            None => String::from(answer),
        },
        _ => String::from(answer),
    }
}

struct Sides<'a> {
    bench: &'a Bench,
    original: Original<'a>,
    program: PathBuf,
    scratch: tempfile::TempDir,
    started: usize,
    first_run: Option<Side>,
    later_run: Option<Side>,
    port: Option<Side>,
}

impl Sides<'_> {
    fn differing_like(&mut self, fault: &Fault, input: &str) -> Result<Option<Answers>, String> {
        let first = self.ask_the_original(0, input)?;
        let Some(original) = first.filter(|answer| way_of(answer) == fault.original) else {
            return Ok(None);
        };
        if self.ask_the_original(1, input)?.as_ref() != Some(&original) {
            return Ok(None);
        }
        let port = self.ask_the_port(input)?;
        let differs_alike = port != original && way_of(&port) == fault.port;
        Ok(differs_alike.then_some(Answers { original, port }))
    }

    fn ask_the_original(&mut self, run: u32, input: &str) -> Result<Option<String>, String> {
        let running = match run {
            0 => &mut self.first_run,
            _ => &mut self.later_run,
        };
        let mut side = match running.take() {
            Some(side) => side,
            None => {
                self.started += 1;
                let folder = folder_in(self.scratch.path(), &self.started.to_string())?;
                let mut side = self.bench.load_the_original(&folder, &self.original, run)?;
                side.answers_within(self.bench.answers_within)?;
                side
            }
        };
        match side.ask(input) {
            Ok(answer) => {
                *running = Some(side);
                Ok(Some(answer))
            }
            Err(Silence::Ended { .. }) => Ok(None),
            Err(silence) => Err(format!("the original {silence}, on the input {input}")),
        }
    }

    fn ask_the_port(&mut self, input: &str) -> Result<String, String> {
        let mut side = match self.port.take() {
            Some(side) => side,
            None => {
                let program = Command::new(self.program.join(PROGRAM));
                let mut side = Side::start(program, &self.program)?;
                side.answers_within(self.bench.answers_within)?;
                side
            }
        };
        match side.ask(input) {
            Ok(answer) => {
                self.port = Some(side);
                Ok(answer)
            }
            Err(ended @ Silence::Ended { .. }) => Ok(ended.to_string()),
            Err(silence) => Err(format!("the port {silence}, on the input {input}")),
        }
    }
}

struct Search<'s, 'a> {
    sides: &'s mut Sides<'a>,
    rulings: &'a Rulings,
    fault: Fault,
    input: Vec<Exchanged>,
    found: Option<Answers>,
    tried: BTreeSet<String>,
    most_tries: usize,
}

impl Search<'_, '_> {
    fn every_argument(&mut self, takes: &[Kind]) -> SearchEnd {
        loop {
            let mut shrank = false;
            for (at, kind) in takes.iter().enumerate().take(self.input.len()) {
                match self.argument(at, *kind) {
                    Ok(this_one) => shrank |= this_one,
                    Err(end) => return end,
                }
            }
            if !shrank {
                return SearchEnd::NothingSmallerDiffers;
            }
        }
    }

    fn argument(&mut self, at: usize, kind: Kind) -> Result<bool, SearchEnd> {
        let value = self.input[at].clone();
        if value == Exchanged::Nothing {
            return Ok(false);
        }
        if kind.or_nothing && self.still_differs(at, Exchanged::Nothing)? {
            return Ok(true);
        }
        match (kind.plain, value) {
            (Plain::Text, Exchanged::Text(text)) => self.text(at, text.chars().collect()),
            (Plain::Whole { first, last }, Exchanged::Whole(digits)) => {
                self.whole(at, &digits, i128::from(first), i128::from(last))
            }
            (Plain::Real, Exchanged::Real(real)) => self.real(at, real),
            (Plain::Truth, Exchanged::Truth(true)) => {
                self.still_differs(at, Exchanged::Truth(false))
            }
            _ => Ok(false),
        }
    }

    fn still_differs(&mut self, at: usize, value: Exchanged) -> Result<bool, SearchEnd> {
        let mut input = self.input.clone();
        input[at] = value;
        let written = written_input(&input);
        if self.tried.contains(&written) || self.rulings.cover(&written) {
            return Ok(false);
        }
        if self.tried.len() == self.most_tries {
            return Err(SearchEnd::AtTheLimit);
        }
        let answers = self.sides.differing_like(&self.fault, &written);
        self.tried.insert(written);
        let Some(answers) = answers.map_err(|why| SearchEnd::GaveUp { why })? else {
            return Ok(false);
        };
        self.input = input;
        self.found = Some(answers);
        Ok(true)
    }

    fn text(&mut self, at: usize, mut letters: Vec<char>) -> Result<bool, SearchEnd> {
        let mut shrank = false;
        let mut cut = letters.len();
        while cut > 0 {
            let mut from = 0;
            while from < letters.len() {
                let after = (from + cut).min(letters.len());
                let shorter = [&letters[..from], &letters[after..]].concat();
                if self.still_differs(at, Exchanged::Text(shorter.iter().collect()))? {
                    letters = shorter;
                    shrank = true;
                } else {
                    from = after;
                }
            }
            cut /= 2;
        }
        Ok(shrank)
    }

    fn whole(
        &mut self,
        at: usize,
        digits: &str,
        first: i128,
        last: i128,
    ) -> Result<bool, SearchEnd> {
        let written = |whole: i128| Exchanged::Whole(whole.to_string());
        let nearest_to_zero = 0.clamp(first, last);
        let Ok(given) = digits.parse::<i128>() else {
            return self.still_differs(at, written(nearest_to_zero));
        };
        let mut differs = given.clamp(first, last);
        let was_not_covered = differs != given;
        if was_not_covered && !self.still_differs(at, written(differs))? {
            return Ok(false);
        }
        if differs == nearest_to_zero {
            return Ok(was_not_covered);
        }
        if self.still_differs(at, written(nearest_to_zero))? {
            return Ok(true);
        }
        let mut shrank = was_not_covered;
        let mut does_not = nearest_to_zero;
        while differs.abs_diff(does_not) > 1 {
            let between = does_not + (differs - does_not) / 2;
            if self.still_differs(at, written(between))? {
                differs = between;
                shrank = true;
            } else {
                does_not = between;
            }
        }
        Ok(shrank)
    }

    fn real(&mut self, at: usize, mut real: f64) -> Result<bool, SearchEnd> {
        let mut shrank = false;
        'smaller: loop {
            for simpler in simpler_reals(real) {
                if self.still_differs(at, Exchanged::Real(simpler))? {
                    real = simpler;
                    shrank = true;
                    continue 'smaller;
                }
            }
            return Ok(shrank);
        }
    }
}

fn simpler_reals(real: f64) -> Vec<f64> {
    let size = |real: f64| (!real.is_finite(), format!("{real:?}").len(), real.abs());
    let mut simpler = vec![0.0, 1.0, real.abs()];
    if real.abs() < LARGEST_WITH_EVERY_WHOLE_BELOW {
        simpler.push((real / 10.0).trunc());
        simpler.extend([1.0, 10.0, 100.0, 1000.0].map(|scale| (real * scale).trunc() / scale));
    }
    simpler.retain(|simpler| size(*simpler) < size(real));
    simpler
}
