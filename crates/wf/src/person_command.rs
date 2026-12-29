use std::io::{BufRead, IsTerminal, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use jiff::Timestamp;
use lane::{
    DEFAULT_CHECK_WAIT, MAX_CHECK_WAIT, PersonCommand, PersonCommandEnd, PersonCommandStands,
    RUN_BY_PERSON_COMMAND, RUN_BY_PERSON_TOOL, shell_join,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use serde::Deserialize;
use serde_json::{Value, json};
use signal_hook::consts::{SIGINT, SIGQUIT};

use crate::mcp::{Beside, HarnessTool, OwnerSession, Place, Served, Server};
use crate::output::{Output, Render};
use crate::tool_answer::Answer;

const SHELL: &str = "/bin/sh";
const TERMINAL_CLOSED: &str = "its terminal was closed before it ended";
const REQUEST_STILL_WAITS: &str =
    "nothing was answered, so the request still waits: run this again";
const AT_ONCE: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 0,
};

pub(crate) const TOOL: HarnessTool = HarnessTool {
    name: RUN_BY_PERSON_TOOL,
    says: "Hand one command to the person, who runs it in a terminal of their own, and hear how it ended.",
    lanes_sessions: false,
    owners_sessions: |_| true,
    waits: true,
    beside: Beside::CallsThatWait,
    place: |_| Place::AfterTheFactorys,
    offer: |server| match &server.session {
        Served::Owner(_) => Some(tool()),
        Served::Lane(_) => None,
    },
    call: |server, arguments| {
        server
            .run_by_person(arguments)
            .unwrap_or_else(Answer::refused)
    },
};

fn tool() -> Value {
    json!({
        "name": RUN_BY_PERSON_TOOL,
        "description": "Hand one command to the person, who runs it in a terminal of their own, and hear how it ended. For a command that asks for what only a person has: a password, a code from a device, a sign-in in a browser. Never ask for a password in the chat, and never put one in the command or the reason. Call it with command and reason: it answers at once with one line to show the person, who sees the reason, the folder and the whole command, and says yes or no. Then call it with request, the number in that answer, to wait. You hear the exit code and how long it took, that the person said no, or that it ended without a result. What the command read or printed is kept nowhere and does not reach you: check what it did with a command of your own. A request runs once.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "The command, on one line, as sh reads it. It runs at the top of this session's checkout"
                },
                "reason": {
                    "type": "string",
                    "description": "One sentence for the person on why it is needed and what it will ask them for"
                },
                "request": {
                    "type": "integer",
                    "description": "The number of a request made before, to wait for it or withdraw it. Goes without command and reason"
                },
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "With request: how long to wait for the end before answering; 0 answers at once"
                },
                "withdraw": {
                    "type": "boolean",
                    "default": false,
                    "description": "With request: take the request back, if the person has not said yes yet"
                }
            },
            "additionalProperties": false
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    command: Option<String>,
    reason: Option<String>,
    request: Option<i64>,
    wait_seconds: Option<u64>,
    #[serde(default)]
    withdraw: bool,
}

impl Server<'_> {
    fn run_by_person(&mut self, arguments: Value) -> Result<Answer, String> {
        let shape = format!(
            "{RUN_BY_PERSON_TOOL} takes command and reason to ask, or request with wait_seconds, from 0 to {}, or with withdraw",
            MAX_CHECK_WAIT.as_secs()
        );
        let asked: Asked =
            serde_json::from_value(arguments).map_err(|error| format!("{shape}: {error}"))?;
        let Served::Owner(owner) = &self.session else {
            return Err(format!(
                "{RUN_BY_PERSON_TOOL} is for a session a person opened"
            ));
        };
        let scope = owner.scope.clone();
        let now = self.clock.now();
        let answered = match asked {
            Asked {
                command: Some(command),
                reason: Some(reason),
                request: None,
                wait_seconds: None,
                withdraw: false,
            } => {
                let request = scope
                    .ask_a_person_to_run(&mut self.store, (&command, &reason), now)
                    .map_err(|error| error.to_string())?;
                return Ok(Answer::ok(show_the_line(
                    &request,
                    &reason,
                    &line_to_type(owner, &self.state_dir, request.id),
                )));
            }
            Asked {
                command: None,
                reason: None,
                request: Some(request),
                wait_seconds: None,
                withdraw: true,
            } => scope.withdraw_from_a_person(&mut self.store, request, now),
            Asked {
                command: None,
                reason: None,
                request: Some(request),
                wait_seconds,
                withdraw: false,
            } => {
                let wait = crate::owner_take::waited(wait_seconds, &shape)?;
                scope.wait_for_a_person(&mut self.runner(), request, wait)
            }
            _ => return Err(shape),
        };
        let request = answered.map_err(|error| error.to_string())?;
        Ok(Answer::ok(how_it_stands(&request)))
    }
}

