use std::process::ExitCode;

use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use wf::Hand;

use super::{folders, transcripts_arg};
use crate::search::{Asked, Wanted, find};
use crate::sessions::Sessions;
use crate::view::View;

const WORDS: &str = "words";
const FILE: &str = "file";
const COMMIT: &str = "commit";
const ISSUE: &str = "issue";

pub const fn view() -> View {
    View {
        declare: command,
        run,
    }
}

fn command() -> Command {
    let option =
        |name: &'static str, value: &'static str| Arg::new(name).long(name).value_name(value);
    Command::new("find")
        .about("Find the past session where something was done, by what was asked, a file, a commit or an issue")
        .arg(
            Arg::new(WORDS)
                .value_name("WORDS")
                .action(ArgAction::Append)
                .help("Words to look for, in any order and case. Each matches where a word begins, so greet finds greeting"),
        )
        .arg(option(FILE, "PATH").help("Only sessions whose edit tools changed this file: its path, or the end of one"))
        .arg(option(COMMIT, "COMMIT").help("Only sessions that made this commit"))
        .arg(option(ISSUE, "ISSUE").help("Only sessions about this issue: 12, OWNER/REPO#12 or its address"))
        .group(
            ArgGroup::new("wanted")
                .args([WORDS, FILE, COMMIT, ISSUE])
                .multiple(true)
                .required(true),
        )
        .arg(transcripts_arg())
        .after_help("Looks in what a person typed, the agent's last message of each turn, the names of the files its edit tools changed and the subjects of the commits it made. What a session read, and what its commands printed, is never searched or shown. Sessions with more of the words come first, then those where a person typed them, then those with them in a file's name or a commit, then the newest. Prints the first 10, and --json all.\n\nA session is about an issue when a person or the agent named it, a commit's subject does, or a lane's unit came from it. A lane's session has no words typed by a person, so its unit's title stands as its request. A commit is known from what git printed, or from this repository's history when git was told to be quiet. A file that only a shell command changed is not known.\n\nThe session that asks is left out, as are those forgotten with facts forget. The index is in search-index in the state directory, readable only by the user who created it, and facts forget removes a session from it. Passwords and tokens wf knows by their shape, their name or an ignored .env file are written there as (hidden). The first search reads every transcript, and later ones only what was appended. A session whose transcript the app deleted is still found, and its result says that its text is gone.")
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let text = |name: &str| asked.get_one::<String>(name).map(String::as_str);
    let wanted = Wanted {
        words: asked
            .get_many::<String>(WORDS)
            .unwrap_or_default()
            .map(String::as_str)
            .collect(),
        file: text(FILE),
        commit: text(COMMIT),
        issue: text(ISSUE),
    };
    let root = hand.root()?;
    let asked_for = Asked::of(&wanted, root)?;
    let sessions = Sessions::find(hand, &folders(asked))?;
    let found = find(&asked_for, &sessions, root, hand.state_dir())?;
    hand.show(&found.in_words(), &serde_json::to_value(&found)?)?;
    Ok(ExitCode::SUCCESS)
}
