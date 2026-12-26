mod here;
mod judged;
mod words;

use std::path::{Path, PathBuf};
use std::time::Duration;

use os::System;
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};
use wf::hook::App;

use self::here::ThisMachine;
use self::judged::{Session, judged, judged_over_ssh};
use self::words::{kills_here, kills_over_ssh};

pub(crate) use self::judged::{matches, name_of};
pub(crate) use self::words::{is_filled_in_by_the_shell, selected_by_pgrep, substituted};

const LONGEST_LOOK: Duration = Duration::from_secs(5);
const SHELL_VAR: &str = "SHELL";
const USUAL_SHELL: &str = "/bin/bash";

pub fn guard() -> Guard {
    Guard {
        name: String::from("killing"),
        stops: Pattern::Where(kills_something),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This may kill the session itself, a job of wf's or a process of someone else's.",
            ),
            instead: String::from("Kill the session's own processes by their ids."),
        },
        examples: Examples {
            stopped: [
                "pkill -f server.js",
                "pkill -A -f server.js",
                "pkill -9 node",
                "sudo pkill -KILL -u www -x node",
                "cd a && killall node",
                "bash -c 'pkill -f server.js'",
                "kill 4242",
                "kill -9 -- -4242",
                "kill -s TERM 4242",
                "kill $(pgrep -f server.js)",
                "kill -9 `pgrep -f server.js`",
                "p=$(pgrep -f server.js); kill $p",
                "pgrep -f server.js | xargs kill",
                "ssh host pkill -f server.js",
                "ssh -p 22 host 'cd a; kill $(pgrep -f server.js)'",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "kill %1",
                "kill $!",
                "kill -9 $!",
                "kill -0 4242",
                "kill -l",
                "pkill -0 -f server.js",
                "pkill -f \"$NAME\"",
                "echo pkill -f x",
                "pgrep -f server.js",
                "git commit -m 'pkill -f server.js'",
                "cat > notes.md <<'EOF'\npkill -f server.js\nEOF",
                "ssh host uptime",
                "docker exec box pkill -f server.js",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(names_what_it_would_hit),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: String::from(
                "This may have ended the session itself, a job of wf's or a process of someone else's.",
            ),
            undo: String::from(
                "A killed process does not come back. Find out what ended, start again what was the session's own, and tell the person of anything else.",
            ),
            next_time: String::from(
                "See whose a process is with ps -o pid,ppid,lstart,args -p ID, and kill only the session's own, each by its id.",
            ),
        })),
        at_git: None,
    }
}

fn kills_something(asked: &Asked<'_>) -> bool {
    !kills_here(&asked.ran_in_folders(), System::HERE).is_empty()
        || !kills_over_ssh(asked.ran()).is_empty()
}

fn names_what_it_would_hit(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    let refused_there = kills_over_ssh(asked.ran()).iter().find_map(judged_over_ssh);
    let kills = kills_here(&asked.ran_in_folders(), System::HERE);
    if kills.is_empty() || refused_there.is_some() {
        return Ok(refused_there);
    }
    let machine = ThisMachine {
        system: System::HERE,
        limit: asked.time_left().unwrap_or(LONGEST_LOOK),
    };
    let event = asked.event();
    let session = Session {
        system: System::HERE,
        app: event.app.session_process().map(|process| process.pid),
        app_program: match event.app {
            App::ClaudeCode => Some("claude"),
            App::Codex => Some("codex"),
            _ => None,
        },
        asker: std::process::id(),
        shell: shell_of_the_session(),
        command: asked.command().unwrap_or_default().to_owned(),
        folder: event.folder.clone(),
        checkouts: [Some(event.folder.as_path()), hand.root().ok()]
            .into_iter()
            .flatten()
            .filter_map(checkout_around)
            .collect(),
        job_prefix: store::Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))
            .ok()
            .map(|store| jobs::name_prefix(&store.id().to_string())),
        factory: wf::executable()?.to_string_lossy().into_owned(),
    };
    judged(&kills, &session, &machine)
}

pub(crate) fn shell_of_the_session() -> String {
    std::env::var(SHELL_VAR).unwrap_or_else(|_| USUAL_SHELL.to_owned())
}

fn checkout_around(folder: &Path) -> Option<PathBuf> {
    let folder = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    folder
        .ancestors()
        .find(|above| above.join(".git").exists())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests;
