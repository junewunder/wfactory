use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use facts::NamedChecks;
use jiff::Timestamp;
use wf::Handler::WithoutStore;
use wf::hook::App;
use wf::{Factory, Hand};

use together::{Note, Notes, Session};

use crate::evidence::Evidence;
use crate::exchanges::{Exchanges, WithThePerson};
use crate::hand_over::{HandOver, MOST_WORDS_OF_A_HAND_OVER, MOST_WORDS_OF_A_NOTE, Source};
use crate::kept::{keep, kept_of};
use crate::left::print_left;
use crate::listed;
use crate::make::{Asked, WithItsReport, checks_to_know, recap_of, subagents_of};
use crate::of_commit;
use crate::recap::{Made, Recap, Report, counted};
use crate::why::tells_of_lines;
use crate::word;

pub const SESSIONS: &str = "sessions";
pub const WRITE: &str = "write";
pub const SHOW: &str = "show";
const LEFT: &str = "left";
const HAND_OVER: &str = "hand-over";
const NOTE: &str = "note";
pub const ID: &str = "id";
const SUBAGENT: &str = "subagent";
pub const NOW: &str = "now";
const FAILED: u8 = 1;
const FOLDERS_TO_PROJECTS: usize = 2;

pub fn id() -> Arg {
    Arg::new(ID).value_name("ID").required(true)
}