fn from_any_folder(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn program_from_any_folder(program: PathBuf) -> PathBuf {
    match program.to_string_lossy().contains('/') {
        true => from_any_folder(&program),
        false => program,
    }
}

pub(crate) fn this_program_as_one_word() -> Option<String> {
    let started_as = std::env::args_os().next().map(PathBuf::from)?;
    let program = program_from_any_folder(started_as);
    Some(program.to_string_lossy().into_owned())
}

pub(crate) fn this_program_from_any_folder() -> Option<String> {
    this_program_as_one_word().map(|program| shell_join(&[program]))
}

fn line_to_type(owner: &OwnerSession, state_dir: &Path, request: i64) -> String {
    let state_dir = from_any_folder(state_dir);
    let checkout = shell_join(&[owner.scope.checkout.to_string_lossy().into_owned()]);
    let found_there =
        crate::logging::find_state_dir(None).is_ok_and(|found| found.dir == state_dir);
    let state_dir = match found_there {
        true => String::new(),
        false => format!(
            " --state-dir {}",
            shell_join(&[state_dir.to_string_lossy().into_owned()])
        ),
    };
    format!(
        "cd {checkout} && {}{state_dir} {RUN_BY_PERSON_COMMAND} {request}",
        owner.command_from_any_folder
    )
}

fn show_the_line(request: &PersonCommand, reason: &str, line: &str) -> String {
    let id = request.id;
    let PersonCommandStands::Asked { until } = request.stands else {
        return how_it_stands(request);
    };
    let first_reason_stands = match request.gives_the_reason(reason) {
        true => String::new(),
        false => format!(
            "\n\nThis command was asked for before, and the person sees the reason given then, not the new one: {}\nTo show them the new one, withdraw request {id} and ask again.",
            request.reason
        ),
    };
    format!(
        "Show the person this line as it is, to run in a terminal of their own:\n\n{line}\n\nIt shows them the reason, the folder {} and the whole command, asks for a yes, and runs it there. It can be run once, until {until}. Then call {RUN_BY_PERSON_TOOL} with request {id} to wait for how it ends.{first_reason_stands}",
        request.dir.display()
    )
}

fn how_it_stands(request: &PersonCommand) -> String {
    let next = match request.is_settled() {
        true => String::new(),
        false => format!(
            " Call {RUN_BY_PERSON_TOOL} with request {} again to wait on.",
            request.id
        ),
    };
    format!("Request {}: {}.{next}", request.id, request.stands)
}

struct Shown<'a>(&'a PersonCommand);

impl Render for Shown<'_> {
    fn human(&self) -> String {
        format!(
            "A session asks you to run a command.\n\nWhy:     {}\nFolder:  {}\nCommand: {}\n\nIt runs in this terminal. The session hears how it ended, and nothing you type or it prints.\nRun it? Type yes or no:",
            self.0.reason,
            self.0.dir.display(),
            self.0.command
        )
    }
}

impl serde::Serialize for Shown<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.human())
    }
}

#[derive(serde::Serialize)]
struct Said(String);

impl Render for Said {
    fn human(&self) -> String {
        self.0.clone()
    }
}

fn yes_or_no(typed: &str) -> Option<bool> {
    match typed.trim().to_lowercase().as_str() {
        "yes" | "y" => Some(true),
        "no" | "n" => Some(false),
        _ => None,
    }
}

pub(crate) fn person_says_yes(out: Output, unanswered: &'static str) -> anyhow::Result<bool> {
    loop {
        std::io::stdout().flush()?;
        let mut typed = String::new();
        if std::io::stdin().lock().read_line(&mut typed)? == 0 {
            anyhow::bail!(unanswered);
        }
        if let Some(said) = yes_or_no(&typed) {
            return Ok(said);
        }
        out.show(&Said(String::from("Type yes or no:")))?;
    }
}

fn end_of(ran: std::io::Result<ExitStatus>) -> Result<i32, String> {
    match ran {
        Ok(status) => status.code().ok_or_else(|| match status.signal() {
            Some(signal) => format!("signal {signal} ended it"),
            None => String::from("the system did not say how it ended"),
        }),
        Err(error) => Err(format!("it could not be started: {error}")),
    }
}

