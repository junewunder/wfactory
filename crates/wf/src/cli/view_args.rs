use clap::Args;
use jiff::SignedDuration;
use machines::unit::State;

use super::parsers::{parse_cursor, parse_label, parse_overseer, parse_state};
use crate::unit_name::{UnitName, VALUE_NAME};

#[derive(Debug, Args)]
pub struct StatusArgs {
    #[arg(long, value_parser = crate::status::parse_since, help = "Show what landed since this time: a date and time such as 2026-12-10T07:30, or a length such as 8h for that long ago; the open run's start, or the last run's, unless given")]
    pub since: Option<crate::status::Since>,
    #[arg(
        long,
        help = "Measure now how much disk the factory keeps, and keep the reading for later calls of status to show with its age; this looks at every file it keeps, so it takes longer the more there are"
    )]
    pub disk: bool,
    #[arg(
        long,
        value_name = "FILE",
        help = "Write the status to FILE as one HTML page in place of printing it, for a browser on a computer or a phone: what waits on you or others with each question's options, then lanes, what landed in the last day (or since --since), what is stuck and why, and the queue. The page loads nothing and changes nothing, and FILE is replaced whole. To keep it fresh, have a function given to Factory::every run this command"
    )]
    pub page: Option<std::path::PathBuf>,
    #[arg(
        long,
        requires = "page",
        help = "Leave everything written about a unit or question but its title out of the page: details, options, reports, reasons and causes"
    )]
    pub titles_only: bool,
    #[arg(
        long,
        conflicts_with_all = ["since", "disk", "page"],
        help = "Ask this machine and every one that hosts add named for this factory, all at once: one line for each, then what needs you on any of them"
    )]
    pub all_machines: bool,
    #[arg(
        long,
        value_name = "DURATION",
        requires = "all_machines",
        value_parser = super::parsers::parse_duration,
        help = format!("How long to wait for each machine, such as 10s; {:#} unless given", crate::every_machine::ANSWERS_WITHIN)
    )]
    pub answer_within: Option<SignedDuration>,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    #[arg(
        long = "state",
        value_name = "STATE",
        value_parser = parse_state,
        help = "Only units in this state, such as queued or stuck; repeat to list units in any of them"
    )]
    pub states: Vec<State>,
    #[arg(
        long = "kind",
        value_name = "KIND",
        help = "Only units of this kind; repeat to list units of any of them"
    )]
    pub kinds: Vec<String>,
    #[arg(
        long = "label",
        value_name = "LABEL",
        value_parser = parse_label,
        help = "Only units carrying this label; repeat to list units carrying any of them"
    )]
    pub labels: Vec<String>,
    #[arg(long, value_name = "TIME", value_parser = crate::status::parse_ended_since, help = "Of the done and dropped units, list only those that ended since this time: a date and time such as 2026-12-10T07:30, or a length such as 8h for that long ago; without --all or --state they come after the open ones")]
    pub since: Option<crate::status::Since>,
    #[arg(
        long,
        conflicts_with = "states",
        help = "List the done and dropped units too, all in queue order: highest priority first, then oldest, or by issue number among the units of a factory's GitHub issue lanes"
    )]
    pub all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FiledSince {
    TheRunBegan,
    Time(crate::status::Since),
}

fn parse_filed_since(text: &str) -> Result<FiledSince, String> {
    if text == "run" {
        return Ok(FiledSince::TheRunBegan);
    }
    crate::status::parse_filed_since(text)
        .map(FiledSince::Time)
        .map_err(|why| format!("{why}, or run for the open run's start"))
}

#[derive(Debug, Args)]
pub struct UnapprovedArgs {
    #[arg(long, value_name = "TIME", value_parser = parse_filed_since, help = "List only the issues filed since this time: a date and time such as 2026-12-10T07:30, a length such as 8h for that long ago, or run for when the open run began")]
    pub since: Option<FiledSince>,
}

#[derive(Debug, Args)]
pub struct WhyArgs {
    #[arg(
        value_name = "UNIT|FILE:LINE",
        help = "The unit by its id or key, or the issue, which needs no unit yet, as OWNER/REPO#N or issue:N; or a line of a file as it is now, or a range such as src/main.rs:3-9"
    )]
    pub which: UnitName,
}

