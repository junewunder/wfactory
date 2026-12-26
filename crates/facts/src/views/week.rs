use std::process::ExitCode;

use clap::{ArgMatches, Command};
use wf::Hand;

use super::{folders, transcripts_arg};
use crate::kept::Keeping;
use crate::sessions::Sessions;
use crate::view::View;
use crate::week::page_of;

pub const fn view<K: Keeping>() -> View {
    View {
        declare: command,
        run: run::<K>,
    }
}

fn command() -> Command {
    Command::new("week")
        .about("Print one short page on how agents did here in the last 7 days, and what is unlike the four weeks before")
        .arg(transcripts_arg())
        .after_help("The week is the 7 days up to now, and the four before it are 7 days each. A session belongs to the week it started in. The first two lines of numbers count the sessions a person or a program started. Those of lanes are apart, in a line of their own.\n\nA number is named as changed only when it is further from the mean of the weeks before than those weeks are from each other, and at least three sessions or checks away from it. Checks, edits and endings are compared as shares, so a busier week is no change of them. With fewer than five sessions, or fewer than three earlier weeks, nothing is compared. Weeks before the first session known here do not count as earlier weeks. An app that deletes old transcripts leaves out what wf never read before.\n\nOf the checks, those with a known result count. Facts do not tell which came first, so a session where a check failed and one passed may have ended with the failure. An ending counts once the session is no longer open.\n\nThe page has at most 30 lines. Sections that do not fit are left out whole, from the last, with their count, and --json has every one. It ends with one thing to do at most, and only when a number changed for the worse. It holds only counts: no name of a person, no prompt and no path, so it can be pasted into a chat. A factory can have it made on a schedule with Factory::every and facts::week_page.")
}

fn run<K: Keeping>(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let sessions = Sessions::find(hand, &folders(asked))?;
    let page = page_of::<K, ()>(hand, &sessions)?;
    hand.show(&page.in_words(), &page.whole())?;
    Ok(ExitCode::SUCCESS)
}
