use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Arg, ArgAction, ArgMatches, Command};
use jiff::{SignedDuration, Timestamp};
use machines::opened_session::State;
use serde::Serialize;
use store::Store;
use together::{Changed, Note, Notes, Session, Whose};
use tracker::{OpenedSession, ReachedBy};
use wf::Hand;
use wf::first_look::WorkTree;

use crate::command::SESSIONS;
use crate::make::Text;
use crate::recap::{counted, cut_to};

const ALL: &str = "all";
const LONGEST_REQUEST: usize = 80;
const OPEN_WITHOUT_A_KNOWN_PROCESS: SignedDuration = SignedDuration::from_hours(1);
const DAYS_FROM: i64 = 48;

pub fn declare() -> Command {
    Command::new(SESSIONS)
        .about("List the sessions open in this repository, what each was asked and what it has changed")
        .after_help("Prints one line for each session open now, those of one work tree together: the start of what the person first asked, the app, the work tree with the branch checked out there now, when the session last did something, to about a minute, and how many files it has changed that are not committed. A last line counts the sessions of lanes at work and names the command that shows them.\n\nWhat was asked is read from the app's own transcript each time and kept nowhere. It is known for Claude Code and Codex. Passwords and tokens wf knows by their shape, their name or an ignored .env file are written as (hidden).\n\nA session whose process is gone is not open, also when it never said that it ended. Cursor, Copilot CLI and Gemini CLI do not tell wf their process, so a session of theirs counts as open for an hour after it last did something.\n\nWith --json it prints one object: sessions, each with app, session (the id that sessions show takes), started_by (the session that started it, or null), request (null when not known), work_tree, branch, open, started_at, last_active, ended_at and uncommitted (null when not known, else files and perhaps_of_another), and lanes, with sessions and command. It changes nothing.")
        .arg(
            Arg::new(ALL)
                .long(ALL)
                .action(ArgAction::SetTrue)
                .help("Also list the sessions that ended, after the open ones, the newest first"),
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct Uncommitted {
    files: usize,
    perhaps_of_another: usize,
}

#[derive(Debug, Serialize)]
struct Listed {
    app: String,
    session: String,
    started_by: Option<String>,
    request: Option<String>,
    work_tree: PathBuf,
    branch: Option<String>,
    open: bool,
    started_at: Timestamp,
    last_active: Timestamp,
    ended_at: Option<Timestamp>,
    uncommitted: Option<Uncommitted>,
}

struct Tree {
    tree: WorkTree,
    branch: Option<String>,
    uncommitted: Option<BTreeSet<PathBuf>>,
}

struct Trees(BTreeMap<PathBuf, Option<Tree>>);

impl Tree {
    fn at(folder: &Path) -> Option<Tree> {
        let tree = folder.is_dir().then(|| WorkTree::around(folder))??;
        Some(Tree {
            branch: together::branch(&tree).ok().flatten(),
            uncommitted: together::uncommitted(&tree)
                .ok()
                .map(|files| files.into_iter().collect()),
            tree,
        })
    }

    fn still_holds(&self, changed: &Changed) -> bool {
        let is_as_it_left_it =
            together::content_of(&changed.file()).is_ok_and(|now| now == changed.content);
        is_as_it_left_it
            || together::last_commit_of(&self.tree, &changed.path)
                .ok()
                .flatten()
                .is_none_or(|committed| committed.as_second() < changed.at.as_second())
    }
}

impl Trees {
    fn at(&mut self, folder: &Path) -> Option<&Tree> {
        self.0
            .entry(folder.to_path_buf())
            .or_insert_with(|| Tree::at(folder))
            .as_ref()
    }

    fn uncommitted_of(&mut self, note: &Note) -> Option<Uncommitted> {
        let mut surely_its: BTreeMap<PathBuf, bool> = BTreeMap::new();
        for changed in &note.changed {
            let Some(tree) = self.at(&changed.work_tree) else {
                continue;
            };
            let file = changed.file();
            if tree.uncommitted.as_ref()?.contains(&file) && tree.still_holds(changed) {
                let is_its = !matches!(changed.whose, Whose::OneOf(_));
                *surely_its.entry(file).or_default() |= is_its;
            }
        }
        Some(Uncommitted {
            files: surely_its.len(),
            perhaps_of_another: surely_its.values().filter(|its| !**its).count(),
        })
    }
}

fn is_open(session: &OpenedSession, now: Timestamp) -> bool {
    session.state == State::Open
        && match session.process {
            Some(process) => process.still_runs(),
            None => now.duration_since(session.seen_at) < OPEN_WITHOUT_A_KNOWN_PROCESS,
        }
}

pub fn ago(since: Timestamp, now: Timestamp) -> String {
    let minutes = now.duration_since(since).as_mins();
    let hours = minutes / 60;
    if minutes < 1 {
        String::from("just now")
    } else if hours < 1 {
        format!("{minutes}m ago")
    } else if hours < DAYS_FROM {
        format!("{hours}h {}m ago", minutes % 60)
    } else {
        format!("{} days ago", hours / 24)
    }
}

impl Uncommitted {
    fn in_words(self) -> String {
        let files = counted(self.files as u64, "file");
        match self.perhaps_of_another {
            0 => format!("{files} uncommitted"),
            perhaps => format!("{files} uncommitted, {perhaps} perhaps changed by another session"),
        }
    }
}

impl Listed {
    fn last_heard(&self) -> Timestamp {
        self.ended_at.unwrap_or(self.last_active)
    }

    fn row(&self, now: Timestamp) -> [String; 5] {
        let when = match (self.open, self.ended_at) {
            (true, _) => format!("active {}", ago(self.last_active, now)),
            (false, Some(ended)) => format!("ended {}", ago(ended, now)),
            (false, None) => format!("gone, last active {}", ago(self.last_active, now)),
        };
        let tree = self.work_tree.display();
        [
            self.request.as_ref().map_or_else(
                || String::from("request not known"),
                |asked| format!("\"{asked}\""),
            ),
            self.app.clone(),
            match &self.branch {
                Some(branch) => format!("{tree} on {branch}"),
                None if self.work_tree.is_dir() => format!("{tree} on no branch"),
                None => format!("{tree}, which is gone"),
            },
            when,
            self.uncommitted.map_or_else(
                || String::from("changed files not known"),
                Uncommitted::in_words,
            ),
        ]
    }
}

fn lanes_at_work(store: &mut Store) -> anyhow::Result<usize> {
    let os = jobs::job_runner()?;
    Ok(lane::count_sessions_running(store, &*os)?)
}

pub fn request_of(session: &Session, state_dir: &Path, text: &Text) -> Option<String> {
    if lane::forgotten_on_request(state_dir, &session.id).is_some() {
        return None;
    }
    let asked = together::first_asked(session).ok().flatten()?;
    Some(cut_to(&text.on_one_line(&asked), LONGEST_REQUEST))
}

fn listed(
    opened: Vec<OpenedSession>,
    state_dir: &Path,
    now: Timestamp,
) -> anyhow::Result<Vec<Listed>> {
    let mut trees = Trees(BTreeMap::new());
    let folders: BTreeSet<&Path> = opened
        .iter()
        .map(|session| session.checkout.as_path())
        .filter(|folder| folder.is_dir())
        .collect();
    let text = Text::near(folders);
    let notes = Notes::in_state(state_dir);
    let mut listed = Vec::new();
    for session in opened {
        let open = is_open(&session, now);
        let named = Session {
            app: session.app,
            id: session.session,
        };
        let forgotten = lane::forgotten_on_request(state_dir, &named.id).is_some();
        let request = request_of(&named, state_dir, &text);
        let uncommitted = match notes.of(&named) {
            Ok(Some(note)) => trees.uncommitted_of(&note),
            Ok(None) if !forgotten && session.reached_by.includes(ReachedBy::Hooks) => {
                Some(Uncommitted {
                    files: 0,
                    perhaps_of_another: 0,
                })
            }
            Ok(None) | Err(_) => None,
        };
        let tree = trees.at(&session.checkout);
        listed.push(Listed {
            app: named.app,
            session: named.id,
            started_by: session.parent,
            request,
            branch: tree.and_then(|tree| tree.branch.clone()),
            work_tree: tree.map_or(session.checkout, |tree| tree.tree.folder().to_path_buf()),
            open,
            started_at: session.started_at,
            last_active: session.seen_at,
            ended_at: session.ended_at,
            uncommitted,
        });
    }
    Ok(listed)
}

fn cannot_read(database: &Path, error: store::Error) -> anyhow::Error {
    let database = database.display();
    match error {
        store::Error::Moved(_) => anyhow::anyhow!(
            "{database} is in the form of another build of wf, and sessions only reads, so it did not convert it: run the build that this repository's sessions use, or a command of this build that writes, such as tracker list, which converts the state or says why it must wait"
        ),
        error => anyhow::Error::new(error).context(format!("cannot read {database}")),
    }
}

pub fn store_to_read(hand: &Hand<'_, ()>) -> anyhow::Result<Store> {
    let database = hand.state_dir().join(wf::DATABASE_FILE);
    anyhow::ensure!(
        database.exists(),
        "there is no factory state in {}, so no session is on record there: run this in the factory's checkout or name its state directory with --state-dir",
        hand.state_dir().display()
    );
    Store::open_to_read(&database).map_err(|error| cannot_read(&database, error))
}

pub fn list(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let now = hand.now();
    let mut store = store_to_read(hand)?;
    let all = matches.get_flag(ALL);
    let mut opened = tracker::opened_sessions(store.sql()?)?;
    opened.retain(|session| all || is_open(session, now));
    let (mut sessions, mut ended): (Vec<Listed>, Vec<Listed>) =
        listed(opened, hand.state_dir(), now)?
            .into_iter()
            .partition(|session| session.open);
    sessions.sort_by(|one, other| {
        (&one.work_tree, other.last_active).cmp(&(&other.work_tree, one.last_active))
    });
    ended.sort_by_key(|session| std::cmp::Reverse(session.last_heard()));
    let mut lines = Vec::new();
    if sessions.is_empty() {
        lines.push(String::from("no session is open in this repository"));
    }
    sessions.extend(ended);
    if !sessions.is_empty() {
        let rows: Vec<[String; 5]> = sessions.iter().map(|session| session.row(now)).collect();
        lines.push(wf::table(&rows));
    }
    let of_lanes = lanes_at_work(&mut store)?;
    let factory = wf::executable()?.to_string_lossy().into_owned();
    let command = lane::shell_join(&[factory, String::from("status")]);
    if of_lanes > 0 {
        let at_work = counted(of_lanes as u64, "session");
        lines.push(format!("{at_work} of lanes at work: {command}"));
    }
    hand.show(
        &lines.join("\n"),
        &serde_json::json!({
            "sessions": sessions,
            "lanes": {"sessions": of_lanes, "command": command},
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}
