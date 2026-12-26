use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches, Command};
use facts::NamedChecks;
use jiff::Timestamp;
use wf::Handler::WithoutStore;
use wf::hook::App;
use wf::{Factory, Hand};

use together::{Note, Notes, Session};

use crate::evidence::Evidence;
use crate::exchanges::{Exchanges, WithThePerson};
use crate::kept::{keep, kept_of};
use crate::left::print_left;
use crate::listed;
use crate::make::{Asked, checks_to_know, recap_of};
use crate::recap::{Made, Recap};

pub const SESSIONS: &str = "sessions";
pub const WRITE: &str = "write";
pub const SHOW: &str = "show";
const LEFT: &str = "left";
const ID: &str = "id";
pub const NOW: &str = "now";
const FAILED: u8 = 1;

fn id() -> Arg {
    Arg::new(ID).value_name("ID").required(true)
}

pub fn register(factory: Factory) -> Factory {
    let show = Command::new(SHOW)
        .about("Print the recap of one session: what was asked, answered, refused, changed, checked and left open")
        .after_help("Prints the recap written after the session's last stop, or makes one from its transcript when none was written. It comes from the messages a person typed, the tool calls and their results, git and the files seen to change, never from what the agent said. Each question put with the question tool is there whole, with its options and what a person chose or typed, and so is the reason given for each call a person refused; the call id beside it finds its place in the transcript, or in that of the subagent named. A question asked in plain text is not told as one. For a recap written before recaps kept these, they are read from the transcript, and called not known when it is gone. What was not seen is left out or called not known. Passwords and tokens wf knows by their shape, their name or an ignored .env file are written as (hidden); others stay, so read it before you share it. facts forget removes the recap of a session.")
        .arg(id().help("The session's id, as facts list shows it"))
        .arg(
            Arg::new(NOW)
                .long(NOW)
                .action(ArgAction::SetTrue)
                .help("Make the recap from the transcript as it is now, also when one was written after the last stop"),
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
        let (mut evidence, note) = self.evidence_of(transcript, session)?;
        if let Some(projects) = transcript.parent().and_then(Path::parent) {
            read_subagents(projects, session, &mut evidence.exchanges);
        }
        Ok(recap_of(&asked, &evidence, note.as_ref()))
    }

    pub fn evidence_of(
        &self,
        transcript: &Path,
        session: &Session,
    ) -> anyhow::Result<(Evidence, Option<Note>)> {
        let evidence = File::open(transcript)
            .and_then(|file| Evidence::read(BufReader::new(file), &self.checks))
            .with_context(|| format!("cannot read the transcript {}", transcript.display()))?;
        let note = Notes::in_state(&self.state_dir).of(session)?;
        Ok((evidence, note))
    }
}

pub fn transcript_of(session: &Session) -> anyhow::Result<Option<PathBuf>> {
    match lane::default_projects_dir() {
        Some(projects) => together::transcript_of(&projects, &session.id),
        None => Ok(None),
    }
}

fn read_subagents(projects: &Path, session: &Session, exchanges: &mut Exchanges) {
    let subagents = lane::subagent_transcripts(projects, &session.id);
    exchanges.some_unread |= subagents.some_not_listed;
    for subagent in subagents.found {
        let name = match subagent.agent_type {
            Some(kind) => format!("{kind} ({})", subagent.id),
            None => subagent.id,
        };
        let read = File::open(&subagent.path)
            .and_then(|file| exchanges.read_subagent(&name, BufReader::new(file)));
        exchanges.some_unread |= read.is_err();
    }
}

pub fn made(hand: &Hand<'_, ()>, session: &Session, made: Made) -> anyhow::Result<Option<Recap>> {
    let Some(transcript) = transcript_of(session)? else {
        return Ok(None);
    };
    let maker = Maker::by(hand);
    maker.made_of(&transcript, session, made).map(Some)
}

fn exchanges_in_its_transcript(hand: &Hand<'_, ()>, session: &Session) -> Option<WithThePerson> {
    match made(hand, session, Made::FromItsTranscript) {
        Ok(recap) => recap?.exchanges,
        Err(error) => {
            tracing::warn!(name: "recap.exchanges_unread", about = session.id, error = format!("{error:#}"), "recap.exchanges_unread");
            None
        }
    }
}

fn print_recap(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let session = named(matches);
    if let Some(why) = lane::forgotten_on_request(hand.state_dir(), &session.id) {
        anyhow::bail!("there is no recap of {}: {why}", session.id);
    }
    let kept = match matches.get_flag(NOW) {
        true => None,
        false => kept_of(hand.state_dir(), &session.app, &session.id)?,
    };
    let recap = match kept {
        Some(recap) if recap.exchanges.is_none() => Recap {
            exchanges: exchanges_in_its_transcript(hand, &session),
            ..recap
        },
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
