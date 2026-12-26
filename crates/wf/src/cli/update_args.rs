use std::path::PathBuf;

pub const UPDATE: &str = "update";
pub const ANSWER_UPDATE: &str = "answer-update";

const ABOUT: &str = "Move this repository to a newer wf: rewrite wf.sh to pin it and show what changed, or with --check only say whether there is a newer one";
const AFTER_HELP: &str = "It reads the pin from the wf.sh at the top of the checkout it runs in, and the SHA256SUMS of the newest release, or of the one --to names, from the place that wf.sh fetches from. It fetches that release's program, which counts only with its checksum, and has it read wf.toml. Nothing is written before that.\n\nThen it prints the change notes after the pinned wf up to the new one, oldest first, and rewrites wf.sh with the checksum for every system of the release. A key of wf.toml that was renamed in between is changed there, and its comments stay. It runs no check and commits nothing: look at the diff and commit it.\n\nIt refuses, and writes nothing, when the new wf cannot use wf.toml, whose mistakes it prints; when the new wf would leave out a tool that sessions have now, which it names with the reason; when the release lacks a system that wf.sh has a checksum for; and when a newer wf already moved this repository's state on, which an older one could not open. Without --to it never goes to an older wf.\n\nIt runs none of the commands in wf.toml, so it needs no wf trust. Nothing else looks for a newer wf.\n\nWith --json it prints one object. answer is checked, with pinned, newest and stands (newest, behind or ahead); nothing_to_move, with pinned and newest; moved, with from, to, systems, notes, renamed, written and not_served, the tools left out both before and after; would_lose_tools, with from, to, notes and lost; or refused, with from, to, notes and why. Each entry of not_served and lost has what and why. The last two answers exit with 1.";
const CHECK: &str = "Only look: say whether a newer wf is released, and change nothing";
const TO: &str =
    "Move to this release, such as 0.3.0, and not to the newest. It may be an older one";

pub fn of_a_pinned_release(update: clap::Command) -> clap::Command {
    update
        .about(ABOUT)
        .after_help(AFTER_HELP)
        .mut_arg("check", |check| check.help(CHECK))
        .mut_arg("to", |to| to.value_name("VERSION").help(TO))
        .mut_arg("queue", |queue| queue.hide(true))
}

#[derive(Debug, clap::Args)]
pub struct AnswerUpdateAsked {
    #[arg(
        long,
        value_name = "NUMBER",
        help = "The latest change note of the wf pinned now"
    )]
    pub after: u32,
    #[arg(long, value_name = "FILE", help = "The SHA256SUMS of this release")]
    pub checksums: PathBuf,
    #[arg(
        long,
        value_name = "URL",
        help = "Where the launcher is to fetch releases from"
    )]
    pub releases: String,
    #[arg(
        long,
        value_name = "FILE",
        help = "The repository's wf.toml, if it has one"
    )]
    pub harness_file: Option<PathBuf>,
}
