use std::collections::BTreeSet;

use crate::ask;
use anyhow::bail;
use clap::{ArgMatches, Command, FromArgMatches, Subcommand};
use instructions::{App, beside_code};
use jiff::SignedDuration;
use serde_json::json;
use wf::{Factory, Hand};

use crate::checkout::{InCheckout, files_in, in_checkout, tree_around};
use crate::given::ForUnits;
use crate::guide::Guide;
use crate::limits::{Limits, never_given_together};
use crate::{NAME, used};

#[derive(Subcommand)]
enum GuideCommand {
    #[command(
        about = "List this checkout's guides, what calls for each and the questions nothing answered",
        after_help = "A guide is guides/NAME.md in any folder of the repository. Its paths are globs relative to the folder that holds guides. It begins with a line +++, then cue = \"One line on when it applies.\" and paths = [\"src/**\"], words = [\"some words\"], finished = { changed = [\"web/**\"], untouched = [\"mobile/**\"] } or failed = { check = \"tests\", output = \"some text it printed\" }, one or more of them, then another line +++ and a body of at most 200 words. A line reason = \"...\" beside the cue may say why no check can hold what the guide asks.\n\nInstead of a body, a line from = \"docs/a.md#a-heading\" beside the cue names a document, or with # and a heading's anchor as GitHub makes it, one section of it, relative to the folder that holds guides. A session gets that text as it stands in the checkout. Of a text over 200 words it gets the path, the first paragraph and the headings, and is told to read it before it goes on. One guide may give each of several areas its document: below the cue write [[areas]], paths = [\"src/**\"] and from = \"docs/a.md\" for each. Each area is listed, and given once, on its own.\n\nA session gets the body once in each context, after it first edits a file there under the paths. One a person opened also gets it after a shell command that changed such a file, and with a message the person typed that says one of the words. Words count whole and in their order, in any case, but not as part of a longer name such as target/release, nor in a code block, a quote or a pasted log. With finished, a session gets it when it is about to finish and changed a file under changed and none under untouched: one a person opened at its stop, which it holds once, and a lane's before its work is handed in, where the first submit with done is refused once. A lane's session that submits through the shell, or runs in Codex without hooks, is not reminded. With failed, a session gets it at the end of the answer in which run_check or job tells it that a check or a job failed: one with the name under check, one that printed the text under output on one line anywhere in its whole output, or, with both, one of that name that printed it. A pass and a run with no verdict bring nothing. No hook is needed for it. A subagent's call counts as its parent's here. For anything else a subagent has a context of its own, and a compaction starts a new one. A guide that is not whole is not listed: guides check says why.\n\nA session gets at most 400 words of guides at one moment and 1500 in one context, unless its factory sets LIMITS in its guides::ForUnits. When more apply, those that fit are given whole, the closest first: the one whose paths leave the least of the file's path open, and among equals by file name. Each of the others is named once in a context, by its cue and its file, and is given whole at a later moment that calls for it and has room. At the finish it is named and does not hold the session again. What ask_guides answered counts towards the 1500 and is never held back.\n\nWhere the factory gives instructions kept beside the code, such as services/a/AGENTS.md or a rules file with paths, they are listed after the guides, each with the paths it is about and the apps it is written for. A session gets one, on the same terms as a guide with paths, only where its own app does not load it, the outermost first. The files at the top of the repository are never given, and a session in Copilot CLI or Gemini CLI gets none. A factory gives them by calling guides::register_for with guides::WithInstructions<U>, where U is what it would pass otherwise, such as guides::EveryGuide; they go to a unit's session whatever guides U chose for it.\n\nThe questions listed after the guides are those a session asked with the tool ask_guides, where the factory offers it, and no passage answered: they are the guides that are missing. One that a guide here would answer now is left out. ask_guides matches words, so a page under many headings answers better than a few long sections."
    )]
    List,
    #[command(
        about = "Say what is wrong with this checkout's guides, and fail if anything is",
        after_help = "Run it in the gate: a session is given the other guides and hears nothing of one that is wrong. It warns, and does not fail, when the guides that apply to one file by their paths are too long to be given together."
    )]
    Check,
    #[command(
        about = "Show which attempts were offered each guide, which opened it and how often it was delivered",
        after_help = "An attempt counts once per guide, across all its sessions. A Read or a shell command that reads or searches the gathered guide file counts as an open. This includes commands passed to sh, bash or zsh with -c or -lc. Each delivery, by a hook or with the answer about a failure, counts separately, even when the attempt had no offer, and also in a session with no unit. A guide the log names and this checkout does not have is shown without its cue."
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
        GuideCommand::List => list(U::GIVES_INSTRUCTIONS, hand),
        GuideCommand::Check => check(U::LIMITS, hand),
        GuideCommand::Used { since } => used::show(since, U::GIVES_INSTRUCTIONS, hand),
    }
}

fn list(gives_instructions: bool, hand: &Hand<'_>) -> anyhow::Result<()> {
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
    let shown: Vec<_> = guides
        .iter()
        .map(|guide| json!({ "file": guide.file(), "guide": guide }))
        .collect();
    hand.show(
        &human.join("\n"),
        &json!({ "guides": shown, "instructions": beside_code, "faults": faults, "not_found": missing }),
    )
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
            .reason
            .iter()
            .map(|reason| format!("  reason: {reason}")),
    );
    lines.join("\n")
}

fn check(limits: Limits, hand: &Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?;
    let InCheckout { guides, faults } = in_checkout(root)?;
    if !faults.is_empty() {
        bail!("{}", faults.join("\n"));
    }
    let files: BTreeSet<_> = guides.iter().map(Guide::file).collect();
    let count = files.len();
    let warnings = never_given_together(&guides, &files_in(&tree_around(root)?)?, limits);
    let mut human = vec![format!(
        "Nothing is wrong with the guides here, {count} in all"
    )];
    human.extend(warnings.iter().map(|it| format!("Warning: {it}")));
    hand.show(
        &human.join("\n"),
        &json!({ "guides": count, "warnings": warnings }),
    )
}
