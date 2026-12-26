use std::collections::BTreeSet;

use crate::ask;
use anyhow::bail;
use clap::{ArgMatches, Command, FromArgMatches, Subcommand};
use instructions::{App, beside_code};
use jiff::SignedDuration;
use serde_json::{Value, json};
use wf::{Factory, Hand};

use crate::checkout::{InCheckout, files_in, in_checkout, tree_around};
use crate::given::ForUnits;
use crate::guide::{Guide, Read};
use crate::limits::{Limits, never_given_together};
use crate::{NAME, names, personal, used};

const HISTORY_NOT_CHECKED: &str = "History was not checked, since this clone does not have all of it: a path that a commit moved or removed is listed as unsure. Get the rest with git fetch --unshallow, or in a workflow check out with fetch-depth: 0";

#[derive(Subcommand)]
enum GuideCommand {
    #[command(
        about = "List this checkout's guides, what calls for each and the questions nothing answered",
        after_help = "A guide is guides/NAME.md in any folder of the repository. Its paths are globs relative to the folder that holds guides. It begins with a line +++, then cue = \"One line on when it applies.\" and paths = [\"src/**\"], words = [\"some words\"], commands = [\"git worktree add\"], reads = [\"vendor/**\"], finished = { changed = [\"web/**\"], untouched = [\"mobile/**\"] } or failed = { check = \"tests\", output = \"some text it printed\" }, one or more of them, then another line +++ and a body of at most 200 words. A line reason = \"...\" beside the cue may say why no check can hold what the guide asks. A line quotes = [{ file = \"src/a.rs\", words = \"words that stand there\" }] names what the guide leans on: guides check fails once the words leave the file, which is named relative to the folder that holds guides. Line breaks and runs of spaces do not count.\n\nInstead of a body, a line from = \"docs/a.md#a-heading\" beside the cue names a document, or with # and a heading's anchor as GitHub makes it, one section of it, relative to the folder that holds guides. A session gets that text as it stands in the checkout. Of a text over 200 words it gets the path, the first paragraph and the headings, and is told to read it before it goes on. One guide may give each of several areas its document: below the cue write [[areas]], paths = [\"src/**\"] and from = \"docs/a.md\" for each. Each area is listed, and given once, on its own.\n\nA session gets the body once in each context, after it first edits a file there under the paths. One a person opened also gets it after a shell command that changed such a file, and with a message the person typed that says one of the words. Words count whole and in their order, in any case, but not as part of a longer name such as target/release, nor in a code block, a quote or a pasted log. With commands, a session gets it after a shell command that ran one of those programs with those first arguments in the folder that holds guides or below it, also behind a cd, a wrapper such as sudo, or git -C, and not when the words are only text, as in echo or grep. A program written with a slash, such as ./release.sh, is that file relative to the folder that holds guides, run from anywhere, also with sh. With reads, whose globs are written as in paths, a session gets it after it reads such a file with its app's read tool or in the shell, such as with cat or a grep that names the file, or enters a folder with cd whose files they match. A search of a folder is no read. A guide with several of these comes once, at the first that matches. With finished, a session gets it when it is about to finish and changed a file under changed and none under untouched: one a person opened at its stop, which it holds once, and a lane's before its work is handed in, where the first submit with done is refused once. A lane's session that submits through the shell, or runs in Codex without hooks, is not reminded. With failed, a session gets it at the end of the answer in which run_check or job tells it that a check or a job failed: one with the name under check, one that printed the text under output on one line anywhere in its whole output, or, with both, one of that name that printed it. A pass and a run with no verdict bring nothing. No hook is needed for it. A subagent's call counts as its parent's here. For anything else a subagent has a context of its own, and a compaction starts a new one. A guide that is not whole is not listed: guides check says why.\n\nA session gets at most 400 words of guides at one moment and 1500 in one context, unless its factory sets LIMITS in its guides::ForUnits. When more apply, those that fit are given whole, the closest first: the one whose paths or reads leave the least of the file's path open, and among equals by file name. Each of the others is named once in a context, by its cue and its file, and is given whole at a later moment that calls for it and has room. At the finish it is named and does not hold the session again. What ask_guides answered counts towards the 1500 and is never held back.\n\nWhere the factory gives instructions kept beside the code, such as services/a/AGENTS.md or a rules file with paths, they are listed after the guides, each with the paths it is about and the apps it is written for. A session gets one, on the same terms as a guide with paths, only where its own app does not load it, the outermost first. The files at the top of the repository are never given, and a session in Copilot CLI or Gemini CLI gets none. A factory gives them by calling guides::register_for with guides::WithInstructions<U>, where U is what it would pass otherwise, such as guides::EveryGuide; they go to a unit's session whatever guides U chose for it.\n\nThe questions listed after the guides are those a session asked with the tool ask_guides, where the factory offers it, and no passage answered: they are the guides that are missing. One that a guide here would answer now is left out. ask_guides matches words, so a page under many headings answers better than a few long sections.\n\nGuides of your own stay out of the repository: put them in wf/guides in $XDG_CONFIG_HOME, or in ~/.config where that is not set. A file wf/guides/NAME.md there is for every repository, and wf/guides/HOST/OWNER/REPO/NAME.md, such as wf/guides/github.com/ada/toy/NAME.md, for the one whose remote origin is at that address, in lowercase and without .git, wherever its checkouts are. guides list --personal names both folders. They are written as the others are, but their paths and from are relative to the top of the checkout. Only sessions a person opened on this machine get them, never one the harness started, in a lane or to settle a conflict. They come after the repository's guides, introduced as that person's preference, and count towards the same limits. The log keeps the guide's name and none of its text. They are listed apart, with what is wrong with them, and --json leaves them out without --personal. wf writes nothing there."
    )]
    List {
        #[arg(
            long,
            help = "Show your own guides also with --json, and name the folders they are read from"
        )]
        personal: bool,
    },
    #[command(
        about = "Say what is wrong with this checkout's guides, also what they name that is gone, and fail if anything is",
        after_help = "Run it in the gate: a session is given the other guides and hears nothing of one that is wrong. It warns, and does not fail, when the guides that apply to one file by their paths are too long to be given together.\n\nOf what a guide names, its code spans and links are checked, and no code block. Where from names a document, the whole of it is checked, or the whole section, also where a session is given only its first paragraph. A path fails when git's history held it and it is gone now, and the message gives the new path where git saw it move. A link to a file that is not here fails too, as does a quote whose words left their file. A path is looked for from the guide's folder and from each folder above it. A path that is not here and was never committed, or that git ignores now, is listed as unsure and fails nothing: it may be an output, an example or a placeholder. A clone without its whole history says so, and lists what it cannot tell as unsure. In a workflow, check out with fetch-depth: 0.\n\nOf commands, just RECIPE, cargo xtask VERB and a script run through npm, pnpm or yarn are checked, by reading the justfiles, the package.json files and the sources of xtask, and none is run. Every justfile and package.json of the repository counts. A verb counts as there while a source of xtask has it as a text or as the name of a variant. A recipe, a script or a verb whose whole file was removed, in any folder, fails when some commit had it there. Without run, a word after pnpm or yarn may be a program a package brings, so it fails only when it once was a script. In an instruction file, which may be copied from elsewhere, a recipe or a script fails only when this repository once had it. Other commands are not checked.\n\nA person's own guides are not looked at, so they never fail a gate: guides list says what is wrong with them."
    )]
    Check {
        #[arg(
            long,
            help = "Check in the same way what the instruction files name, such as AGENTS.md, CLAUDE.md, rules and skills. wf report instructions lists them"
        )]
        instructions: bool,
    },
    #[command(
        about = "Show which attempts were offered each guide, which opened it and how often it was delivered",
        after_help = "An attempt counts once per guide, across all its sessions. A Read or a shell command that reads or searches the gathered guide file counts as an open. This includes commands passed to sh, bash or zsh with -c or -lc. Each delivery, by a hook or with the answer about a failure, counts separately, even when the attempt had no offer, and also in a session with no unit. A guide the log names and this checkout does not have is shown without its cue. A person's own guides are left out."
    )]
    Used {
        #[arg(
            long,
            value_name = "DURATION",
            value_parser = wf::parse_report_window,
            help = "Limit offers, opens and deliveries to the last DURATION, such as 2h or 7d"
        )]
        since: Option<SignedDuration>,
    },
}

