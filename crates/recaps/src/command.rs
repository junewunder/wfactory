use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command, value_parser};
use facts::NamedChecks;
use jiff::Timestamp;
use wf::Handler::WithoutStore;
use wf::hook::App;
use wf::{Factory, Hand};

use together::{Notes, Session};

use crate::evidence::Evidence;
use crate::kept::{keep, kept_of};
use crate::left::print_left;
use crate::listed;
use crate::make::{Asked, WithItsReport, checks_to_know, recap_of, subagents_of};
use crate::recap::{Made, Recap, Report, counted};

pub const SESSIONS: &str = "sessions";
pub const WRITE: &str = "write";
pub const SHOW: &str = "show";
const LEFT: &str = "left";
const ID: &str = "id";
const SUBAGENT: &str = "subagent";
const FAILED: u8 = 1;
const FOLDERS_TO_PROJECTS: usize = 2;

fn id() -> Arg {
    Arg::new(ID).value_name("ID").required(true)
}

pub fn register(factory: Factory) -> Factory {
    let show = Command::new(SHOW)
        .about("Print the recap of one session: what was asked, changed, checked and left open")
        .after_help("Prints the recap written after the session's last stop, or makes one from its transcript when none was written. It comes from the messages a person typed, the tool calls and their results, git and the files seen to change, never from what the agent said. The one exception is marked: of each subagent the session sent out, the recap has the description it was given and, in quotes, the start of its report. Those are agents' words that nothing checked. --subagent prints one report whole. What was not seen is left out or called not known. Passwords and tokens wf knows by their shape, their name or an ignored .env file are written as (hidden); others stay, so read it before you share it. facts forget removes the recap of a session.")
        .arg(id().help("The session's id, as facts list shows it"))
        .arg(
            Arg::new(SUBAGENT)
                .long(SUBAGENT)
                .value_name("N")
                .value_parser(value_parser!(u64).range(1..))
                .help("Print the whole report of the subagent with this number in the recap, read from its own transcript"),
        );
    let left = Command::new(LEFT)
        .about("List the unfinished work in this repository by the session that left it")
        .after_help("For each session that is no longer open: what a person asked of it, when it ended, and what it left in any work tree of the repository: uncommitted files, stashes, and commits on no remote. Lines are those added and those removed. A stash or a commit belongs to the session whose call made it, as noted when the call ended. When no call running then is seen to ask git for one, a script or a person may have made it, and it is listed as perhaps the session's. A commit that was rebased keeps its maker. A commit that no noted call made belongs to the sessions that wrote a file just as it holds it. An uncommitted file belongs to each session noted to have changed it since it was last committed, and a commit that was taken back does not count while a line it changed is still so in the file. No session is ever guessed from the time: work from before such notes existed comes last, as session not known. A file whose content is now in the default branch is left out, and so is the work of sessions still open and of units under way, which are counted. Nothing is changed.");
    let write = Command::new(WRITE)
        .about("Write the recap of a session that has just stopped")
        .hide(true)
        .arg(id().help("The session's id"));
    factory.command_with_subcommands(
        listed::declare(),
        FAILED,
        WithoutStore(listed::list),
        [
            (show, WithoutStore(print_recap)),
            (left, WithoutStore(print_left)),
            (write, WithoutStore(write_recap)),
            together::move_out_command(),
        ],
    )
}

fn named(matches: &ArgMatches) -> Session {
    let id = matches.get_one::<String>(ID).map_or("", String::as_str);
    Session::new(App::ClaudeCode, id)
}

#[derive(Clone)]
pub struct Maker {
    state_dir: PathBuf,
    checks: NamedChecks,
    now: Timestamp,
}

impl Maker {
    pub fn by(hand: &Hand<'_, ()>) -> Maker {
        Maker {
            state_dir: hand.state_dir().to_path_buf(),
            checks: checks_to_know(hand),
            now: hand.now(),
        }
    }

    pub fn made_of(
        &self,
        transcript: &Path,
        session: &Session,
        made: Made,
    ) -> anyhow::Result<Recap> {
        let asked = Asked {
            app: &session.app,
            session: &session.id,
            at: self.now,
            made,
        };
        let evidence = self.evidence_in(transcript, session)?;
        let note = Notes::in_state(&self.state_dir).of(session)?;
        Ok(recap_of(&asked, &evidence, note.as_ref()))
    }

    fn evidence_in(&self, transcript: &Path, session: &Session) -> anyhow::Result<Evidence> {
        let mut evidence = File::open(transcript)
            .and_then(|file| Evidence::read(BufReader::new(file), &self.checks))
            .with_context(|| format!("cannot read the transcript {}", transcript.display()))?;
        if let Some(projects) = transcript.ancestors().nth(FOLDERS_TO_PROJECTS) {
            evidence.read_subagents(lane::subagent_files(projects, &session.id));
        }
        Ok(evidence)
    }
}

