use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, bail};
use serde_json::json;
use wf::clap::{Arg, ArgAction, ArgMatches, Command};
use wf::first_look::{WorkTree, changed_before_each};
use wf::hook::App;
use wf::{Hand, Handler};

use super::plan::{Planned, plan};
use super::{Move, MovedFile, Stays};
use crate::kept::Folder;
use crate::note::{Notes, Session};

const MOVE_OUT: &str = "move-out";
const SESSION: &str = "session";
const DRY_RUN: &str = "dry-run";
const LEAVE_SHARED: &str = "leave-shared";

pub fn move_out_command() -> (Command, Handler) {
    let command = Command::new(MOVE_OUT)
        .about("Move one session's uncommitted changes out of this checkout into a branch and work tree of their own")
        .after_help("Commits the files the session changed, new and deleted ones included, to a new branch from the current head, makes a work tree for it beside this checkout and checks that it holds exactly those files. Only then are they put back here to what the head has. Nothing is pushed, and no other file here is written. What the session had staged of its files is no longer staged here.\n\nWhich files are the session's comes from what wf saw change while its calls ran. A file another session changed too, that was changed before the session began or may have been, or that something else changed after it, is named and nothing is moved, unless --leave-shared is given. Files git ignores stay.\n\nIf it is stopped on the way, run it again: it finishes the same move, and makes the branch and work tree again if they are gone. A file that changes here meanwhile is left as it is. A session still open is told its new folder at its next call.\n\nWith --json it prints one object with session, path, branch, moved (a list of paths) and stayed (each with path and why). With --dry-run, path and branch are null.")
        .arg(
            Arg::new(SESSION)
                .value_name("SESSION")
                .required(true)
                .help("The session's id, as facts list shows it"),
        )
        .arg(
            Arg::new(DRY_RUN)
                .long(DRY_RUN)
                .action(ArgAction::SetTrue)
                .help("List what would move and what would stay, and change nothing"),
        )
        .arg(
            Arg::new(LEAVE_SHARED)
                .long(LEAVE_SHARED)
                .action(ArgAction::SetTrue)
                .help("Leave files that are not the session's alone where they are, and move the rest"),
        );
    (command, Handler::WithoutStore(move_out))
}

fn session_named(id: &str, state_dir: &Path) -> anyhow::Result<Session> {
    let mut named = Notes::in_state(state_dir)
        .all()?
        .into_iter()
        .map(|note| note.session)
        .filter(|session| session.id == id);
    match (named.next(), named.next()) {
        (Some(session), None) => Ok(session),
        (Some(one), Some(other)) => bail!(
            "{} and {} both have a session {id}, so it cannot be told whose changes to move",
            one.app,
            other.app
        ),
        (None, _) => {
            bail!("wf saw no session {id} change a file: give a whole id, as facts list shows it")
        }
    }
}

fn move_out(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let id = matches
        .get_one::<String>(SESSION)
        .map_or("", String::as_str);
    let is_dry = matches.get_flag(DRY_RUN);
    let session = session_named(id, hand.state_dir())?;
    let folder = Folder::of(hand.state_dir());
    let _only_one_at_a_time = folder.lock_moves()?;
    let begun = Move::those_of(&folder, &session)?
        .into_iter()
        .find(|begun| begun.state.is_under_way());
    if let Some(mut begun) = begun {
        if is_dry {
            let first = "An earlier move-out was stopped on the way. Run without --dry-run to finish it. It moves";
            let what = What {
                moved: &begun.files,
                stayed: &begun.stays,
                made: None,
            };
            return show(first, &session, &what, hand);
        }
        begun.finish(&folder)?;
        return show_done(&begun, hand);
    }
    let root = hand.root()?;
    let tree =
        WorkTree::around(root).with_context(|| format!("{} is in no work tree", root.display()))?;
    let app = app_of(&session)?;
    let planned = plan(&folder, hand.state_dir(), &session, tree, &|files| {
        changed_before_each(hand, app, &session.id, files)
    })?;
    if is_dry {
        let what = What {
            moved: &planned.moves,
            stayed: &planned.stays,
            made: None,
        };
        let first = if planned.stays.is_empty() || matches.get_flag(LEAVE_SHARED) {
            "Would move"
        } else {
            "Without --leave-shared nothing would move. With it, it would move"
        };
        return show(first, &session, &what, hand);
    }
    refuse_what_cannot_move(&planned, &session, matches.get_flag(LEAVE_SHARED))?;
    let mut moved = planned.commit(&session)?;
    moved.keep(&folder.lock()?)?;
    moved.finish(&folder)?;
    show_done(&moved, hand)
}

fn app_of(session: &Session) -> anyhow::Result<App> {
    use wf::clap::ValueEnum;
    App::from_str(&session.app, false)
        .map_err(|_| anyhow::anyhow!("wf knows no app named {}", session.app))
}

fn refuse_what_cannot_move(
    planned: &Planned,
    session: &Session,
    leave_shared: bool,
) -> anyhow::Result<()> {
    let checkout = planned.tree.folder().display();
    if !planned.stays.is_empty() && !leave_shared {
        bail!(
            "nothing was moved, since these files are not the changes of {} alone:\n{}\nGive --{LEAVE_SHARED} to leave them in {checkout} and move the rest",
            session.id,
            lines_of(&planned.stays)
        );
    }
    if planned.moves.is_empty() {
        let why = if planned.stays.is_empty() {
            String::from("has no uncommitted change that wf saw it make")
        } else {
            format!("has only these, which stay:\n{}", lines_of(&planned.stays))
        };
        bail!("nothing to move: in {checkout} {} {why}", session.id);
    }
    Ok(())
}

fn lines_of(stays: &[Stays]) -> String {
    let lines: Vec<String> = stays
        .iter()
        .map(|stays| format!("  {}: {}", stays.path.0.display(), stays.why))
        .collect();
    lines.join("\n")
}

struct What<'a> {
    moved: &'a [MovedFile],
    stayed: &'a [Stays],
    made: Option<&'a Move>,
}

fn show_done(moved: &Move, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let what = What {
        moved: &moved.files,
        stayed: &moved.stays,
        made: Some(moved),
    };
    show("Moved", &moved.session, &what, hand)
}

fn show(
    first: &str,
    session: &Session,
    what: &What<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<ExitCode> {
    let files = what.moved.len();
    let noun = if files == 1 { "file" } else { "files" };
    let mut said = vec![format!("{first} {files} {noun} of {}:", session.id)];
    said.extend(
        what.moved
            .iter()
            .map(|file| format!("  {}", file.path.0.display())),
    );
    if !what.stayed.is_empty() {
        said.push(String::from("Not moved out of here:"));
        said.push(lines_of(what.stayed));
    }
    if let Some(made) = what.made {
        said.push(format!("Work tree: {}", made.folder.display()));
        said.push(format!("Branch: {}", made.branch));
    }
    let stayed: Vec<_> = what
        .stayed
        .iter()
        .map(|stays| json!({"path": stays.path, "why": stays.why}))
        .collect();
    let moved: Vec<_> = what.moved.iter().map(|file| &file.path).collect();
    hand.show(
        &said.join("\n"),
        &json!({
            "session": session.id,
            "path": what.made.map(|made| made.folder.display().to_string()),
            "branch": what.made.map(|made| &made.branch),
            "moved": moved,
            "stayed": stayed,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}
