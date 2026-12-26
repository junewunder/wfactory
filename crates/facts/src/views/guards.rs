use std::process::ExitCode;

use clap::{ArgMatches, Command};
use jiff::SignedDuration;
use wf::{Hand, json};

use super::{counted, folders, since, since_arg, transcripts_arg};
use crate::guards::{self, CALLS_LOOKED_AT, Followed, OfAGuard, Then};
use crate::view::View;

pub const fn view() -> View {
    View {
        declare: command,
        run,
    }
}

fn command() -> Command {
    Command::new("guards")
        .about("Show for each guard in how many sessions it fired, what the session did next, and what that cost")
        .arg(since_arg("40d", "Only what happened this recently, such as 7d"))
        .arg(transcripts_arg())
        .after_help(format!("Reads the guard.fired events of the log and what the session called next in its Claude Code transcript. It changes no guard, keeps nothing and prints no words of a session.\n\nA guard watched a session when wf's hooks ran in it. The log need not tell this of a session wf started, for a lane or its review, where every call was let through. So each such session of Claude Code is taken as watched, which is right where the checkout has wf's hooks. One of Codex counts only when the log has a hook of it, and so does a review that a session asked for, since the log has no id for those. One a pack gained later watched only the sessions since. When the factory's own code gained a guard is not recorded, so sessions from before are counted for it too.\n\nWhat followed is judged on the next {CALLS_LOOKED_AT} calls of the same session or subagent, and the first that fits decides:\n- same again: the very same call\n- worked around: the guard fired again on another form of it, the session ran the same thing openly in another form, or a script or inline code that the session wrote and ran holds it\n- followed: a tool, program, flag, setting or file that the guard named, with any arguments (a program counts as named in code marks, after run or use, or before what it takes), or the same command without the part the guard stopped where the guard says to leave it out\n- something else: none of these\nThis is read from words, so a script that builds its command from pieces, one the session did not write, or one started through anything but a shell, an interpreter or uv, is not seen. A guard's words now are held against calls of then.\n\nA guard that git's own hooks ask is held against the call that ran the git command. A later commit or push that git's hook let through is no way around it, but one that leaves the hooks out is. Such a hook has no session to name when a person or a session wf started commits or pushes: those calls are counted apart, under no known session, and in no other column.\n\nRefused calls did not run, but for a git command, which ran and was stopped by git's hook. A warning did not stop its call, and a call a person was asked about ran if they let it, so each is a row of its own. A guard set to only watch told nobody, so its calls are only counted. Not known is a session without a transcript here, such as one of Codex, or a guard's call that is not found in the transcript, such as a commit from a command left running.\n\nUntil back counts from a refused call to the first that ran and is what decided, or, for something else, the first that ran.\n\nQuiet hook is the median time of wf's hook before calls on which this guard did not fire, with the number of such calls. All guards run in that one hook. Claude Code writes the time down only when a hook said something, so most quiet calls have none.\n\nA guard that fired just once in {} sessions or more, and in more of them than twice, is one to teach earlier.", guards::MANY_SESSIONS))
}

fn or_dash(figure: Option<impl ToString>) -> String {
    figure.map_or_else(|| String::from("-"), |figure| figure.to_string())
}

fn sessions_of(guard: &OfAGuard) -> Vec<String> {
    let hook = &guard.hook_when_it_did_not_fire;
    vec![
        guard.guard.clone(),
        or_dash(guard.sessions_watched),
        guard.sessions_fired_in.to_string(),
        guard.sessions_fired_in_twice_or_more.to_string(),
        guard.calls_only_watched.to_string(),
        guard.calls_of_no_known_session.to_string(),
        or_dash(
            hook.median_ms
                .map(|ms| format!("{ms} ms over {}", hook.calls)),
        ),
    ]
}

fn followed_in(guard: &OfAGuard) -> impl Iterator<Item = Vec<String>> {
    guard.by_answer.iter().map(|(answered, followed)| {
        let Followed {
            calls,
            then,
            median_calls_until_back,
            median_seconds_until_back,
        } = followed;
        let mut row = vec![
            guard.guard.clone(),
            answered.in_words().to_owned(),
            calls.to_string(),
        ];
        row.extend(Then::ALL.map(|which| or_dash(then.get(&which))));
        row.push(or_dash(*median_calls_until_back));
        row.push(or_dash(median_seconds_until_back.map(|seconds| {
            format!("{:#}", SignedDuration::from_secs(seconds.cast_signed()))
        })));
        row
    })
}

fn headed(columns: &[&str], rows: impl Iterator<Item = Vec<String>>) -> String {
    let columns = columns.iter().map(|column| (*column).to_owned()).collect();
    wf::table(&[columns].into_iter().chain(rows).collect::<Vec<_>>())
}

fn in_words(guards: &[OfAGuard]) -> String {
    if guards.is_empty() {
        return String::from(
            "this factory declares no guard, and none fired in this period: --since AGO looks further back",
        );
    }
    let mut parts = vec![headed(
        &[
            "GUARD",
            "SESSIONS WATCHED",
            "FIRED IN",
            "TWICE OR MORE IN",
            "CALLS ONLY WATCHED",
            "CALLS OF NO KNOWN SESSION",
            "QUIET HOOK",
        ],
        guards.iter().map(sessions_of),
    )];
    if guards.iter().any(|guard| !guard.by_answer.is_empty()) {
        parts.push(format!(
            "What the session did within {CALLS_LOOKED_AT} calls\n{}",
            headed(
                &[
                    "GUARD",
                    "IT",
                    "CALLS",
                    "FOLLOWED",
                    "SAME AGAIN",
                    "WORKED AROUND",
                    "SOMETHING ELSE",
                    "NO CALL AFTER",
                    "NOT KNOWN",
                    "CALLS UNTIL BACK",
                    "TIME UNTIL BACK",
                ],
                guards.iter().flat_map(followed_in),
            )
        ));
    }
    let to_teach: Vec<String> = guards
        .iter()
        .filter(|guard| guard.teach_earlier)
        .map(|guard| {
            format!(
                "  {}: fired once each in {}",
                guard.guard,
                counted(guard.sessions_fired_in_once)
            )
        })
        .collect();
    if !to_teach.is_empty() {
        parts.push(format!(
            "Teach earlier, such as in the instructions or a guide, since each session learns it anew:\n{}",
            to_teach.join("\n")
        ));
    }
    parts.join("\n\n")
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let guards = guards::since(hand, &folders(asked), since(asked, hand)?)?;
    hand.show(&in_words(&guards), &json!({ "guards": guards }))?;
    Ok(ExitCode::SUCCESS)
}
