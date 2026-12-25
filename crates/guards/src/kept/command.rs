use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command, FromArgMatches, Subcommand};
use wf::{Factory, Hand, SignedDuration, json};

use super::{Branch, COMMAND, Copy, drop_old, drop_one, find, list, restore, restore_branches};
use crate::git::top_or_git_folder_of;

const EVERY: SignedDuration = SignedDuration::from_hours(1);

#[derive(Subcommand)]
enum Kept {
    #[command(
        about = "List the copies, oldest first, each with when it was made, its checkout, session, command, files and branches",
        after_help = "Every work tree of one repository lists the same copies. A line under not kept names what the command removed and no copy holds, such as files git ignores. A line that begins with branch names one that a restore makes again, with its last commit. The guard reads the command's own text, so what a script or an alias discards is in no copy. With --json it prints an array of objects with the fields id, at, checkout, session, command, not_kept, commits, branches, made_again_with and files."
    )]
    List {
        #[arg(
            long,
            value_name = "DIR",
            help = "The checkout whose repository to look in [default: the one around the current directory]"
        )]
        checkout: Option<PathBuf>,
    },
    #[command(
        about = "Write a copy's files back as they were, staged content into the index and the rest into the work tree, and make its branches again",
        after_help = "It writes nothing at all when a file changed since and that change is not committed. A file that is already as it was in the copy is left alone. What was deleted when the copy was made is not deleted again. A branch whose name is taken by another commit gets a number after its name, and with a PATH no branch is made. The copy stays until it is dropped."
    )]
    Restore {
        #[arg(value_name = "ID", help = "The copy, as kept list names it")]
        id: String,
        #[arg(
            value_name = "PATH",
            help = "Only these files or folders, from the top of the checkout as kept list shows them"
        )]
        paths: Vec<PathBuf>,
        #[arg(
            long,
            value_name = "DIR",
            help = "The checkout to write into. It is needed when the copy holds files of another one than that around the current directory"
        )]
        checkout: Option<PathBuf>,
    },
    #[command(about = "Drop a copy now instead of 14 days after it was made")]
    Drop {
        #[arg(value_name = "ID", help = "The copy, as kept list names it")]
        id: String,
        #[arg(
            long,
            value_name = "DIR",
            help = "The checkout whose repository to look in [default: the one around the current directory]"
        )]
        checkout: Option<PathBuf>,
    },
}

pub fn register(factory: Factory) -> Factory {
    let command = Command::new(COMMAND)
        .about("The uncommitted files and the commits wf kept before a git command discarded them, and the way to get them back")
        .subcommand_required(true)
        .arg_required_else_help(true);
    factory
        .command(Kept::augment_subcommands(command), run)
        .every("drop-old-kept-copies", EVERY, |hand| {
            hand.root()
                .and_then(|top| drop_old(top, hand.now()))
                .map_err(|error| format!("{error:#}"))
        })
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let top = |checkout: Option<PathBuf>| -> anyhow::Result<PathBuf> {
        let top = match checkout {
            Some(folder) => top_or_git_folder_of(&folder)?,
            None => top_or_git_folder_of(&std::env::current_dir()?)?,
        };
        drop_old(&top, hand.now())?;
        Ok(top)
    };
    match Kept::from_arg_matches(matches)? {
        Kept::List { checkout } => hand.show_rows(&list(&top(checkout)?)?, in_words),
        Kept::Restore {
            id,
            paths,
            checkout,
        } => {
            let names_a_checkout = checkout.is_some();
            let top = top(checkout)?;
            let copy = find(&top, &id)?;
            let is_of_another =
                !copy.files.is_empty() && top.to_string_lossy() != copy.before.checkout;
            if !names_a_checkout && is_of_another {
                if let Some(command) = &copy.before.made_again_with
                    && !Path::new(&copy.before.checkout).exists()
                {
                    anyhow::bail!(
                        "copy {id} was made in {}, a work tree that was removed. Make it again with {command}, then pass --checkout with that folder",
                        copy.before.checkout
                    );
                }
                anyhow::bail!(
                    "copy {id} was made in {}, not here: pass --checkout with that folder to write it there, or with {} to write it here",
                    copy.before.checkout,
                    top.display()
                );
            }
            let restored = if copy.files.is_empty() && paths.is_empty() {
                Vec::new()
            } else {
                restore(&top, &copy, &paths)?
            };
            let branches = if paths.is_empty() {
                restore_branches(&top, &copy)?
            } else {
                Vec::new()
            };
            let files = restored.iter().map(|file| format!("  {}", file.display()));
            let named: Vec<String> = files.chain(branches.iter().map(branch_line)).collect();
            hand.show(
                &format!("restored in {}:\n{}", top.display(), named.join("\n")),
                &json!({
                    "checkout": top.to_string_lossy(),
                    "files": lossy(&restored),
                    "branches": branches,
                }),
            )
        }
        Kept::Drop { id, checkout } => {
            drop_one(&top(checkout)?, &id)?;
            hand.show(&format!("dropped copy {id}"), &json!({"dropped": id}))
        }
    }
}

fn lossy(files: &[PathBuf]) -> Vec<String> {
    files
        .iter()
        .map(|file| file.to_string_lossy().into_owned())
        .collect()
}

fn branch_line(branch: &Branch) -> String {
    format!("  branch {} at {}", branch.name, branch.commit)
}

fn in_words(copy: &Copy) -> String {
    let before = &copy.before;
    let mut lines = vec![
        format!("{}  {}  {}", copy.id, copy.at, before.checkout),
        format!("  session {}", before.session),
        format!("  before {}", before.command.replace('\n', "\n         ")),
    ];
    lines.extend(
        copy.files
            .iter()
            .map(|file| format!("    {}", file.display())),
    );
    let branches = before.branches.iter();
    lines.extend(branches.map(|branch| format!("  {}", branch_line(branch))));
    if let Some(command) = &before.made_again_with {
        lines.push(format!("  its work tree was to be removed. If it is gone, make it again before a restore: {command}"));
    }
    if !before.not_kept.is_empty() {
        lines.push(format!("  not kept: {}", before.not_kept.join(", ")));
    }
    lines.join("\n")
}
