mod kept;
mod sender;
mod telling;

use std::process::ExitCode;
use std::time::Duration;

use clap::{Arg, ArgMatches, Command};
use jiff::Timestamp;
use machines::opened_session::State;
use store::Store;
use together::Session;
use tracker::{OpenedSession, ReachedBy};
use wf::hook::{Answer, Event, Handler, Moment, StateDir};
use wf::{Factory, Hand};

pub use self::kept::{KEPT_FOR, WORDS};
use self::kept::{Word, Words};
use self::sender::Sender;
use self::telling::{
    drops_the_note_of_its_call, ends_a_noted_call, is_a_telling_call, notes_who_tells,
};
use crate::command::{ID, id};
use crate::listed::{ago, request_of, store_to_read};
use crate::make::Text;
use crate::recap::minute;

pub const WORD_LEFT: &str = "word left for the session";
const TELL: &str = "tell";
const TEXT: &str = "text";
const AN_ANSWER_IS_GIVEN_WITHIN: Duration = Duration::from_millis(50);

pub fn declare() -> Command {
    Command::new(TELL)
        .about("Leave word for another open session, in any app, which reads it at its next step")
        .after_help("The session gets the text once, with the next tool call, prompt or stop at which its app takes text from a hook, and is told who left it: the session that ran this command, with its request and id, or a terminal when no session did. Where wf cannot tell, it says that. The text is marked as not coming from the person.\n\nA session that is idle gets it when it goes on, and the answer says since when it has been quiet. One that has ended is refused. A lane's session is refused too, with the command that reaches it. Text nobody read within a week is dropped. It is deleted once it is read, and the log keeps who left it, for whom and how long it was, never the text.")
        .arg(id().help("The id of the session that shall read it, as sessions --json shows it"))
        .arg(
            Arg::new(TEXT)
                .value_name("TEXT")
                .required(true)
                .help("What it should know, such as \"I am done with the parser, it is yours\"; at most 8 KiB"),
        )
}

pub fn brings_what_was_left(factory: Factory) -> Factory {
    factory.on_hook_where(
        WORD_LEFT,
        is_concerned_by,
        Handler::WithoutStoreAndHearsRefusals {
            answers: bring_or_note,
            call_was_refused: drops_the_note,
        },
    )
}

fn is_concerned_by(event: &Event, state_dir: &StateDir) -> bool {
    let of_a_lane = event.step.is_some() || std::env::var_os(lane::WF_UNIT).is_some();
    if of_a_lane || event.session.is_empty() {
        return false;
    }
    is_a_telling_call(event)
        || state_dir.find().is_ok_and(|dir| {
            let words = Words::in_state(&dir);
            (matches!(event.moment, Moment::SessionStarts(_)) && words.has_any())
                || ends_a_noted_call(&words, event)
                || (can_read_now(event) && words.has_some_for(&Session::of(event)))
        })
}

fn can_read_now(event: &Event) -> bool {
    event.subagent.is_none() && event.agent_can_be_told_now()
}

fn bring_or_note(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let words = Words::in_state(hand.state_dir());
    notes_who_tells(&words, event, hand.now())?;
    let has_time = || {
        hand.time_left_to_answer()
            .is_none_or(|left| left > AN_ANSWER_IS_GIVEN_WITHIN)
    };
    let session = Session::of(event);
    let brought = if can_read_now(event) && words.has_some_for(&session) {
        words.bring(&session, hand.now(), has_time)?
    } else {
        Vec::new()
    };
    if matches!(event.moment, Moment::SessionStarts(_)) {
        words.drop_the_unread_or_log(hand.now());
    }
    Ok(match brought.is_empty() {
        true => Answer::Nothing,
        false => Answer::ForAgent(brought.join("\n\n")),
    })
}

