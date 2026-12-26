use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use anyhow::Context;
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Instructions,
    Guide,
    Guard,
    Check,
    Job,
    Tool,
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Kind::Instructions => "instructions",
            Kind::Guide => "guide",
            Kind::Guard => "guard",
            Kind::Check => "check",
            Kind::Job => "job",
            Kind::Tool => "tool",
        })
    }
}

pub struct Brought {
    pub path: String,
    pub words: Box<dyn Fn(&str) -> String>,
}

impl Brought {
    pub fn whole(path: String) -> Brought {
        Brought {
            path,
            words: Box::new(str::to_owned),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Brings {
    pub named_in: fn(path: &str, text: &str) -> Vec<Brought>,
    pub hops: usize,
}

#[derive(Clone, Copy)]
pub enum Holds {
    Globs(&'static [&'static str]),
    Where(fn(path: &str) -> bool),
}

#[derive(Clone, Copy)]
pub struct Part {
    pub kind: Kind,
    pub holds: Holds,
    pub takes_only: Option<fn(text: &str) -> String>,
    pub brings: Option<Brings>,
}

impl Part {
    pub const fn of(kind: Kind, globs: &'static [&'static str]) -> Part {
        Part {
            kind,
            holds: Holds::Globs(globs),
            takes_only: None,
            brings: None,
        }
    }

    pub const fn taking_only(self, words: fn(text: &str) -> String) -> Part {
        Part {
            takes_only: Some(words),
            ..self
        }
    }
}

fn imported_by(path: &str, text: &str) -> Vec<Brought> {
    instructions::imported_by(path, text)
        .into_iter()
        .map(Brought::whole)
        .collect()
}

pub const INSTRUCTION_FILES: Part = Part {
    kind: Kind::Instructions,
    holds: Holds::Where(instructions::is_read_by_an_app),
    takes_only: None,
    brings: Some(Brings {
        named_in: imported_by,
        hops: instructions::IMPORT_HOPS,
    }),
};

enum Matches {
    Globs(GlobSet),
    Where(fn(&str) -> bool),
}

type NamedIn = HashMap<(Kind, String, String), Rc<[Brought]>>;

pub struct Parts {
    listed: Vec<(Matches, Part)>,
    found: RefCell<HashMap<String, Option<usize>>>,
    named_in: RefCell<NamedIn>,
}

fn glob(written: &str) -> anyhow::Result<Glob> {
    GlobBuilder::new(written)
        .literal_separator(true)
        .build()
        .with_context(|| format!("the factory's facts::Keeping::HARNESS has {written:?}, which is no glob: write one such as guards/**"))
}

impl Parts {
    pub fn with(declared: &[Part]) -> anyhow::Result<Parts> {
        let parts = [INSTRUCTION_FILES]
            .into_iter()
            .chain(declared.iter().copied());
        let listed = parts
            .map(|part| {
                let matches = match part.holds {
                    Holds::Where(is_one) => Matches::Where(is_one),
                    Holds::Globs(globs) => {
                        let mut set = GlobSetBuilder::new();
                        for written in globs {
                            set.add(glob(written)?);
                        }
                        Matches::Globs(set.build()?)
                    }
                };
                Ok((matches, part))
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Parts {
            listed,
            found: RefCell::default(),
            named_in: RefCell::default(),
        })
    }

    pub(super) fn named_in(
        &self,
        (kind, brings): (Kind, Brings),
        (path, blob): (&str, &str),
        text: impl FnOnce() -> anyhow::Result<String>,
    ) -> anyhow::Result<Rc<[Brought]>> {
        let read = (kind, path.to_owned(), blob.to_owned());
        if let Some(known) = self.named_in.borrow().get(&read) {
            return Ok(Rc::clone(known));
        }
        let named: Rc<[Brought]> = (brings.named_in)(path, &text()?).into();
        self.named_in.borrow_mut().insert(read, Rc::clone(&named));
        Ok(named)
    }

    pub(super) fn of(&self, path: &str) -> Option<&Part> {
        let mut found = self.found.borrow_mut();
        let at = match found.get(path) {
            Some(known) => *known,
            None => {
                let at = self.listed.iter().position(|(matches, _)| match matches {
                    Matches::Globs(set) => set.is_match(path),
                    Matches::Where(is_one) => is_one(path),
                });
                found.insert(path.to_owned(), at);
                at
            }
        };
        at.map(|at| &self.listed[at].1)
    }
}

pub fn globs_of_no_file(declared: &[Part], files: &[String]) -> anyhow::Result<BTreeSet<String>> {
    let mut unused = BTreeSet::new();
    for part in declared {
        let Holds::Globs(globs) = part.holds else {
            continue;
        };
        for written in globs {
            let matcher = glob(written)?.compile_matcher();
            if !files.iter().any(|file| matcher.is_match(file)) {
                unused.insert((*written).to_owned());
            }
        }
    }
    Ok(unused)
}

pub fn files_in_no_part<'a>(
    declared: &[Part],
    files: &'a [String],
) -> anyhow::Result<Vec<&'a str>> {
    let parts = Parts::with(declared)?;
    Ok(files
        .iter()
        .map(String::as_str)
        .filter(|file| parts.of(file).is_none())
        .collect())
}
