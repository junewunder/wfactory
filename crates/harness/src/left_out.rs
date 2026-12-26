use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;

use lane::{LeftOut, MergeToRead, SettledBefore, settled_by_resolvers};
use store::Store;
use wf::anyhow::{self, Context};
use wf::clap::{Arg, ArgMatches, Command};
use wf::{Factory, Hand, Handler, json};

use crate::issue_work::resolvers;

pub const COMMAND: &str = "left-out";
const FAILED: u8 = 1;
const COMMIT: &str = "commit";
const SETTLED_BEFORE_THE_SESSION: &str =
    "before this session, by a resolver or as the same conflict was before";
const SHOWN_TO_A_REVIEW_CHARS: usize = 16_000;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_subcommands(
        Command::new(COMMAND)
            .about("List what one side of a merge had added and the merge's result has nowhere, with the commit that added each line")
            .arg(Arg::new(COMMIT).value_name("COMMIT").help(
                "The merge to read. Left out, it is the merge under way in this directory as its files stand, or HEAD if none is",
            ))
            .after_help("Run it once a merge's conflicts are settled, before or after the commit. Whole functions and tests come first. A line that only moved, to another file too, or changed its white space is not listed, and neither is one that a side removed. A merge that git makes without a conflict lists nothing.\n\nIt is a list to read: most lines in it were reworded or dropped on purpose, and it exits 0 whatever it finds. A file that a resolver of this factory settled is named and not read. Which files those are comes from the steps recorded in this state directory, so in a merge that the stack lander made, or another machine, they are read like any other, except a file that a resolver writes again whole. When this build cannot read the state database, such as one with another schema version, the list is printed all the same and says why those files could not be told apart.\n\nWith --json it prints one object: merge, merged_into, merged_in, functions, lines, unlisted_without_a_conflict and not_read. unlisted_without_a_conflict is true when the result lacks lines that a side had added and git merges the two sides without a conflict. not_read has files, how they were settled, and others_unknown, which is why the files that a resolver settled could not be told apart, or null."),
        FAILED,
        Handler::WithoutStore(run),
        [],
    )
}

fn run(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let dir = std::env::current_dir()?;
    let merge = match matches.get_one::<String>(COMMIT) {
        Some(commit) => MergeToRead::at(&dir, commit)?,
        None => match MergeToRead::under_way(&dir)? {
            Some(merge) => merge,
            None => MergeToRead::at(&dir, "HEAD")?,
        },
    };
    let settled = recorded_in(hand.state_dir(), merge.sides())
        .unwrap_or_else(|why| SettledBefore::unknown(format!("{why:#}")));
    let found = merge.left_out(None, &factorys_resolvers()?, settled)?;
    hand.show(found.to_text().trim_end(), &json!(found))?;
    Ok(ExitCode::SUCCESS)
}

fn recorded_in(state_dir: &Path, sides: [&str; 2]) -> anyhow::Result<SettledBefore> {
    let database = state_dir.join(wf::DATABASE_FILE);
    if !database.try_exists()? {
        return Ok(SettledBefore::by_a_resolver(BTreeSet::new()));
    }
    let store = Store::open_to_read(&database).map_err(|why| match why {
        store::Error::Moved(store::Moved { found, understood }) => anyhow::anyhow!(
            "the state database has schema version {found}, and this build reads version {understood}"
        ),
        why => why.into(),
    })?;
    Ok(settled_by_resolvers(store.sql()?, sides)?)
}

fn factorys_resolvers() -> anyhow::Result<Vec<wf::Resolver>> {
    resolvers().map_err(|why| anyhow::anyhow!("{why}"))
}

pub fn told_to_a_fix() -> String {
    format!(
        "Once you have settled a merge's conflicts, run `cargo run -q -p {} -- {COMMAND}`: it lists what one side had added and the result has nowhere, whole tests first. Put back what was not dropped on purpose.",
        env!("CARGO_PKG_NAME")
    )
}

pub fn told_to_a_review(tree: &Path, staged: &str, handed: &[String]) -> Option<String> {
    match of_the_staged_merge(tree, staged, handed) {
        Ok(found) if found.is_empty() => None,
        Ok(found) => {
            let text = found.to_text();
            let shown = match text.char_indices().nth(SHOWN_TO_A_REVIEW_CHARS) {
                None => text,
                Some((end, _)) => format!(
                    "{}\n(cut here: {} more bytes)",
                    text.get(..end).unwrap_or_default(),
                    text.len() - end
                ),
            };
            Some(shown)
        }
        Err(why) => {
            tracing::warn!(name: "conflict.left_out_unread", why = format!("{why:#}"), "conflict.left_out_unread");
            None
        }
    }
}

fn of_the_staged_merge(tree: &Path, staged: &str, handed: &[String]) -> anyhow::Result<LeftOut> {
    let merge = MergeToRead::staged(tree, staged)?;
    let conflicted = merge
        .conflicted()?
        .context("git merges it without a conflict")?;
    let files: BTreeSet<String> = conflicted
        .into_iter()
        .filter(|file| !handed.contains(file))
        .collect();
    let settled = SettledBefore {
        files,
        how: String::from(SETTLED_BEFORE_THE_SESSION),
        others_unknown: None,
    };
    Ok(merge.left_out(None, &factorys_resolvers()?, settled)?)
}
