use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use facts::{About, Counts, Figures, Here, Seen, Sessions, SharedFigure};
use wf::report::EDIT_TOOLS;

use crate::calls::{Call, Calls, Session, StateLog};
use crate::detectors::{DETECTORS, requested};
use crate::everyday::is_everyday;
use crate::friction::hash_of;
use crate::jobs_directory::resolved;
use crate::judged::Findings;
use crate::offers::once_each;
use crate::opened::Picked;
use crate::sample::paths_given;

const NO_STATE_DATABASE: &str = "frictions, tools, checks and jobs asked for, and files edited, as there is no state database here to read the calls of sessions with";

const TOOLS_CALLED: SharedFigure = SharedFigure {
    name: "tools_called",
    says: "Calls of a tool of the repository's harness in a session, over the sessions that called it. of is the tool. Sessions of Codex that no lane started are not read.",
    about_the_person: "which tools of the harness your sessions call, and how often",
    counts: Counts::SpreadOverSessions,
};
const CHECKS_ASKED_FOR: SharedFigure = SharedFigure {
    name: "checks_asked_for",
    says: "Calls of run_check for a check in a session, over the sessions that asked for it. of is the check. Sessions of Codex that no lane started are not read.",
    about_the_person: "which checks your sessions ask for, and how often",
    counts: Counts::SpreadOverSessions,
};
const JOBS_ASKED_FOR: SharedFigure = SharedFigure {
    name: "jobs_asked_for",
    says: "Calls of start_job for a job in a session, over the sessions that asked for it. of is the job. Sessions of Codex that no lane started are not read.",
    about_the_person: "which jobs your sessions start, and how often",
    counts: Counts::SpreadOverSessions,
};
const FILES_EDITED: SharedFigure = SharedFigure {
    name: "files_edited",
    says: "Calls of an edit tool on a file in a session, over the sessions that edited it so. of is the file's path in the repository. Edits by a shell command are not in it, nor are sessions of Codex that no lane started.",
    about_the_person: "which files of the repository your sessions edit, and so what you work on",
    counts: Counts::SpreadOverSessions,
};
const FRICTIONS: SharedFigure = SharedFigure {
    name: "frictions",
    says: "Calls behind a friction in a session, over the sessions that had it. of is the friction's kind and the start of the SHA-256 hash of what recurs, as friction list names it, except that a detour's own name is hashed too. Sessions of Codex that no lane started are not read.",
    about_the_person: "what your sessions do again and again, by a hash that says nothing by itself, but lets someone who guesses the command or file check the guess",
    counts: Counts::SpreadOverSessions,
};

pub const FIGURES: Figures = Figures {
    figures: &[
        TOOLS_CALLED,
        CHECKS_ASKED_FOR,
        JOBS_ASKED_FOR,
        FILES_EDITED,
        FRICTIONS,
    ],
    read,
};

pub(crate) fn ids_of(calls: &Calls, sessions: &Sessions) -> HashMap<Session, String> {
    once_each(&calls.sessions)
        .filter_map(|logged| {
            let session = logged.session;
            let opened = calls.opened.get(&session).map(|opened| opened.id.as_str());
            let id = opened.or_else(|| sessions.session_of_job(session.key.job()?))?;
            Some((session, id.to_owned()))
        })
        .collect()
}

fn read(here: &Here<'_>, seen: &mut Seen<'_>) -> anyhow::Result<()> {
    let state_dir = here.hand.state_dir();
    for needed in [wf::log_path(state_dir), state_dir.join(wf::DATABASE_FILE)] {
        if !needed.try_exists()? {
            seen.lacks(NO_STATE_DATABASE);
            return Ok(());
        }
    }
    let calls = StateLog::open(state_dir)?.calls_picked(
        Picked::Both,
        &here.sessions.opened(None)?,
        None,
        &[],
    )?;
    let ids = ids_of(&calls, here.sessions);
    let trees: Vec<PathBuf> = here.sessions.work_trees().collect();
    let served = lane::served_name("");
    for logged in &calls.sessions {
        let Some(id) = ids.get(&logged.session) else {
            continue;
        };
        for call in &logged.calls {
            if let Some(tool) = call.logged.tool.strip_prefix(&served) {
                seen.count_of(&TOOLS_CALLED, id, About::Tool(tool.to_owned()), 1)?;
            }
            if let Some(asked) = requested(call) {
                let (figure, about) = if asked.tool == lane::RUN_CHECK_TOOL {
                    (&CHECKS_ASKED_FOR, About::Check(asked.name))
                } else {
                    (&JOBS_ASKED_FOR, About::Job(asked.name))
                };
                seen.count_of(figure, id, about, 1)?;
            }
            for file in files_edited(&calls, call, &trees) {
                seen.count_of(&FILES_EDITED, id, About::File(file), 1)?;
            }
        }
    }
    count_frictions(&calls, &ids, seen)
}

fn count_frictions(
    calls: &Calls,
    ids: &HashMap<Session, String>,
    seen: &mut Seen<'_>,
) -> anyhow::Result<()> {
    for detector in DETECTORS {
        let found = Findings::of(detector, calls);
        for (shape, behind) in &found.by_shape {
            if is_everyday(found.kind, shape) {
                continue;
            }
            let mut in_each: BTreeMap<&str, u64> = BTreeMap::new();
            for call in behind {
                if let Some(id) = ids.get(&call.session) {
                    *in_each.entry(id).or_default() += 1;
                }
            }
            let about = About::Friction {
                kind: found.kind.as_str(),
                hash: hash_of(shape),
            };
            for (id, times) in in_each {
                seen.count_of(&FRICTIONS, id, about.clone(), times)?;
            }
        }
    }
    Ok(())
}

fn files_edited(calls: &Calls, call: &Call, trees: &[PathBuf]) -> Vec<String> {
    let tool = call.logged.tool.as_str();
    if !EDIT_TOOLS.contains(&tool) {
        return Vec::new();
    }
    paths_given(tool, &call.logged.input)
        .into_iter()
        .flatten()
        .flatten()
        .map(|path| in_the_repository(&path, calls.directory(call), trees))
        .collect()
}

fn in_the_repository(path: &str, folder: Option<&Path>, trees: &[PathBuf]) -> String {
    let whole = match folder {
        Some(folder) => resolved(&folder.join(path)),
        None => resolved(Path::new(path)),
    };
    trees
        .iter()
        .filter_map(|tree| whole.strip_prefix(tree).ok())
        .min_by_key(|inside| inside.as_os_str().len())
        .unwrap_or(&whole)
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::in_the_repository;

    #[test]
    fn a_path_is_that_in_the_innermost_work_tree_and_one_outside_stays_whole() {
        let trees = ["/w", "/w/.wf/work/unit-1-a1"].map(PathBuf::from);
        let inside =
            |path: &str, folder: &str| in_the_repository(path, Some(Path::new(folder)), &trees);
        for (path, folder, expected) in [
            ("/w/src/a.rs", "/w", "src/a.rs"),
            ("a.rs", "/w/src", "src/a.rs"),
            ("/w/.wf/work/unit-1-a1/src/a.rs", "/w", "src/a.rs"),
            ("../b.rs", "/w/src", "b.rs"),
            ("/elsewhere/src/a.rs", "/w", "/elsewhere/src/a.rs"),
        ] {
            assert_eq!(inside(path, folder), expected, "{path} in {folder}");
        }
    }
}