pub fn register<U: ForUnits>(factory: Factory) -> Factory {
    factory.command(
        GuideCommand::augment_subcommands(
            Command::new(NAME)
                .about("List and check the repository's guides, and report on their use"),
        )
        .subcommand_required(true),
        run::<U>,
    )
}

fn run<U: ForUnits>(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    match GuideCommand::from_arg_matches(matches)? {
        GuideCommand::List { personal } => list(U::GIVES_INSTRUCTIONS, personal, hand),
        GuideCommand::Check { instructions } => check(U::LIMITS, instructions, hand),
        GuideCommand::Used { since } => used::show(since, U::GIVES_INSTRUCTIONS, hand),
    }
}

fn list(gives_instructions: bool, asked_for_personal: bool, hand: &Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?;
    let InCheckout { guides, faults } = in_checkout(root)?;
    let beside_code = if gives_instructions {
        beside_code(root)?
    } else {
        Vec::new()
    };
    let mut human: Vec<String> = guides.iter().map(in_words).collect();
    if !faults.is_empty() {
        human.push(String::from(
            "Something is wrong with the guides here: guides check says what",
        ));
    }
    if !beside_code.is_empty() {
        human.push(String::from(
            "Instructions beside the code, given to a session whose app does not load them:",
        ));
        human.extend(beside_code.iter().map(|it| {
            let apps: Vec<String> = it.read_by.iter().map(App::to_string).collect();
            format!(
                "  {} ({} words)\n    paths: {}\n    written for: {}",
                it.path,
                it.words,
                it.about.join(", "),
                apps.join(", ")
            )
        }));
    }
    let missing = ask::missing(hand.state_dir(), &guides)?;
    if !missing.is_empty() {
        human.push(String::from("Questions nothing here answered:"));
        human.extend(missing.iter().map(|missing| {
            let times = if missing.asked == 1 { "time" } else { "times" };
            format!("  {} (asked {} {times})", missing.question, missing.asked)
        }));
    }
    let mut json = json!({ "guides": with_their_files(&guides), "instructions": beside_code, "faults": faults, "not_found": missing });
    if personal::the_harness_started_it(None) {
        if asked_for_personal {
            bail!(
                "a session the harness started does not get a person's own guides, nor their list: leave out --personal"
            );
        }
    } else {
        let tree = tree_around(root)?;
        let Read { guides, faults } = personal::kept_for(&tree)?;
        if asked_for_personal || !guides.is_empty() || !faults.is_empty() {
            human.push(String::from(
                "Your own, which only sessions you open on this machine get:",
            ));
            human.extend(guides.iter().map(in_words));
            human.extend(faults.iter().map(|fault| format!("Not given: {fault}")));
        }
        if asked_for_personal {
            let every_repo = personal::for_every_repo();
            let this_repo = personal::for_this_repo(&tree)?;
            human.push(format!("Read for every repo: {}", every_repo.display()));
            human.push(match &this_repo {
                Some(folder) => format!("Read for this repo: {}", folder.display()),
                None => String::from(
                    "Read for this repo: no folder, since no remote named origin says which repo it is",
                ),
            });
            json["personal"] = json!({
                "guides": with_their_files(&guides),
                "faults": faults,
                "every_repo": every_repo,
                "this_repo": this_repo,
            });
        }
    }
    hand.show(&human.join("\n"), &json)
}

