mod forget;
mod kept;
mod list;
mod show;

use std::path::PathBuf;

use clap::{Arg, ArgAction, ArgMatches, value_parser};

use crate::kept::Keeping;
use crate::view::View;

pub use self::forget::forget_the_old;

pub const fn views<K: Keeping>() -> [View; 4] {
    [
        list::VIEW,
        show::VIEW,
        kept::view::<K>(),
        forget::view::<K>(),
    ]
}

const TRANSCRIPTS: &str = "transcripts";

fn transcripts_arg() -> Arg {
    Arg::new(TRANSCRIPTS)
        .long(TRANSCRIPTS)
        .value_name("DIR")
        .action(ArgAction::Append)
        .value_parser(value_parser!(PathBuf))
        .help("Also read the .jsonl transcripts in this folder and every folder below it, such as those of a removed worktree under ~/.claude/projects. Give it again for more folders")
}

fn size_in_words(bytes: u64) -> String {
    const KIB: u64 = 1 << 10;
    const MIB: u64 = 1 << 20;
    if bytes < MIB {
        format!("{} KiB", bytes.div_ceil(KIB))
    } else {
        format!("{}.{} MiB", bytes / MIB, bytes % MIB * 10 / MIB)
    }
}

fn where_the_apps_keep_theirs() -> String {
    let claudes = lane::default_projects_dir().map_or_else(
        || String::from("its projects folder"),
        |projects| projects.display().to_string(),
    );
    format!(
        "Claude Code keeps its own transcripts in {claudes}, and T3 Code its threads in {} under its home. wf deletes none of those",
        lane::T3_STORE
    )
}

fn folders(asked: &ArgMatches) -> Vec<PathBuf> {
    asked
        .get_many::<PathBuf>(TRANSCRIPTS)
        .unwrap_or_default()
        .cloned()
        .collect()
}