#[derive(Debug, Args)]
pub struct SessionArgs {
    #[arg(value_name = VALUE_NAME, help = "The unit, by its id, its key, OWNER/REPO#N or issue:N")]
    pub unit: UnitName,
    #[arg(
        long,
        value_name = "NUMBER",
        help = "Look only at this attempt of the unit"
    )]
    pub attempt: Option<u32>,
    #[arg(
        long,
        value_name = "NUMBER",
        conflicts_with = "all",
        help = "Show the session or review that is this step, in the last attempt that has one or in the one --attempt names"
    )]
    pub step: Option<u32>,
    #[arg(
        long,
        help = "Show every session and review, oldest first, of the unit or of the attempt --attempt names"
    )]
    pub all: bool,
    #[arg(
        long,
        help = "Print each call whole: all of its input and all of its answer, also when it did not fail"
    )]
    pub calls: bool,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    #[arg(
        long,
        conflicts_with = "to",
        help = "Only look: ask wf's repository how far the pin is behind and print the answer"
    )]
    pub check: bool,
    #[arg(
        long,
        value_name = "REV",
        help = "Move to this commit, tag or branch of wf's repository, not to the newest commit of its default branch"
    )]
    pub to: Option<String>,
    #[arg(
        long,
        conflicts_with = "check",
        help = "When the build or the tests fail, add a unit that starts from the moved pin and holds the change notes and the errors, so that a session makes the edits"
    )]
    pub queue: bool,
}

#[derive(Debug, Args)]
pub struct NewsArgs {
    #[arg(long, value_parser = parse_cursor, help = "The cursor the last news printed; news since the open run's start, or since the beginning with no run open, unless given")]
    pub after: Option<tracker::Cursor>,
    #[arg(long, value_name = "TIME", value_parser = crate::status::parse_news_since, conflicts_with = "after", help = "Show the news since this time in place of a cursor: a date and time such as 2026-12-10T07:30, or a length such as 8h for that long ago")]
    pub since: Option<crate::status::Since>,
    #[arg(long, value_parser = crate::status::parse_wait, help = "Wait up to this long, such as 30m, for wake news. Return at once if there is any. Stop silently if the reader of stdout or the parent process goes away")]
    pub wait: Option<SignedDuration>,
    #[arg(long, value_name = "TIME", value_parser = crate::status::parse_upto, conflicts_with = "wait", help = "Show the news a reader would have been given at this time: a date and time such as 2026-12-10T07:30, or a length such as 8h for that long ago; without --after or --since, since the start of the run open then")]
    pub upto: Option<crate::status::Since>,
    #[arg(long, value_name = "NAME", requires = "wait", value_parser = parse_overseer, help = "Wait as the run's overseer, the name given to `attend`, so status says until when you wait; returns at once, with superseded_by and no items, when another name attends")]
    pub attended_by: Option<String>,
}

#[derive(Debug, Args)]
pub struct ChecksAsked {
    #[arg(
        long,
        help = "The commit to look at: a branch, tag or commit id; defaults to the branch a factory lands on, such as origin/main, as last fetched (lanes fetch it); plain wf defaults to the upstream of the checked-out branch, else HEAD"
    )]
    at: Option<String>,
    #[arg(value_name = "COMMIT", hide = true, conflicts_with = "at")]
    commit: Option<String>,
}

impl ChecksAsked {
    pub fn commit(&self) -> Option<&str> {
        self.at.as_deref().or(self.commit.as_deref())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn news_reads_up_to_a_time_or_waits_but_not_both() {
        use clap::Parser;

        use crate::cli::{FactoryCli, FactoryCommand};
        let cli = FactoryCli::try_parse_from(["toy", "news", "--upto", "8h"]).unwrap();
        assert!(
            matches!(
                cli.command,
                FactoryCommand::News(super::NewsArgs { upto: Some(_), .. })
            ),
            "{cli:?}"
        );
        let refused = FactoryCli::try_parse_from(["toy", "news", "--upto", "8h", "--wait", "30m"])
            .unwrap_err();
        assert_eq!(refused.kind(), clap::error::ErrorKind::ArgumentConflict);
        let unread = FactoryCli::try_parse_from(["toy", "news", "--upto", "soon"]).unwrap_err();
        assert!(
            unread.to_string().contains("not a time to read news up to"),
            "{unread}"
        );
    }

    #[test]
    fn titles_only_is_a_page_of_titles() {
        use clap::Parser;

        use crate::cli::FactoryCli;

        let parses = |words: &[&str]| {
            FactoryCli::try_parse_from(["toy", "status"].iter().chain(words)).is_ok()
        };
        assert!(parses(&["--page", "factory.html", "--titles-only"]));
        assert!(!parses(&["--titles-only"]));
    }

    #[test]
    fn an_overseer_waits_by_a_name_of_one_line_and_only_with_wait() {
        use clap::Parser;

        use crate::cli::FactoryCli;

        let parses =
            |words: &[&str]| FactoryCli::try_parse_from(["toy"].iter().chain(words)).is_ok();
        assert!(parses(&["attend", "thread-7"]));
        assert!(parses(&[
            "news",
            "--wait",
            "30m",
            "--attended-by",
            "thread-7"
        ]));
        assert!(!parses(&["news", "--attended-by", "thread-7"]));
        for name in ["", " ", "two\nlines"] {
            assert!(!parses(&["attend", name]), "{name:?}");
            assert!(
                !parses(&["news", "--wait", "30m", "--attended-by", name]),
                "{name:?}"
            );
        }
    }
}