pub fn register(factory: Factory) -> Factory {
    let show = Command::new(SHOW)
        .about("Print the recap of one session: what was asked, answered, refused, changed, checked and left open")
        .after_help("Prints the recap written after the session's last stop, or makes one from its transcript when none was written. It comes from the messages a person typed, the tool calls and their results, git and the files seen to change, never from what the agent said. The one exception is marked: of each subagent the session sent out, the recap has the description it was given and, in quotes, the start of its report. Those are agents' words that nothing checked. --subagent prints one report whole. Each question put with the question tool is there whole, with its options and what a person chose or typed, and so is the reason given for each call a person refused; the call id beside it finds its place in the transcript, or in that of the subagent named. A question asked in plain text is not told as one. For a recap written before recaps kept these, they are read from the transcript, and called not known when it is gone. What was not seen is left out or called not known. Passwords and tokens wf knows by their shape, their name or an ignored .env file are written as (hidden); others stay, so read it before you share it. facts forget removes the recap of a session.")
        .arg(id().help("The session's id, as facts list shows it"))
        .arg(
            Arg::new(NOW)
                .long(NOW)
                .action(ArgAction::SetTrue)
                .help("Make the recap from the transcript as it is now, also when one was written after the last stop"),
        )
        .arg(
            Arg::new(SUBAGENT)
                .long(SUBAGENT)
                .value_name("N")
                .value_parser(value_parser!(u64).range(1..))
                .help("Print the whole report of the subagent with this number in the recap, read from its own transcript"),
        );
    let left = Command::new(LEFT)
        .about("List the unfinished work in this repository by the session that left it")
        .after_help("For each session that is no longer open: what a person asked of it, when it ended, and what it left in any work tree of the repository: uncommitted files, stashes, and commits on no remote. Lines are those added and those removed. A stash or a commit belongs to the session whose call made it, as noted when the call ended. When no call running then is seen to ask git for one, a script or a person may have made it, and it is listed as perhaps the session's. A commit that was rebased keeps its maker. A commit that no noted call made belongs to the sessions that wrote a file just as it holds it. An uncommitted file belongs to each session noted to have changed it since it was last committed, and a commit that was taken back does not count while a line it changed is still so in the file. If a commit may have taken only part of a noted change, the file is listed as perhaps the session's even after later edits. No session is ever guessed from the time: work from before such notes existed comes last, as session not known. A file whose content is now in the default branch is left out, and so is the work of sessions still open and of units under way, which are counted. Nothing is changed.");
    let hand_over = Command::new(HAND_OVER)
        .about("Print what a new session, in any app, needs to take over the work of one session")
        .after_help(format!("Prints one text of at most {MOST_WORDS_OF_A_HAND_OVER} words to give to the new session. It holds what a person asked, in their words; where the work is, with the command that copies its commit, and which files are in no commit; what was done; the last verdict of each check, and whether files were written since; the commands of the checks; what is open; and files outside the repository that the session used, which may go away.\n\nThe session's transcript, git and the files on disk are read again for this at each call, so a recap written earlier is not repeated: it is used only when the transcript is gone, and the text says so. A file counts as written when it changed on disk, whoever wrote it, also if its content is the same as before. Files that git ignores do not count. A commit is called on a remote as of the last fetch.\n\nIt starts no session and sends nothing. Passwords and tokens wf knows by their shape, their name or an ignored .env file are written as (hidden); others stay, so read the text before you give it away. With --json it prints one object: session, app, made_at, words and text."))
        .arg(id().help("The session's id, as facts list shows it. In Claude Code a session finds its own in $CLAUDE_CODE_SESSION_ID"))
        .arg(
            Arg::new(NOTE)
                .long(NOTE)
                .value_name("TEXT")
                .help(format!("Words of your own for the new session, at most {MOST_WORDS_OF_A_NOTE}. The text marks them as yours")),
        );
    let write = Command::new(WRITE)
        .about("Write the recap of a session that has just stopped")
        .hide(true)
        .arg(id().help("The session's id"));
    word::brings_what_was_left(factory)
        .why_tells_of_lines(tells_of_lines)
        .command_with_subcommands(
            listed::declare(),
            FAILED,
            WithoutStore(listed::list),
            [
                (show, WithoutStore(print_recap)),
                (left, WithoutStore(print_left)),
                (of_commit::declare(), WithoutStore(of_commit::print_of)),
                (hand_over, WithoutStore(print_hand_over)),
                (word::declare(), WithoutStore(word::tell)),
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
        Ok(self.looked_at(transcript, session, made)?.0)
    }

    fn looked_at(
        &self,
        transcript: &Path,
        session: &Session,
        made: Made,
    ) -> anyhow::Result<(Recap, Evidence, Option<Note>)> {
        let asked = Asked {
            app: &session.app,
            session: &session.id,
            at: self.now,
            made,
        };
        let (evidence, note) = self.evidence_with_subagents(transcript, session)?;
        let recap = recap_of(&asked, &evidence, note.as_ref());
        Ok((recap, evidence, note))
    }

    fn evidence_with_subagents(
        &self,
        transcript: &Path,
        session: &Session,
    ) -> anyhow::Result<(Evidence, Option<Note>)> {
        let (mut evidence, note) = self.evidence_of(transcript, session)?;
        if let Some(projects) = transcript.ancestors().nth(FOLDERS_TO_PROJECTS) {
            evidence.read_subagents(lane::subagent_files(projects, &session.id));
            read_exchanges_of_subagents(projects, session, &mut evidence.exchanges);
        }
        Ok((evidence, note))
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

fn read_exchanges_of_subagents(projects: &Path, session: &Session, exchanges: &mut Exchanges) {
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

fn unless_forgotten(hand: &Hand<'_, ()>, session: &Session) -> anyhow::Result<()> {
    if let Some(why) = lane::forgotten_on_request(hand.state_dir(), &session.id) {
        anyhow::bail!("there is no recap of {}: {why}", session.id);
    }
    Ok(())
}

fn no_trace_of(session: &Session) -> String {
    format!(
        "no recap and no transcript of the session {} was found: give a whole id, as facts list shows it",
        session.id
    )
}

fn print_hand_over(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let session = named(matches);
    unless_forgotten(hand, &session)?;
    let source = match transcript_of(&session)? {
        Some(transcript) => {
            let maker = Maker::by(hand);
            let (recap, evidence, note) =
                maker.looked_at(&transcript, &session, Made::FromItsTranscript)?;
            Source {
                recap,
                in_its_transcript: Some(evidence),
                note,
            }
        }
        None => Source {
            recap: kept_of(hand.state_dir(), &session.app, &session.id)?
                .with_context(|| no_trace_of(&session))?,
            in_its_transcript: None,
            note: Notes::in_state(hand.state_dir()).of(&session)?,
        },
    };
    let note = matches.get_one::<String>(NOTE).map(String::as_str);
    let text = HandOver::of(&source, note, hand)?.to_string();
    hand.show(
        &text,
        &serde_json::json!({
            "session": session.id,
            "app": session.app,
            "made_at": hand.now(),
            "words": text.split_whitespace().count(),
            "text": text,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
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
    unless_forgotten(hand, &session)?;
    let kept = match matches.get_flag(NOW) {
        true => None,
        false => kept_of(hand.state_dir(), &session.app, &session.id)?,
    };
    if let Some(n) = matches.get_one::<u64>(SUBAGENT) {
        return print_report(hand, &session, *n, kept.as_ref());
    }
    let recap = match kept {
        Some(recap) if recap.exchanges.is_none() => Recap {
            exchanges: exchanges_in_its_transcript(hand, &session),
            ..recap
        },
        Some(recap) => recap,
        None => {
            made(hand, &session, Made::FromItsTranscript)?.with_context(|| no_trace_of(&session))?
        }
    };
    hand.show(&recap.to_string(), &serde_json::to_value(&recap)?)?;
    Ok(ExitCode::SUCCESS)
}

fn subagents_now(hand: &Hand<'_, ()>, session: &Session) -> anyhow::Result<Vec<WithItsReport>> {
    let Some(transcript) = transcript_of(session)? else {
        return Ok(Vec::new());
    };
    let (evidence, note) = Maker::by(hand).evidence_with_subagents(&transcript, session)?;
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
    let one = match (found, in_the_recap) {
        (Some(found), Some(kept)) => Some(found.or_as_kept(kept)),
        (None, Some(kept)) => Some(WithItsReport::only_kept(kept, Report::NoLongerKept)),
        (found, None) => found,
    };
    let WithItsReport {
        mut subagent,
        whole_report,
        ..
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
