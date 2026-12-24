mod api;
mod github;
mod issues;
mod pull_request;
mod pull_requests;
mod words;

use std::io::{Error, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitCode, ExitStatus};

use github::GitHub;
use words::Words;

pub struct Refused {
    said: Vec<u8>,
    code: u8,
}

pub type Answer<T = ()> = Result<T, Refused>;

impl Refused {
    pub fn because(why: impl Into<String>) -> Refused {
        Refused::saying(why.into() + "\n")
    }

    pub fn saying(said: impl Into<Vec<u8>>) -> Refused {
        let said = said.into();
        Refused { said, code: 1 }
    }

    pub fn ending_as(self, ended: ExitStatus) -> Refused {
        let signal = || ended.signal().map(|signal| 128 + signal);
        let code = ended.code().or_else(signal);
        let code = code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1);
        Refused { code, ..self }
    }

    pub fn does_not_know(call: &str) -> Refused {
        Refused {
            code: 2,
            ..Refused::because(format!("the fake gh does not know {call}"))
        }
    }
}

impl From<Error> for Refused {
    fn from(error: Error) -> Refused {
        Refused::because(format!("the fake gh failed: {error}"))
    }
}

pub fn says(text: impl AsRef<str>) -> Answer {
    shows([text.as_ref(), "\n"].concat())
}

pub fn shows(bytes: impl AsRef<[u8]>) -> Answer {
    Ok(std::io::stdout().write_all(bytes.as_ref())?)
}

fn answers() -> Answer {
    let mut given = std::env::args_os().skip(1);
    let installed_at = given.next().map(PathBuf::from).unwrap_or_default();
    let github = GitHub::named_in(&installed_at)?;
    let words = Words::of(given)?;
    let (group, verb) = (words.get(0), words.get(1));
    github.runs_the_hook_before(group, verb)?;
    let lock = github.locked()?;
    github.append("calls", &(words.joined() + "\n"))?;
    let words = words.without_how_to_ask_the_api();
    let (group, verb) = (words.get(0), words.get(1));
    let rest = words.after(2);
    github.notices_pushed_merges()?;
    match (group, verb) {
        ("pr", "list") => pull_requests::list(&github, &rest),
        ("pr", "create") => pull_requests::create(&github, &rest),
        ("pr", "edit") => pull_requests::edit(&github, &rest),
        ("pr", "comment") => pull_requests::comment(&github, &rest),
        ("pr", "ready") => pull_requests::ready(&github, &rest),
        ("pr", "view") => pull_requests::view(&github, &rest),
        ("pr", "merge") => pull_requests::merge(&github, &rest),
        ("pr", "close") => pull_requests::close(&github, &rest),
        ("issue", "list") => issues::list(&github, &rest),
        ("issue", "create") => issues::create(&github, &rest),
        ("issue", "comment") => issues::comment(&github, &rest, lock),
        ("issue", "view") => issues::view(&github, &rest),
        ("run", "view") => {
            github.refuses_as_told_in("refuse-log")?;
            github.shows_if_there("log")
        }
        ("auth", "token") => says("fake-token"),
        ("api", path) => api::answers(&github, path, &rest),
        _ => Err(Refused::does_not_know(&format!("{group} {verb}"))),
    }
}

fn main() -> ExitCode {
    match answers() {
        Ok(()) => ExitCode::SUCCESS,
        Err(refused) => {
            let _ = std::io::stderr().write_all(&refused.said);
            ExitCode::from(refused.code)
        }
    }
}
