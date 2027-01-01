use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread::JoinHandle;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::each::{Each, Failed, Problem, Shelf, Turn, each};
use crate::harness::Harness;
use crate::wire::{self, Answers, Asks, Shared};

pub const NO_HARNESS: &str =
    "no build of the harness was found to keep results with: build it once";

#[derive(Debug, thiserror::Error)]
pub enum Error<E> {
    #[error(transparent)]
    Problem(#[from] Problem),
    #[error("{0}")]
    Make(E),
}

#[doc = "Many small results kept by a repository's harness, for a crate that cannot open `wf::Cache` itself."]
#[derive(Debug, Clone)]
pub struct Results {
    name: String,
    shared: Vec<Shared>,
}

impl Results {
    pub fn named(name: &str) -> Results {
        Results {
            name: name.to_owned(),
            shared: Vec::new(),
        }
    }

    #[doc = "A file or folder every result depends on, by its content."]
    #[must_use]
    pub fn file(mut self, path: impl AsRef<Path>) -> Results {
        let path = path.as_ref();
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.shared.push(Shared::File(path));
        self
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
        let mut shelf = Asked::Not { of: self, harness };
        each(&mut shelf, items, make).map_err(|failed| match failed {
            Failed::Shelf(never) => match never {},
            Failed::Problem(problem) => Error::Problem(problem),
            Failed::Make(error) => Error::Make(error),
        })
    }
}

struct Talk {
    child: Child,
    to: Option<ChildStdin>,
    from: BufReader<ChildStdout>,
    errors: Option<JoinHandle<String>>,
}

impl Talk {
    fn start(program: &Path, checkout: &Path, results: &Results) -> Result<Talk, String> {
        let mut child = Command::new(program)
            .args(wire::COMMAND)
            .current_dir(checkout)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        let (to, from) = (child.stdin.take(), child.stdout.take());
        let errors = child.stderr.take().map(|mut errors| {
            std::thread::spawn(move || {
                let mut said = Vec::new();
                let _ = errors.read_to_end(&mut said);
                String::from_utf8_lossy(&said).into_owned()
            })
        });
        let mut talk = Talk {
            to,
            from: BufReader::new(from.ok_or("its output is not open")?),
            errors,
            child,
        };
        match talk.ask(&Asks::Open {
            version: wire::VERSION,
            name: results.name.clone(),
            shared: results.shared.clone(),
        })? {
            Answers::Opened => Ok(talk),
            other => Err(unexpected(&other)),
        }
    }

    fn ask(&mut self, what: &Asks) -> Result<Answers, String> {
        let to = self.to.as_mut().ok_or("its input is not open")?;
        let said = wire::say(to, what);
        match said.and_then(|()| wire::hear(&mut self.from)) {
            Ok(Some(Answers::Trouble(why))) => Err(why),
            Ok(Some(answer)) => Ok(answer),
            Ok(None) | Err(_) => Err(self.ended()),
        }
    }

    fn ended(&mut self) -> String {
        self.to = None;
        let _ = self.child.kill();
        let errors = self.errors.take().map(JoinHandle::join);
        let said = errors.and_then(Result::ok).unwrap_or_default();
        match said.trim() {
            "" => String::from("it ended without an answer"),
            said => said.to_owned(),
        }
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        self.to = None;
        let _ = self.child.wait();
    }
}

fn unexpected(answer: &Answers) -> String {
    format!("it gave an answer that does not fit the question: {answer:?}")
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
            match Talk::start(program, &harness.checkout, of) {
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