fn drops_the_note(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<()> {
    drops_the_note_of_its_call(&Words::in_state(hand.state_dir()), event)
}

fn found(store: &Store, id: &str) -> anyhow::Result<Option<OpenedSession>> {
    let mut named = tracker::opened_sessions(store.sql()?)?;
    named.retain(|opened| opened.session == id);
    named.sort_by_key(|opened| (opened.state == State::Open, opened.seen_at));
    Ok(named.pop())
}

fn why_nothing_is_on_record(id: &str, hand: &Hand<'_, ()>) -> anyhow::Result<String> {
    let factory = wf::executable()?.to_string_lossy().into_owned();
    let command = |args: &[&str]| {
        let words = args.iter().map(|arg| (*arg).to_owned());
        lane::shell_join(
            &std::iter::once(factory.clone())
                .chain(words)
                .collect::<Vec<_>>(),
        )
    };
    Ok(
        match facts::unit_a_lanes_session_ran_for(hand.state_dir(), id)? {
            Some(unit) => format!(
                "session {id} is a lane's, on unit {unit}, and is told through its unit: {} TEXT",
                command(&["tracker", TELL, &unit.to_string()])
            ),
            None => format!(
                "no session {id} is on record here: give a whole id, as {} shows it",
                command(&["--json", "sessions"])
            ),
        },
    )
}

fn why_it_reads_no_more(to: &OpenedSession, now: Timestamp) -> Option<String> {
    let id = &to.session;
    let at = |when: Timestamp| format!("{} ({})", minute(when), ago(when, now));
    if let Some(ended) = to.ended_at.filter(|_| to.state == State::Ended) {
        return Some(format!(
            "session {id} ended at {}, so it reads nothing more",
            at(ended)
        ));
    }
    let is_gone = to.state != State::Open || to.process.is_some_and(|its| !its.still_runs());
    if is_gone {
        return Some(format!(
            "session {id} is gone: its process ended without saying so, and it was last active at {}",
            at(to.seen_at)
        ));
    }
    (!to.reached_by.includes(ReachedBy::Hooks)).then(|| {
        format!("no hook of session {id} has ever run, so nothing would bring it the text: ask the person to pass it on")
    })
}

pub fn tell(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let given = |name: &str| matches.get_one::<String>(name).map_or("", String::as_str);
    let (id, text) = (given(ID), given(TEXT));
    let (now, state_dir) = (hand.now(), hand.state_dir());
    tracker::check_message(text)?;
    if let Some(why) = lane::forgotten_on_request(state_dir, id) {
        anyhow::bail!("nothing is kept for session {id}: {why}");
    }
    let store = store_to_read(hand)?;
    let Some(to) = found(&store, id)? else {
        anyhow::bail!(why_nothing_is_on_record(id, hand)?);
    };
    if let Some(why) = why_it_reads_no_more(&to, now) {
        anyhow::bail!(why);
    }
    let words = Words::in_state(state_dir);
    let word = Word {
        from: Sender::of_this_command(&store, &words, (id, state_dir), now)?,
        to: Session {
            app: to.app.clone(),
            id: to.session.clone(),
        },
        at: now,
        text: text.to_owned(),
    };
    words.leave(&word)?;
    words.drop_the_unread_or_log(now);
    let request = request_of(&word.to, state_dir, &Text::near([to.checkout.as_path()]));
    let asked = request
        .as_ref()
        .map_or_else(String::new, |asked| format!(", asked \"{asked}\""));
    let drops_at = now + KEPT_FOR;
    hand.show(
        &format!(
            "Left for {} session {id}{asked}. It waits until that session's next step. The session has been quiet since {} ({}). If it is not read by {}, it is dropped.",
            to.app,
            minute(to.seen_at),
            ago(to.seen_at, now),
            minute(drops_at)
        ),
        &serde_json::json!({
            "from": word.from,
            "to": {"app": to.app, "session": to.session, "request": request},
            "length": word.length(),
            "quiet_since": to.seen_at,
            "dropped_if_unread_at": drops_at,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}
