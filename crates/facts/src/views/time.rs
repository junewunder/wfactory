use std::process::ExitCode;

use clap::{Arg, ArgMatches, Command};
use jiff::SignedDuration;
use wf::{Hand, json};

use super::{
    LIMIT, SINCE, and_more, folders, limit_arg, refuse_the_forgotten, since, since_arg,
    transcripts_arg,
};
use crate::sessions::Sessions;
use crate::time::{Divided, Part, SessionTime, all_of};
use crate::view::View;

const SESSION: &str = "session";
const UNSURE: &str = ", unsure";

pub const fn view() -> View {
    View {
        declare: command,
        run,
    }
}

fn command() -> Command {
    Command::new("time")
        .about("Show where the time of a session or a period went: the model, commands, checks and jobs, and waiting for a person or to be woken")
        .arg(
            Arg::new(SESSION)
                .value_name("ID")
                .conflicts_with(SINCE)
                .help("One session, by its id as facts list shows it. Without it, every session with an event in the period that no lane started: the factory's spent command, where it has one, shows the time of a lane's units"),
        )
        .arg(since_arg(
            "7d",
            "Only sessions with an event this recent, such as 12h or 30d. Each is counted whole, from its first event",
        ))
        .arg(limit_arg("How many shapes of commands to print. --json always has them all"))
        .arg(transcripts_arg())
        .after_help("Each second from a session's first event to its last, those of its subagents too, belongs to one part. When two things run at once, the part listed first gets it: the model, checks and jobs of the factory, commands, other tools, waiting for a person, waiting to be woken. So two subagents at work count once, and a command that runs in the background while the model works counts for the model.\n\nA check is one the factory names, asked for with a tool of the factory or run as its command in the shell. Waiting for a person is the time before the first prompt and after a turn, until a person writes, and a question, a plan or a call they refused before it ran. What a subagent waits for between its turns is not counted. How long a person took to allow a call is not in a transcript, and counts for that call. Waiting to be woken is the time until a program goes on with the session, such as the notice that a background task ended. Not accounted for is the time of a call that never got a result before the session went on, and any stretch of more than an hour in which the model was to answer and nothing came: the app was likely closed or the machine asleep.\n\nA gap is the time between one event and the next, whichever part it belongs to. Those of more than an hour are left out of the second column.\n\nThe shape of a command is its programs, subcommands and flags without their values. Of a call that runs several, those that only read, such as tail, are left out if any other is there. Its time is the length of each such call added up, also of those in the background, which end when the session was told so. Added up, commands can take longer than the session lasted.\n\nA part is unsure when an event beside it has no time. Subagents of Codex are not read.")
}

fn in_words(seconds: i64) -> String {
    format!("{:#}", SignedDuration::from_secs(seconds))
}

fn percent(seconds: i64, of: i64) -> String {
    match (seconds * 100).checked_div(of) {
        None => String::from("-"),
        Some(0) if seconds > 0 => String::from("<1%"),
        Some(share) => format!("{share}%"),
    }
}

fn counted(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn parts(time: &Divided) -> String {
    let mut rows = vec![["PART", "TIME", "WITHOUT GAPS OVER 1H", "SHARE"].map(String::from)];
    let shown = Part::ALL
        .into_iter()
        .filter_map(|part| Some((part, time.parts.get(&part)?)))
        .filter(|(_, spent)| spent.seconds > 0 || spent.unsure);
    rows.extend(shown.map(|(part, spent)| {
        let unsure = if spent.unsure { UNSURE } else { "" };
        [
            part.in_words().to_owned(),
            format!("{}{unsure}", in_words(spent.seconds)),
            format!("{}{unsure}", in_words(spent.seconds_without_long_gaps)),
            percent(spent.seconds, time.seconds),
        ]
    }));
    rows.push([
        String::from("total"),
        in_words(time.seconds),
        in_words(time.seconds_without_long_gaps),
        percent(time.seconds, time.seconds),
    ]);
    wf::table(&rows)
}

fn commands(time: &Divided, limit: usize) -> String {
    let mut rows = vec![["TIME", "SESSIONS", "CALLS", "COMMAND"].map(String::from)];
    rows.extend(time.commands.iter().take(limit).map(|shape| {
        let unknown = match shape.calls_of_unknown_length {
            0 => String::new(),
            unknown => format!(", {unknown} of unknown length"),
        };
        [
            in_words(shape.seconds),
            shape.sessions.to_string(),
            format!("{}{unknown}", shape.calls),
            shape.shape.clone(),
        ]
    }));
    format!(
        "Commands that took the most time, each with its own length\n{}{}",
        wf::table(&rows),
        and_more(time.commands.len(), limit)
    )
}

fn words(head: &str, time: &Divided, limit: usize) -> String {
    let mut words = format!("{head}\n\n{}", parts(time));
    if time.events_without_a_time > 0 {
        words.push_str(&format!(
            "\n{} no time: the parts beside are unsure",
            counted(time.events_without_a_time, "event has", "events have")
        ));
    }
    if time.broken_lines > 0 {
        words.push_str(&format!(
            "\n{} could not be read",
            counted(time.broken_lines, "line", "lines")
        ));
    }
    if !time.commands.is_empty() {
        words.push_str(&format!("\n\n{}", commands(time, limit)));
    }
    words
}

fn head_of(session: &SessionTime) -> String {
    match session.first_event.zip(session.last_event) {
        Some((first, last)) => format!(
            "session {} took {}, from {first:.0} to {last:.0}",
            session.session,
            in_words(session.time.seconds)
        ),
        None => format!(
            "session {} has no event with a time, so how long it took is unknown",
            session.session
        ),
    }
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let sessions = Sessions::find(hand, &folders(asked))?;
    let limit = usize::try_from(asked.get_one::<u32>(LIMIT).copied().unwrap_or_default())?;
    let (head, timed) = match asked.get_one::<String>(SESSION) {
        Some(session) => {
            refuse_the_forgotten(&sessions, session)?;
            let Some(timed) = sessions.time_of(session)? else {
                anyhow::bail!(
                    "no session {session} has a transcript of this checkout, and only a transcript tells where the time went: facts list shows the sessions, and --transcripts DIR reads one more folder"
                );
            };
            (head_of(&timed), vec![timed])
        }
        None => {
            let since = since(asked, hand)?;
            let timed = sessions.times_of_opened(since)?;
            let head = match timed.as_slice() {
                [] => format!(
                    "no session that no lane started has an event since {since:.0}: --since AGO looks further back"
                ),
                timed => format!(
                    "{} with an event since {since:.0}",
                    counted(timed.len() as u64, "session", "sessions")
                ),
            };
            (head, timed)
        }
    };
    let all = all_of(&timed);
    let words = match timed.as_slice() {
        [] => head,
        _ => words(&head, &all, limit),
    };
    hand.show(&words, &json!({"sessions": timed, "all": all}))?;
    Ok(ExitCode::SUCCESS)
}
