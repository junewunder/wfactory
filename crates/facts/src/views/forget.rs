use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use jiff::{SignedDuration, Timestamp};
use wf::{Hand, json};

use super::{folders, size_in_words, transcripts_arg, where_the_apps_keep_theirs};
use crate::kept::{Forgot, Keeping, Which, forget, places};
use crate::sessions::Sessions;
use crate::view::View;

pub const fn view<K: Keeping>() -> View {
    View {
        declare: command,
        run: run::<K>,
    }
}

const SESSION: &str = "session";
const OLDER_THAN: &str = "older-than";
const ALL: &str = "all";
const DRY_RUN: &str = "dry-run";

fn command() -> Command {
    Command::new("forget")
        .about("Remove what facts kept lists of the sessions named, the old ones or all")
        .arg(
            Arg::new(SESSION)
                .long(SESSION)
                .value_name("ID")
                .action(ArgAction::Append)
                .help("Forget this session, by its id in facts list. Give it again for more"),
        )
        .arg(
            Arg::new(OLDER_THAN)
                .long(OLDER_THAN)
                .value_name("AGO")
                .value_parser(wf::parse_report_window)
                .help("Forget each session of which nothing this recent is kept, such as 30d"),
        )
        .arg(
            Arg::new(ALL)
                .long(ALL)
                .action(ArgAction::SetTrue)
                .help("Forget every session of which something is kept"),
        )
        .group(
            ArgGroup::new("which")
                .args([SESSION, OLDER_THAN, ALL])
                .required(true),
        )
        .arg(
            Arg::new(DRY_RUN)
                .long(DRY_RUN)
                .action(ArgAction::SetTrue)
                .help("Say what would go and remove nothing"),
        )
        .arg(transcripts_arg())
        .after_help("A forgotten session is left out of facts list for good, and nothing more is copied from it, also when it goes on. Its id stays in a list for that. When a session goes by its age and only its facts and the search index hold something of it, those go and the session is not forgotten: while its transcript is there, the next facts list and facts find read it again. A session that holds a unit, waits with one or still runs is not forgotten: naming one is refused, and the other two leave it and say why. The same holds for every earlier session of a unit that is claimed or waits, since the unit goes on from what they handed in.\n\nPrompts and the words the log quotes go for a whole unit when any of its sessions is forgotten, since a prompt quotes what earlier sessions of the unit handed in. If a unit that still has work to do gets another session later, it is told of them from the state database and those words are kept again until a later facts forget. The same holds for why the factory's sender refuses a message about a question of a forgotten session, if it is tried again. A reading that is forgotten counts as invalid and says so, and its grade goes with it. The output of a lane that has ended goes whole when any session that ran meanwhile is forgotten; that of a lane that still runs goes at the first facts forget after it ended. What another session quoted in calls or output of its own stays until that session is forgotten. Calls copied from a T3 Code thread go with any session of that thread, since the log does not say which made them.\n\nThe log is written anew without the rows, which gives their space back and needs free disk space of about twice its size. Lanes and sessions that write to the log wait meanwhile, some seconds for a log of a few hundred MB. A run that was cut off, or that another reader of the log kept from ending, is finished by the next one, whatever it is asked to forget.")
}

fn run<K: Keeping>(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let sessions = Sessions::find(hand, &folders(asked))?;
    let which = which(asked, hand)?;
    if let Which::Named(named) = &which {
        for session in named {
            let known = sessions.knows(session)
                || sessions.forgotten_since(session).is_some()
                || is_kept::<K>(session, hand)?;
            if !known {
                anyhow::bail!(
                    "nothing is kept of a session {session}, and no transcript of this checkout has that id: facts list shows the ids, and --transcripts DIR reads one more folder"
                );
            }
        }
    }
    let now = (!asked.get_flag(DRY_RUN)).then(|| hand.now());
    let forgot = forget(hand.state_dir(), places::<K>(), &which, now)?;
    let transcripts: Vec<PathBuf> = forgot
        .sessions
        .iter()
        .filter_map(|session| sessions.transcript_of(session))
        .map(PathBuf::from)
        .collect();
    let mut shown = serde_json::to_value(&forgot)?;
    shown["transcripts_not_deleted"] = json!(transcripts);
    hand.show(&in_words(&forgot, &transcripts), &shown)?;
    Ok(ExitCode::SUCCESS)
}

fn is_kept<K: Keeping>(session: &String, hand: &Hand<'_, ()>) -> anyhow::Result<bool> {
    for place in places::<K>() {
        let held = (place.count)(hand.state_dir())?;
        if held.iter().any(|held| held.sessions.contains(session)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn which(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<Which> {
    if let Some(age) = asked.get_one::<SignedDuration>(OLDER_THAN) {
        return Ok(Which::SilentSince(before(hand.now(), *age)?));
    }
    if asked.get_flag(ALL) {
        return Ok(Which::Every);
    }
    let named: BTreeSet<String> = asked
        .get_many::<String>(SESSION)
        .unwrap_or_default()
        .cloned()
        .collect();
    Ok(Which::Named(named))
}

fn before(now: Timestamp, age: SignedDuration) -> anyhow::Result<Timestamp> {
    now.checked_sub(age)
        .with_context(|| format!("{age:#} ago is before any time wf can name"))
}

fn in_words(forgot: &Forgot, transcripts: &[PathBuf]) -> String {
    let (done, removed) = if forgot.dry_run {
        ("would forget", "would go")
    } else {
        ("forgot", "removed")
    };
    let mut lines = vec![format!("{done} {} sessions", forgot.sessions.len())];
    for from in &forgot.from {
        let without_an_id = match from.sessions_without_an_id {
            0 => String::new(),
            more => format!(" and {more} without an id"),
        };
        lines.push(format!(
            "  {}: {} of {} sessions{without_an_id} {removed}",
            from.place,
            size_in_words(from.bytes),
            from.sessions,
        ));
    }
    for left in &forgot.left_alone {
        let session = left.session.as_deref().unwrap_or("without an id");
        lines.push(format!("left session {session}: {}", left.why));
    }
    lines.push(where_the_apps_keep_theirs());
    lines.extend(
        transcripts
            .iter()
            .map(|path| format!("  not deleted: {}", path.display())),
    );
    lines.join("\n")
}

pub fn forget_the_old<K: Keeping>(hand: &mut Hand<'_>) -> Result<(), String> {
    let Some(age) = K::FORGET_AFTER else {
        return Ok(());
    };
    let now = hand.now();
    before(now, age)
        .and_then(|since| {
            let which = Which::SilentSince(since);
            forget(hand.state_dir(), places::<K>(), &which, Some(now))
        })
        .map(|_| ())
        .map_err(|error| format!("{error:#}"))
}
