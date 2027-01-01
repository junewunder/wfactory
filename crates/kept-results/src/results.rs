use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::content::{Unread, content_of};
use crate::each::{AFew, Each, Failed, Problem, Shelf, Turn, each};
use crate::harness::Harness;
use crate::talk::Talk;
use crate::wire::{Answers, Asks, Shared};

pub const NO_HARNESS: &str =
    "no build of the harness was found to keep results with: build it once";

#[derive(Debug, thiserror::Error)]
pub enum Error<E> {
    #[error(transparent)]
    Problem(#[from] Problem),
    #[error(transparent)]
    Unread(#[from] Unread),
    #[error(
        "{} changed after the results were said to depend on it, so what was made may be of either content: name the file again, read it after that, and ask again",
        path.display()
    )]
    InputChanged { path: PathBuf },
    #[error("{0}")]
    Make(E),
}

#[doc = "Many small results kept by a repository's harness, for a crate that cannot open `wf::Cache` itself."]
#[derive(Debug, Clone)]
pub struct Results {
    name: String,
    shared: Vec<Shared>,
    a_few: AFew,
}

impl Results {
    pub fn named(name: &str) -> Results {
        Results {
            name: name.to_owned(),
            shared: Vec::new(),
            a_few: AFew::AreMade,
        }
    }

    #[doc = "A file or folder every result depends on, by its content as this call finds it. Call it before reading the file, so that a change in between is noticed."]
    pub fn file(mut self, path: impl AsRef<Path>) -> Result<Results, Unread> {
        let path = path.as_ref();
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let digest = content_of(&path)?;
        self.shared.push(Shared::File { path, digest });
        Ok(self)
    }

    #[doc = "A value every result depends on, such as the version of the code that makes them."]
    #[must_use]
    pub fn value(mut self, name: &str, value: impl AsRef<[u8]>) -> Results {
        self.shared.push(Shared::Value {
            name: name.to_owned(),
            bytes: value.as_ref().to_vec(),
        });
        self
    }

    #[doc = "For large results, such as one analysis of a whole program: whoever finds another process making results of this name waits for it, however few are missing. Without this, few are made at once and not kept."]
    #[must_use]
    pub fn waits_for_another(mut self) -> Results {
        self.a_few = AFew::WaitForAnother;
        self
    }

    fn changed_file(&self) -> Result<Option<PathBuf>, Unread> {
        for shared in &self.shared {
            if let Shared::File { path, digest } = shared
                && content_of(path)? != *digest
            {
                return Ok(Some(path.clone()));
            }
        }
        Ok(None)
    }

    #[doc = "The result of each item. `make` gets those that have none kept, a batch at a time, as they read back from the JSON their keys are made from, so nothing reaches it that the key leaves out. Where the harness cannot keep results, everything is made and `not_kept` says why."]
    pub fn each<I, T, E>(
        &self,
        harness: &Harness,
        items: &[I],
        make: impl FnMut(Vec<I>) -> Result<Vec<T>, E>,
    ) -> Result<Each<T>, Error<E>>
    where
        I: Serialize + DeserializeOwned,
        T: Serialize + DeserializeOwned,
    {
        if let Some(path) = self.changed_file()? {
            return Err(Error::InputChanged { path });
        }
        let mut shelf = Asked::Not { of: self, harness };
        let got = each(&mut shelf, items, self.a_few, make).map_err(|failed| match failed {
            Failed::Shelf(never) => match never {},
            Failed::Problem(problem) => Error::Problem(problem),
            Failed::Make(error) => Error::Make(error),
        })?;
        if got.made > 0
            && let Some(path) = self.changed_file()?
        {
            return Err(Error::InputChanged { path });
        }
        Ok(got)
    }
}

enum Asked<'a> {
    Not {
        of: &'a Results,
        harness: &'a Harness,
    },
    Talks(PathBuf, Box<Talk>),
    Cannot(String),
}

impl Asked<'_> {
    fn open(&mut self) {
        let Asked::Not { of, harness } = self else {
            return;
        };
        let mut why = String::from(NO_HARNESS);
        for program in &harness.programs {
            match Talk::start(program, harness, &of.name, &of.shared) {
                Ok(talk) => {
                    *self = Asked::Talks(program.clone(), Box::new(talk));
                    return;
                }
                Err(said) => why = format!("{}: {said}", program.display()),
            }
        }
        *self = Asked::Cannot(why);
    }

    fn ask(&mut self, what: &Asks) -> Option<Answers> {
        self.open();
        let Asked::Talks(program, talk) = self else {
            return None;
        };
        match talk.ask(what) {
            Ok(answer) => Some(answer),
            Err(said) => {
                *self = Asked::Cannot(format!("{}: {said}", program.display()));
                None
            }
        }
    }

    fn why_not(&self) -> String {
        match self {
            Asked::Cannot(why) => why.clone(),
            _ => String::from("the harness gave an answer that does not fit the question"),
        }
    }
}

impl Shelf for Asked<'_> {
    type Error = Infallible;

    fn read(&mut self, wanted: &[String]) -> Result<BTreeMap<String, String>, Infallible> {
        let wanted = wanted.to_vec();
        Ok(match self.ask(&Asks::Read { wanted }) {
            Some(Answers::Found(found)) => found,
            _ => BTreeMap::new(),
        })
    }

    fn claim(&mut self, wait: bool) -> Result<Turn, Infallible> {
        Ok(match self.ask(&Asks::Claim { wait }) {
            Some(Answers::Turn(turn)) => turn,
            _ => Turn::NotKept(self.why_not()),
        })
    }

    fn keep(&mut self, made: BTreeMap<String, String>) -> Result<Option<String>, Infallible> {
        Ok(match self.ask(&Asks::Keep { made }) {
            Some(Answers::Kept) => None,
            _ => Some(self.why_not()),
        })
    }
}