fn terminal_is_gone() -> bool {
    let stdin = std::io::stdin();
    let mut asked = [PollFd::new(&stdin, PollFlags::empty())];
    let hung_up = poll(&mut asked, Some(&AT_ONCE)).is_ok()
        && asked[0]
            .revents()
            .intersects(PollFlags::HUP | PollFlags::ERR);
    hung_up || !stdin.is_terminal()
}

pub fn run_by_person(
    state_dir: &Path,
    request: i64,
    clock: &dyn Fn() -> Timestamp,
) -> anyhow::Result<ExitCode> {
    anyhow::ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "{RUN_BY_PERSON_COMMAND} is for a person in a terminal, and here its input or output is none: nothing ran"
    );
    let out = Output::of(false);
    let opened = || crate::commands::open_store(state_dir, clock());
    let asked = lane::person_command(&mut opened()?, request, clock())?;
    anyhow::ensure!(
        matches!(asked.stands, PersonCommandStands::Asked { .. }),
        "nothing ran, since a request runs at most once: {}",
        asked.stands
    );
    out.show(&Shown(&asked))?;
    if !person_says_yes(out, REQUEST_STILL_WAITS)? {
        lane::person_said_no(&mut opened()?, request, clock())?;
        out.show(&Said(String::from(
            "It did not run, and the session hears that you said no.",
        )))?;
        return Ok(ExitCode::SUCCESS);
    }
    let outlives_an_interrupt = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGQUIT] {
        signal_hook::flag::register(signal, outlives_an_interrupt.clone())?;
    }
    lane::person_said_yes(&mut opened()?, request, std::process::id(), clock())?;
    let ran = Command::new(SHELL)
        .args(["-c", &asked.command])
        .current_dir(&asked.dir)
        .status();
    let ended = match terminal_is_gone() {
        true => Err(String::from(TERMINAL_CLOSED)),
        false => end_of(ran),
    };
    let told = lane::person_command_ended(
        &mut opened()?,
        request,
        &match &ended {
            Ok(code) => PersonCommandEnd::Exited(*code),
            Err(why) => PersonCommandEnd::WithoutResult(why),
        },
        clock(),
    )?;
    out.show(&Said(format!("The session hears: {}.", told.stands)))?;
    Ok(ended
        .ok()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use jiff::{SignedDuration, Timestamp};
    use serde_json::json;

    use super::{program_from_any_folder, yes_or_no};
    use crate::mcp::for_tests::{owner_session, serving};

    #[test]
    fn a_command_asked_for_again_says_when_the_first_request_ends_and_which_reason_stands() {
        let dir = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let clock = lane::VirtualClock::new(Timestamp::UNIX_EPOCH);
        let mut server = serving(owner_session(false), dir.path(), &os);
        server.clock = &clock;
        let mut asks = |reason: &str| {
            let asked = json!({"command": "login", "reason": reason});
            format!("{:?}", server.run_by_person(asked).unwrap())
        };
        let first = asks("It signs in to the first place");
        assert!(first.contains("until 1970-01-02T00:00:00Z"), "{first}");
        assert!(!first.contains("asked for before"), "{first}");

        lane::Clock::sleep(&clock, SignedDuration::from_hours(23));
        let same = asks(" It signs in  to the first place ");
        assert_eq!(same, first);
        let other = asks("It signs in to the second place");
        assert!(other.contains("until 1970-01-02T00:00:00Z"), "{other}");
        assert!(
            other.contains("not the new one: It signs in to the first place"),
            "{other}"
        );
        assert!(
            other.contains("withdraw request 1 and ask again"),
            "{other}"
        );
    }

    #[test]
    fn a_program_named_by_a_path_is_found_from_any_folder_and_a_bare_name_stays_one() {
        let here = std::env::current_dir().unwrap();
        for (started_as, named) in [
            ("bin/f", here.join("bin/f")),
            ("./f", here.join("f")),
            ("/opt/f", PathBuf::from("/opt/f")),
            ("f", PathBuf::from("f")),
        ] {
            let found = program_from_any_folder(Path::new(started_as).to_path_buf());
            assert_eq!(found, named, "{started_as}");
        }
    }

    #[test]
    fn only_a_plain_yes_is_a_yes_and_anything_else_is_asked_again() {
        for typed in ["yes\n", "Y\n", " YES \n"] {
            assert_eq!(yes_or_no(typed), Some(true), "{typed}");
        }
        for typed in ["no\n", "N\n"] {
            assert_eq!(yes_or_no(typed), Some(false), "{typed}");
        }
        for typed in ["\n", "yes please\n", "synthetic-password\n"] {
            assert_eq!(yes_or_no(typed), None, "{typed}");
        }
    }
}
