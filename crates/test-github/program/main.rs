mod access;
mod api;
mod faults;
mod github;
mod graph;
mod held_issues;
mod issue_api;
mod issues;
mod json;
mod pull_request;
mod pull_requests;
mod query;
mod spelling;
mod state;
mod threads;
mod words;

use std::fs::File;
use std::io::{Error, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, ExitStatus};

use github::GitHub;
use state::State;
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
    if faults::is_the_answer_lost() {
        return Ok(());
    }
    Ok(std::io::stdout().write_all(bytes.as_ref())?)
}

fn answers() -> Answer {
    let mut given = std::env::args_os().skip(1);
    let installed_at = given.next().map(PathBuf::from).unwrap_or_default();
    let (state, origin, login) = named_in(&installed_at)?;
    let words = Words::of(given)?;
    match origin {
        Some(origin) => the_repository_answers(&GitHub::new(state, origin, login), words),
        None => issue_api::answers(&state, &words),
    }
}

fn named_in(installed_at: &Path) -> Answer<(State, Option<PathBuf>, Option<String>)> {
    let cannot = |why: &str| {
        Refused::because(format!(
            "the fake gh finds no state folder in {installed_at:?}, which test_github writes: {why}"
        ))
    };
    let text = std::fs::read_to_string(installed_at).map_err(|error| cannot(&error.to_string()))?;
    let mut lines = text.lines().skip(1);
    let state = lines
        .next()
        .ok_or_else(|| cannot("it has fewer than two lines"))?;
    Ok((
        State(state.into()),
        lines.next().map(PathBuf::from),
        lines.next().map(str::to_owned),
    ))
}

fn the_repository_answers(github: &GitHub, words: Words) -> Answer {
    let (group, verb) = (words.get(0), words.get(1));
    github.runs_the_hook_before(group, verb)?;
    let lock = github.locked()?;
    github.append(state::CALLS, &(words.joined() + "\n"))?;
    let fault = faults::of_this_call(github)?;
    let answer = the_call_is_answered(github, words, lock);
    if let Err(refused) = &answer
        && String::from_utf8_lossy(&refused.said).contains("HTTP 403")
    {
        github.append("known/forbidden", &String::from_utf8_lossy(&refused.said))?;
    }
    faults::notes_a_change(github)?;
    match fault {
        Some(fault) => fault.follows(github, answer),
        None => answer,
    }
}

fn the_call_is_answered(github: &GitHub, words: Words, lock: File) -> Answer {
    github.refuses_to_guess_the_repository()?;
    let words = words.without_how_to_ask_the_api();
    let (group, verb) = (words.get(0), words.get(1));
    let rest = words.after(2);
    access::check(github, group, verb, &rest)?;
    spelling::is_right(group, verb, &rest)?;
    github.notices_pushed_merges()?;
    match (group, verb) {
        ("pr", "list") => pull_requests::list(github, &rest),
        ("pr", "create") => pull_requests::create(github, &rest),
        ("pr", "edit") => pull_requests::edit(github, &rest),
        ("pr", "comment") => pull_requests::comment(github, &rest),
        ("pr", "ready") => pull_requests::ready(github, &rest),
        ("pr", "view") => pull_requests::view(github, &rest),
        ("pr", "merge") => pull_requests::merge(github, &rest),
        ("pr", "close") => pull_requests::close(github, &rest),
        ("issue", "list") => issues::list(github, &rest),
        ("issue", "create") => issues::create(github, &rest),
        ("issue", "comment") => issues::comment(github, &rest, lock),
        ("issue", "view") => issues::view(github, &rest),
        ("issue", "edit") => held_issues::edit_labels(github, &rest),
        ("issue", "close") => held_issues::close(github, &rest),
        ("run", "view") => {
            github.refuses_as_told_in("refuse-log")?;
            let of_this_job = format!("log-{}", rest.get(1));
            github.shows_if_there(if github.has(&of_this_job) {
                &of_this_job
            } else {
                "log"
            })
        }
        ("auth", "token") => says("fake-token"),
        ("api", path)
            if rest.field("query").contains("query OwnIssueComments(")
                || path.starts_with("repos/o/r/issues/") && path.contains("/comments") =>
        {
            github.makes_folder("issue-api")?;
            issue_api::answers(&State(github.at("issue-api")), &words)
        }
        ("api", path) => api::answers(github, path, &rest),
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