pub fn made(hand: &Hand<'_, ()>, session: &Session, made: Made) -> anyhow::Result<Option<Recap>> {
    let Some(projects) = lane::default_projects_dir() else {
        return Ok(None);
    };
    let Some(transcript) = together::transcript_of(&projects, &session.id)? else {
        return Ok(None);
    };
    let maker = Maker::by(hand);
    maker.made_of(&transcript, session, made).map(Some)
}

fn print_recap(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let session = named(matches);
    if let Some(why) = lane::forgotten_on_request(hand.state_dir(), &session.id) {
        anyhow::bail!("there is no recap of {}: {why}", session.id);
    }
    let kept = kept_of(hand.state_dir(), &session.app, &session.id)?;
    if let Some(n) = matches.get_one::<u64>(SUBAGENT) {
        return print_report(hand, &session, *n, kept.as_ref());
    }
    let recap = match kept {
        Some(recap) => recap,
        None => made(hand, &session, Made::FromItsTranscript)?.with_context(|| {
            format!(
                "no recap and no transcript of the session {} was found: give a whole id, as facts list shows it",
                session.id
            )
        })?,
    };
    hand.show(&recap.to_string(), &serde_json::to_value(&recap)?)?;
    Ok(ExitCode::SUCCESS)
}

fn subagents_now(hand: &Hand<'_, ()>, session: &Session) -> anyhow::Result<Vec<WithItsReport>> {
    let Some(projects) = lane::default_projects_dir() else {
        return Ok(Vec::new());
    };
    let Some(transcript) = together::transcript_of(&projects, &session.id)? else {
        return Ok(Vec::new());
    };
    let evidence = Maker::by(hand).evidence_in(&transcript, session)?;
    let note = Notes::in_state(hand.state_dir()).of(session)?;
    Ok(subagents_of(&evidence, note.as_ref()))
}

fn print_report(
    hand: &Hand<'_, ()>,
    session: &Session,
    n: u64,
    kept: Option<&Recap>,
) -> anyhow::Result<ExitCode> {
    let mut now = subagents_now(hand, session)?;
    let count = now.len() as u64;
    let in_the_recap = kept.and_then(|recap| recap.subagents.shown.iter().find(|one| one.n == n));
    let agent = in_the_recap.and_then(|one| one.agent.as_ref());
    let found = now.iter().position(|one| match agent {
        Some(agent) => one.subagent.agent.as_ref() == Some(agent),
        None => one.subagent.n == n,
    });
    let found = found.map(|at| now.swap_remove(at));
    let one = found.or_else(|| {
        let mut subagent = in_the_recap?.clone();
        subagent.report = subagent.report.map(|_| Report::NoLongerKept);
        Some(WithItsReport {
            subagent,
            whole_report: None,
        })
    });
    let WithItsReport {
        mut subagent,
        whole_report,
    } = one.with_context(|| {
        let seen = counted(count, "subagent");
        format!(
            "the session {} has no subagent {n}: it was seen to have {seen}. sessions show {} lists them with their numbers",
            session.id, session.id
        )
    })?;
    subagent.n = n;
    let mut lines = vec![
        format!(
            "Subagent {n} of the session {}: {}",
            session.id, subagent.description
        ),
        format!(
            "It {}, {}.",
            subagent.how_it_ended(),
            subagent.what_it_changed()
        ),
    ];
    lines.push(match (&whole_report, &subagent.report) {
        (Some(report), _) => {
            format!("Its report, in an agent's words that nothing checked:\n\n{report}")
        }
        (None, Some(Report::NoLongerKept)) => String::from("Its report is no longer kept."),
        (None, Some(Report::CouldNotBeRead)) => String::from("Its report could not be read."),
        (None, Some(_)) => String::from("No report of it was seen."),
        (None, None) => String::from("It has no report."),
    });
    let as_json = serde_json::json!({
        "session": session.id,
        "subagent": subagent,
        "whole_report_in_its_own_words": whole_report,
    });
    hand.show(&lines.join("\n"), &as_json)?;
    Ok(ExitCode::SUCCESS)
}

fn write_recap(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let session = named(matches);
    let span = tracing::info_span!("recap", app = session.app, session = session.id);
    let _entered = span.enter();
    let written = made(hand, &session, Made::AtAStop)
        .and_then(|recap| recap.context("no transcript of the session was found"))
        .and_then(|recap| keep(hand.state_dir(), &recap));
    if let Err(error) = &written {
        tracing::error!(name: "recap.not_written", error = format!("{error:#}"), "recap.not_written");
    }
    written.map(|()| ExitCode::SUCCESS)
}
