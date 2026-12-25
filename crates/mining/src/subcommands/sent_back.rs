use clap::{Arg, ArgMatches, Command};
use jiff::Timestamp;
use serde::Serialize;
use store::Store;
use wf::Hand;

use crate::command::{InThisFactory, Subcommand, since};
use crate::review_findings::{ReviewFindings, review_findings};
use crate::sent_back::{SentBack, sent_back};

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("sent-back")
        .about("Rank what failed check steps failed on and what reviews found, by how many units it sent back")
        .after_help("Most units first, then most failures. Reads the check steps of every unit, those before a landing included. A session's own run_check is no check step. A step that gave no verdict is not counted, nor is a run at a change's base. A step whose check fails at the base too is counted, also when the gate then passed it.\n\nA step counts once under each thing it failed on, so the rows can add up to more than the failed steps. When the check has a pattern for its failures, those are the names it recorded. Otherwise they come from the output the step kept, its last 4000 bytes, so what was printed earlier is not seen. The first of these that is there is used:\n  1. failed tests, by name, and compiler or lint errors that point at a file. An error counts under its lint when its note or link names one, and otherwise under its message.\n  2. other lines that start with error, but not those of cargo that only say something failed.\n  3. the message the gate ends with, after Error:, each of its lines on its own.\nIn a message, quoted text reads <text>, a path <path> and a number <n>, and a list of them reads as one. A step with no exit code, such as one past its time limit, counts under the reason wf recorded.\n\nA step with none of these counts under its check as unrecognized. A name is a hash of the title, so it stays the same from run to run, and friction show gives up to five of the steps behind it.\n\nReview findings follow in a table of their own, from every review that asked for a fix. Each review is split by one rule:\n  1. if it has numbered items at the left margin (1. or **1.), each is a finding.\n  2. otherwise, if it has bullets at the left margin, each is a finding.\n  3. otherwise each paragraph is a finding.\nA finding runs to the next one or to the next # heading, and what stands before the first is in none. Indented lines, bold labels and nested bullets stay in their item. The rule does not know what a heading, a bold line or a code block says, so a review laid out in another way may be split wrongly: bullets under numbered items that list what was found right belong to the last item, for example, and a verdict in a paragraph of its own counts as a finding where there are no items.\n\nA finding is known by its first sentence that says something, in lower case, with placeholders as above. A sentence ends at its full stop, question mark or exclamation mark, and may wrap over several lines: a line break alone does not end it. It also ends at a blank line, before a nested item, and after a title that is all in bold and has its lines to itself. A title that is not bold and has no full stop is read together with the line below it. Placeholders and words that say little, such as file, line, add, fix and doesn't, are not compared, so two findings about one file do not match for that. Each finding is held against the first finding of every group, oldest review first. It joins the group whose first finding shares the most with it, if that is at least half of all the different words the two sentences hold, endings such as -s and -ed aside, and the older group when two share as much. Otherwise it starts a group. A group is named after its first finding, so later ones do not change its name.\n\nOnly findings of two or more units are listed, most units first, then most findings. A finding repeated in later rounds of one unit counts that unit once. The last line says how many findings matched no other unit's. With --since, only findings of reviews that ended in the period are counted.")
        .arg(
            Arg::new("since")
                .long("since")
                .value_parser(wf::parse_report_window)
                .help("Only steps and reviews that ended this recently, such as 2h or 7d (each day is 24 hours)"),
        )
}

fn run(asked: &ArgMatches, _: &InThisFactory, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let since = since(asked, hand.now())?;
    let found = EverySentBack {
        failed_checks: failed_checks_since(hand, since)?,
        review_findings: review_findings_since(hand, since)?,
    };
    hand.show(&found.human(), &serde_json::to_value(&found)?)
}

#[derive(Serialize)]
struct EverySentBack {
    #[serde(flatten)]
    failed_checks: SentBack,
    review_findings: ReviewFindings,
}

impl EverySentBack {
    fn human(&self) -> String {
        format!(
            "{}\n\n{}",
            self.failed_checks.human().trim_end(),
            self.review_findings.human()
        )
    }
}

pub fn failed_checks_since(hand: &Hand<'_>, since: Option<Timestamp>) -> anyhow::Result<SentBack> {
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    sent_back(&lane::failed_check_steps(store.sql()?)?, since)
}

pub fn review_findings_since(
    hand: &Hand<'_>,
    since: Option<Timestamp>,
) -> anyhow::Result<ReviewFindings> {
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    review_findings(&lane::fixes_asked(store.sql()?)?, since)
}