fn with_their_files(guides: &[Guide]) -> Vec<Value> {
    guides
        .iter()
        .map(|guide| json!({ "file": guide.file(), "guide": guide }))
        .collect()
}

fn in_words(guide: &Guide) -> String {
    let mut lines = vec![format!(
        "{} ({})\n  {}",
        guide.cue,
        guide.name,
        guide.file().display()
    )];
    lines.extend(
        guide
            .every_cue()
            .map(|(key, written)| format!("  {key}: {}", written.join(", "))),
    );
    lines.extend(guide.finished.iter().map(|finished| {
        format!(
            "  finished: changed {}; untouched {}",
            finished.changed.join(", "),
            finished.untouched.join(", ")
        )
    }));
    lines.extend(
        guide
            .failed
            .iter()
            .map(|failed| format!("  failed: {}", failed.in_words())),
    );
    lines.extend(guide.from.iter().map(|from| format!("  from: {from}")));
    lines.extend(
        guide
            .quotes
            .iter()
            .map(|quote| format!("  quotes: {}", quote.in_words())),
    );
    lines.extend(
        guide
            .reason
            .iter()
            .map(|reason| format!("  reason: {reason}")),
    );
    lines.join("\n")
}

fn check(limits: Limits, with_instructions: bool, hand: &Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?;
    let InCheckout { guides, mut faults } = in_checkout(root)?;
    let tree = tree_around(root)?;
    let mut texts = names::of_guides(&tree, &guides)?;
    let instructions = if with_instructions {
        names::of_instructions(&tree)?
    } else {
        Vec::new()
    };
    let instruction_files = instructions.len();
    texts.extend(instructions);
    let files_here = files_in(&tree)?;
    let found = names::judge(&tree, &files_here, &texts, &guides)?;
    faults.extend(found.stale);
    let mut besides = Vec::new();
    if !found.history_is_whole {
        besides.push(String::from(HISTORY_NOT_CHECKED));
    }
    if !faults.is_empty() {
        faults.extend(besides);
        bail!("{}", faults.join("\n"));
    }
    if !found.unsure.is_empty() {
        besides.push(String::from("Unsure, and no fault:"));
        besides.extend(
            found
                .unsure
                .iter()
                .map(|it| format!("  {}: {}: {}", it.file, it.name, it.why)),
        );
    }
    let files: BTreeSet<_> = guides.iter().map(Guide::file).collect();
    let count = files.len();
    let warnings = never_given_together(&guides, &files_here, limits);
    let mut human = format!("Nothing is wrong with the guides here, {count} in all");
    let mut json = json!({
        "guides": count,
        "warnings": warnings,
        "unsure": found.unsure,
        "history_checked": found.history_is_whole,
    });
    if with_instructions {
        human.push_str(&format!(
            ", nor with what the instruction files name, {instruction_files} in all"
        ));
        json["instructions"] = json!(instruction_files);
    }
    let mut lines = vec![human];
    lines.extend(warnings.iter().map(|it| format!("Warning: {it}")));
    lines.extend(besides);
    hand.show(&lines.join("\n"), &json)
}
