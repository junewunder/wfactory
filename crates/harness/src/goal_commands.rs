use std::collections::BTreeSet;
use std::num::NonZeroU64;

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use tracker::{Cursor, RunId};
use wf::anyhow::Context;
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches, Subcommand};
use wf::{Factory, Gh, Hand, SignedDuration, Timestamp, anyhow, json};

use goals::{
    CommentWrite, DigestTarget, Fact, GatePasses, Goals, Listing, MistakeName, OnRecord, Places,
    Posting, Remark, Reply, Report, Seen, Sources, Work, Wrote,
};

const EVERY: SignedDuration = SignedDuration::from_mins(30);
const DIGEST_FUNCTION: &str = "goals-digest";
const POSTS_EVERY: SignedDuration = SignedDuration::from_hours(1);
const MOST_ISSUES: usize = 5000;
const NO_DIGEST_TARGET: &str =
    "no issue is kept to post the digest to: name one with goals digest --to ISSUE";
const NEVER_READ: &str = "the issue list was never read: run goals refresh";

#[derive(Subcommand)]
enum GoalCommand {
    #[command(about = "Read the repo's issues from GitHub and keep the list, as the schedule does")]
    Refresh,
    #[command(
        about = "Print each goal, the operator's view of it and how far each of its issues got, from the list the last refresh kept",
        after_help = "Each issue is shown at the furthest of four states, with its evidence. Proposed: the issue itself. Demonstrated: the last commit of its work that the gate check passed on, and the check's name. A pass at the merge base, or a gate that only fails as the merge base does, demonstrates nothing. Landed: the commit it landed as, found on origin/main in this checkout. Active: the build the open run is using holds that commit. A landed issue is not active until up moves the run to a build that holds it.\n\nWhere the furthest state cannot be told, such as whether a landed commit is active while no run is open, the state is unknown, with the reason. When an issue landed more than once, the evidence is that of the last unit that landed it.\n\nTitles, reasons and open corrections are shown by the rules of goals report. A correction is kept whole, and sessions read all of it.\n\nWith --json each issue has progress, with the fields state, proposed, demonstrated, landed and active. Each of demonstrated and landed has fact (known, none or unknown). active has answer (held, not_held or cannot_tell), or is null when nothing landed. What is unknown has why."
    )]
    List,
    #[command(
        about = "Report what needs the operator, then each goal as what was asked, what works now, how we know, what remains uncertain and what needs a decision",
        after_help = "What needs the operator comes first. If any digest replies are unrecorded, the first line gives their count. Run goals replies to list them. Each open question has the goal and issue of the unit that asked it, how many units wait on it up to the top, and each option with what choosing it changes, the default marked and the command that answers with it. A question no unit asked, or whose unit works for no goal in the list, belongs to no goal. A question without options has one command, refused until the answer stands between its quotes. Each stuck unit has the first line of its reason and the command that requeues it. With no unrecorded replies, open questions or stuck units, the first line says nothing needs the operator.\n\nThe goals follow, in three groups. First those the operator corrected: each correction not yet closed by goals seen, with what was misunderstood, what was wanted and the issues that landed after it, each with what to try and any way it was narrower or wider than asked, then what was picked without asking for all the goal's landed issues. Then those the operator has not seen since they last changed, each in full. Then those the operator has seen, one line each: how many of its issues landed and how many of those the open run has. A goal not shown in full still names its open questions and stuck units, and its experiments: one the operator corrected with what each found or asks, one the operator has seen with only the outcome or state of each. Printing the report marks nothing as seen: only goals seen does.\n\nA goal in full has six parts, in this order. What you asked for: the goal and the first paragraph of its issue. What you can do now: its issues that are landed or active, as goals list judges them, each with what the session told the operator to try and what that shows. This is the recording of the attempt that landed, or nothing recorded when that attempt left none. How we know: for each of those, the gate check that passed, the commit it landed as, its pull request and whether the open run has it, then the goal's closed experiments, each with its outcome, a refuted one too, and the first thing learned. What remains uncertain: its other issues with their state, each landed or active issue whose session said it was narrower or wider than asked, with what was left out or added, its open and running experiments with the question each asks, its stuck units and why, and each fact nothing here can tell, with the reason. Decision needed: the open questions its units asked. A unit filed by one of the goal's units counts as the goal's. Picked without asking you: for each issue with a landing on record, the last landed first, what the session of that landing picked because the request left it open, with the other choice. Nothing means the session said it picked nothing. Not recorded means it did not say, as in every landing from before sessions were asked.\n\nA goal the operator corrected or has not seen, when its units had a session, ends with the tokens used, summed over every session of every attempt, landed or not: in is input not read from the provider's cache, cached is input read from it, and out is output. A session that reported no usage or only part of it, or still runs, is not counted as reported, and the sums then say \"at least\", or \"unknown\" when nothing was reported. A unit filed by another counts for the goal of its own issue if it has one, so no session is in two goals. A goal the operator has seen keeps to its one line, with its tokens only in --json.\n\nThe experiments are those on record in this checkout. Each belongs to the goal whose issue its goal field gives. Those that name no goal in the list follow the last goal, in a group of their own. When the records cannot be read, each goal says so.\n\nEverything is named by its title with its id after it, also inside text quoted from an issue, a unit or an experiment. Such text is cut to its first line and to 500 characters, in --json too, and a stuck unit's reason, what was left out or added, each pick and its other choice, and why something cannot be told are cut at 240 unless --json is given. A path of this machine in it is told from the root of the checkout or the unit's work tree. One outside them reads [path outside the checkout]. What to try keeps its own spacing and bare ids, so that a command can be run, but its paths are told the same way. The report reads no prompt, worker report or logged tool call. The first line of a stuck unit's reason is shown whoever wrote it.\n\nThe last line is the cursor to pass to the next report's --since. With --since, only the goals that changed after that report are shown: a unit of theirs moved or asked a question, one of their issues was created or closed, the record of one of their experiments was written in this checkout, or the operator corrected them and has not marked them seen since. Tokens used since then do not by themselves count as a change. The goals shown stand in the same three groups. The group of experiments that name no goal then has only those written since. While the records cannot be read, every goal is shown. An issue counts once the list the last refresh kept shows it, and one from the seconds before that list was read may be shown twice. An experiment written after that list was read may be shown twice too. Then comes how many goals did not change. What needs the operator is always printed whole, however long ago it was asked. Nothing is remembered between reports, so each reader keeps a cursor of their own, and the same cursor gives the same report unless something changed.\n\nWith --json it prints one object with the fields needs_the_owner, repo, read_at, goals, experiments_without_a_goal, unchanged and cursor. needs_the_owner has unrecorded_replies when positive, questions (question, belongs_to with goal and issue or null, asked_by or null, units_waiting, options and command) and stuck (unit, why and command). Each option has key, label, changes, default and command; a question's own command is null when it has options. unchanged is null without --since, else it has since and goals (how many). A landing after a correction makes the view not_seen, and the group stays corrected until goals seen. Each goal, in whichever group, has view (not_seen, seen or corrected, or null for a goal in another repo), group (corrected, not_seen or seen), corrections (at, misunderstood, wanted and landed_since, a list like what_you_can_do_now), what_you_asked_for (goal, url and reason), what_you_can_do_now (issue, state and recorded), how_we_know (issues, each with issue, check, commit, pull_request and run_has_it, and experiments, each with experiment, outcome and learned), what_remains_uncertain (issues, not_as_asked, stuck, unknown and experiments, each with experiment, state and question), decision_needed, picked_without_asking (a list, the last landed first, each with issue and picked) and usage. experiments_without_a_goal has how_we_know and what_remains_uncertain, each a list of such experiments. picked is a list, each with what and other_choice, empty when the session said it picked nothing. It is null when that was not recorded, and also when the recording cannot be read, which unknown then says. recorded has try, shows and scope (as_asked, narrower or wider), with left_out when narrower and added when wider. It is null when nothing was recorded, and also when the recording cannot be read, which unknown then says. Each of not_as_asked has issue, scope and left_out or added. usage is null when no session ran or the log cannot be read, and otherwise has sessions, usage_unknown (the sessions not counted as reported), input_tokens, cached_input_tokens and output_tokens. A token field is the sum of what was reported, or null when nothing was. Each name has title and id. Each of check and commit has fact (known, none or unknown)."
    )]
    Report {
        #[arg(
            long,
            value_name = "CURSOR",
            value_parser = parse_cursor,
            help = "The cursor an earlier report printed: show only the goals that changed after it"
        )]
        since: Option<Cursor>,
    },
    #[command(
        about = "Print the report as a digest of at most 4,000 characters: what needs the operator, then one line for each goal. Or keep one GitHub issue comment current with it",
        after_help = "Each open question has its title, the key and label of each option, and the command that answers it. Put the key you choose where the command says OPTION, or your answer between its quotes when the question has no options: it is refused until you do. Each stuck unit has its reason and the command that requeues it.\n\nThe goals stand in the order of the report: those the operator corrected, those not seen since they last changed, then those seen. Each has one line: how many of its issues landed, how many of those are active, how many of those may be active because nothing here can tell, and the first uncertain point the report has for it. A point about the goal's own issue comes last, and is given without its name.\n\nWhen the text would pass 4,000 characters, whole goals are left out from the end, then stuck units, then the options of every question, and the last line says what was left out and which command shows it. Experiments that name no goal in the list are only in the report. No question is ever left out: only when the titles and commands of the questions pass 4,000 characters by themselves is the digest longer. A long reason is cut at 240 characters, as in the report. Quoted text keeps one line and no path of this machine, as there.\n\nWith --json it prints one object with the fields text, options_left_out, stuck_left_out and goals_left_out.\n\nNothing is posted until --to names an issue of this repo. From then on the digest is posted every hour, when a run ends, and by --post, always to the same comment: a hidden marker finds it again, it is edited in place, and it is left alone when the text is the same. Only a comment the signed-in account wrote is taken for it. Each post also refreshes goals replies. An @ or < in the text is followed by a character of no width, so that quoted text notifies nobody and hides nothing. Naming another issue leaves the comment on the first one as it stands, and so does --off. The text comes from the list the last goals refresh kept.\n\nGitHub notifies on a new comment, not on an edit. With --notify-decisions, the open questions that the last posted digest lacked are named together in one new comment, once. The first digest on an issue is itself a new comment, so nothing is added to it.\n\nWith --json, --to and --off print one object with the field target (repo, issue and notify_decisions, or null once off), and --post one with target, dry_run and writes. writes is empty when nothing changed. Each has what (new_digest, edited_digest or new_decisions), comment (the id of the comment edited, or null for a new one) and body."
    )]
    Digest(DigestArgs),
    #[command(
        about = "List unrecorded replies to the digest from the last post",
        after_help = "Each post keeps the comments after the digest on the configured issue, except comments bearing the factory's mark. Listing them contacts no one and records nothing. Give a URL to goals correct --reply or goals seen --reply to record it locally with the goal, or use --dismiss if nothing needs doing. If a reply covers several goals, you can reuse its URL after it leaves this list. With --json each reply has author, at, first_line and url."
    )]
    Replies {
        #[arg(
            long,
            value_name = "URL",
            help = "Record locally that this reply needs nothing"
        )]
        dismiss: Option<String>,
    },
    #[command(
        about = "Print what a run left when it ended: what waits on the operator, what landed during it, and how many units were still queued or waiting",
        after_help = "The factory writes the summary once the run's stop time has passed and nothing of it is alive, just before the run closes, to run-summaries in the state directory. It shows things as they stood then: goals report shows them now. Before any run has ended it says so.\n\nWhat waited on the operator comes first, as in goals report: each open question with its options and commands, then each stuck unit with the first line of its reason. What landed between the run's start and its end follows, grouped by goal, by the issue list the last goals refresh kept. Active means the build the run was using held the landed commit, landed that it did not. Where that cannot be told, the reason stands there. A unit that is no issue's own is under the goal of the unit that filed it, or under no goal. Quoted text is cut, and paths of this machine in it are replaced, as in goals report.\n\nWith --json it prints one object with the fields run, started_at, written_at, needs_the_owner (as in goals report), landed, goals_unknown and still_open, or null before any run has ended. landed is a list with goal (title and id, or null for no goal) and issues, each with title, id, state (landed, active or unknown), cannot_tell (what and why when the state is unknown, else null), commit and landed_at. goals_unknown says why nothing is grouped by goal, or is null. still_open has queued and waiting."
    )]
    RunSummary {
        #[arg(
            long,
            value_name = "ID",
            help = "The run to print instead of the last one that ended"
        )]
        run: Option<i64>,
    },
    #[command(
        about = "Mark these goals seen locally and close their corrections on GitHub for everyone"
    )]
    Seen {
        #[arg(
            required = true,
            value_name = "GOAL",
            help = "The goals' issue numbers"
        )]
        goals: Vec<NonZeroU64>,
        #[arg(
            long,
            value_name = "URL",
            help = "Record the URL from goals replies with these goals locally"
        )]
        reply: Option<String>,
    },
    #[command(
        about = "Post your correction on the goal's GitHub issue. Each factory gives it to new attempts until goals seen closes it"
    )]
    Correct(Correct),
    #[command(
        about = "Show how much of what landed the operator accepted without correction, how much human attention each accepted issue took, how often a reviewer or the operator found work that passed the gate short of the goal, and which mistakes the operator corrected on more than one goal",
        after_help = "Each measure is a count over a count, then its parts, then the most recent cases where it names them, then what is unknown and why. What is unknown is in neither count, except in the last measure. With nothing to count over, the measure is unknown, never zero.\n\nOutcomes verified without correction: an issue counts once, however many of its units landed. It is verified when each of those landings was followed by goals seen with no goals correct in between, and judged but not verified when any was corrected first. Until then it is unknown.\n\nHuman attention per accepted result: an issue is accepted once its goal was seen after each of its landings, corrected first or not. Counted are the questions the units of those issues asked, their pull requests that needed someone with merge permission, and the corrections of their goals. A correction extended to more goals counts once. With --since, only corrections made since then count.\n\nGate passes a reviewer found short of the goal: each pass of the gate counts by itself, so a unit sent back once and then passed counts 1 of 2. A pass belongs to the review of the same commit that follows it in the same attempt. It is unknown when that review gave no verdict or none has ended, such as when a pushed pull request is gated again. A gate that fails as the merge base does counts as a pass once a review follows. With --since, only passes since then count, landed or not.\n\nLanded issues the operator found short of the goal: the issues the first measure judged, counting those corrected first. This measure and the one before it name the three most recent they count, each by the title of its unit.\n\nMistakes repeated across goals: the names given with goals correct --mistake that are recorded on two or more goals, each with its goals, over all corrections ever recorded, whatever --since says. A name given twice on one goal is not repeated. A correction extended to more goals counts once, and its name is recorded on each of them. A correction without a name is unknown, and is still one of the corrections counted over.\n\nThe issues and their goals are those of the list the last refresh kept. With --json it prints one object with the fields repo, read_at, since and measures. Each measure has name, counted, over (a number), over_what, relation (of or over), parts, unknown and recent. counted is the sum of the parts, or null when nothing is judged. Each of parts and unknown has count and what or why. Each of recent, empty where the measure names none, has title and unit. The last measure also has repeated, a list with the mistake and the goals of each repeated name."
    )]
    Measures {
        #[arg(
            long,
            value_name = "TIME",
            value_parser = parse_since,
            help = "Only issues landed and gate passes since this time: a date and time such as 2026-12-10T07:30, or a length such as 8h or 7d for that long ago (each day is 24 hours)"
        )]
        since: Option<Since>,
    },
}

#[derive(Args)]
struct DigestArgs {
    #[arg(
        long,
        value_name = "ISSUE",
        conflicts_with_all = ["off", "post"],
        help = "Keep this issue number of this repo as the one the digest is posted to, from the next hourly post on"
    )]
    to: Option<NonZeroU64>,
    #[arg(
        long,
        requires = "to",
        help = "Also add a new comment, which GitHub notifies on, for decisions the last posted digest lacked. Give --to again without it to stop that"
    )]
    notify_decisions: bool,
    #[arg(
        long,
        conflicts_with = "post",
        help = "Forget the issue, so that nothing is posted any more"
    )]
    off: bool,
    #[arg(long, help = "Post the digest to the kept issue now")]
    post: bool,
    #[arg(
        long,
        requires = "post",
        help = "Print what --post would write, and write nothing. It still reads the issue's comments"
    )]
    dry_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Since {
    At(Timestamp),
    Ago(SignedDuration),
}

fn parse_cursor(text: &str) -> Result<Cursor, String> {
    text.parse().map_err(|_: tracker::Error| {
        format!(
            "{text:?} is not a cursor: pass back the one on the last line of an earlier goals report, three numbers joined by dots such as 4812.7.1765500000000, or leave --since out to report every goal"
        )
    })
}

fn parse_since(text: &str) -> Result<Since, String> {
    if let Ok(instant) = text.parse::<Timestamp>() {
        return Ok(Since::At(instant));
    }
    if let Ok(on) = text.parse::<DateTime>() {
        return on
            .to_zoned_datetime(TimeZone::system())
            .map(|zoned| Since::At(zoned.timestamp()))
            .map_err(|error| format!("cannot place the time given: {error}"));
    }
    wf::parse_report_window(text).map(Since::Ago).map_err(|_| {
        format!(
            "{text:?} is not a time: give a date and time such as 2026-12-10T07:30, or a length such as 8h or 7d"
        )
    })
}

impl Since {
    fn before(self, now: Timestamp) -> anyhow::Result<Timestamp> {
        match self {
            Since::At(instant) => Ok(instant),
            Since::Ago(ago) => now
                .checked_sub(ago)
                .with_context(|| format!("--since {ago} reaches before any time wf can name")),
        }
    }
}

#[derive(Args)]
struct Correct {
    #[arg(help = "The goal's issue number")]
    goal: NonZeroU64,
    #[arg(long, value_name = "TEXT", help = "What was misunderstood")]
    misunderstood: String,
    #[arg(
        long,
        value_name = "URL",
        help = "Record the URL from goals replies with this correction locally"
    )]
    reply: Option<String>,
    #[arg(long, value_name = "TEXT", help = "What you wanted instead")]
    wanted: Option<String>,
    #[arg(
        long,
        value_name = "NUMBER",
        help = "The number of an issue to name with the correction"
    )]
    issue: Option<NonZeroU64>,
    #[arg(
        long,
        value_name = "NAME",
        help = "A short plain name for the kind of mistake, such as scope-narrowed, so that goals measures can tell when it is repeated on another goal. A name no correction has used is refused with the names in use"
    )]
    mistake: Option<String>,
    #[arg(
        long,
        requires = "mistake",
        help = "Accept a --mistake name that no correction has used"
    )]
    new_mistake: bool,
    #[arg(
        long,
        value_name = "GOAL",
        help = "Another goal the correction is about too, by its issue number. Give it again for each further goal. The correction closes on each goal when that goal is seen"
    )]
    also: Vec<NonZeroU64>,
}

pub fn register(factory: Factory) -> Factory {
    factory
        .command(
            GoalCommand::augment_subcommands(
                Command::new("goals")
                    .about("Show which request each issue belongs to, with its units, pull requests and landed commits, record what the operator makes of it, and measure that"),
            )
            .subcommand_required(true),
            run,
        )
        .every("goals", EVERY, |hand| {
            refresh(hand).map(drop).map_err(|error| format!("{error:#}"))
        })
        .every(DIGEST_FUNCTION, POSTS_EVERY, |hand| {
            post_where_told(hand, &crate::github()).map_err(|error| format!("{error:#}"))
        })
        .on_down(|hand| {
            let summarized = summarize_run(hand);
            let posted = post_where_told(hand, &crate::github().impatient())
                .context("cannot post the digest");
            let failed: Vec<String> = [summarized, posted]
                .into_iter()
                .filter_map(Result::err)
                .map(|error| format!("{error:#}"))
                .collect();
            if failed.is_empty() {
                Ok(())
            } else {
                Err(failed.join("; "))
            }
        })
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    match GoalCommand::from_arg_matches(matches)? {
        GoalCommand::Refresh => {
            let listing = refresh(hand)?;
            let read = listing.issues.len();
            let cut = if listing.complete() {
                ""
            } else {
                ", and stopped at the limit: the list is incomplete"
            };
            hand.show(
                &format!("read {read} issues of {}{cut}", listing.repo),
                &json!({"repo": listing.repo, "issues": read, "complete": listing.complete()}),
            )
        }
        GoalCommand::List => list(hand),
        GoalCommand::Report { since } => {
            let report = report(hand, since)?;
            hand.show(&report.human(), &serde_json::to_value(&report)?)
        }
        GoalCommand::Digest(asked) => asked.run(hand),
        GoalCommand::Replies { dismiss } => replies(hand, dismiss),
        GoalCommand::RunSummary { run } => run_summary(hand, run.map(RunId)),
        GoalCommand::Seen { goals, reply } => seen(hand, &goals, reply),
        GoalCommand::Correct(correct) => correct.run(hand),
        GoalCommand::Measures { since } => measures(hand, since),
    }
}

impl DigestArgs {
    fn run(self, hand: &mut Hand<'_>) -> anyhow::Result<()> {
        if let Some(issue) = self.to {
            let target = DigestTarget {
                repo: (crate::QUEUE.repository)(hand.root()?).map_err(anyhow::Error::msg)?,
                issue: issue.get(),
                notify_decisions: self.notify_decisions,
            };
            target.keep(hand.state_dir())?;
            let decisions = if target.notify_decisions {
                "A new decision adds a comment"
            } else {
                "A new decision adds no comment"
            };
            return hand.show(
                &format!(
                    "The digest goes to one comment on {} every hour. {decisions}. See it first with goals digest --post --dry-run",
                    target.url()
                ),
                &json!({"target": target}),
            );
        }
        if self.off {
            let said = if DigestTarget::forget(hand.state_dir())? {
                "The digest is posted nowhere any more. Its comment stays as it is"
            } else {
                "The digest was posted nowhere already"
            };
            return hand.show(said, &json!({"target": null}));
        }
        if self.post {
            let target = DigestTarget::kept(hand.state_dir())?.context(NO_DIGEST_TARGET)?;
            let posting = if self.dry_run {
                Posting::OnlyShows
            } else {
                Posting::Command
            };
            let writes = post(hand, &crate::github(), &target, posting)?;
            return hand.show(
                &told_of(&writes, &target, posting),
                &json!({"target": target, "dry_run": self.dry_run, "writes": writes}),
            );
        }
        let digest = report(hand, None)?.digest(crate::BINARY);
        hand.show(&digest.text, &serde_json::to_value(&digest)?)
    }
}

fn told_of(writes: &[CommentWrite], target: &DigestTarget, posting: Posting) -> String {
    let url = target.url();
    if writes.is_empty() {
        return format!("Nothing to write: the digest on {url} is current");
    }
    let told = writes.iter().map(|write| {
        let what = match write.what {
            Wrote::NewDigest => "a new comment with the digest",
            Wrote::EditedDigest => "the digest's comment, edited",
            Wrote::NewDecisions => "a new comment on what needs a decision",
        };
        match posting {
            Posting::Command | Posting::Writes => format!("Wrote to {url}: {what}"),
            Posting::OnlyShows => format!("Would write to {url}: {what}\n\n{}", write.body),
        }
    });
    told.collect::<Vec<_>>().join("\n\n")
}

fn post(
    hand: &mut Hand<'_>,
    gh: &Gh,
    target: &DigestTarget,
    posting: Posting,
) -> anyhow::Result<Vec<CommentWrite>> {
    let report = report(hand, None)?;
    target.post(
        gh,
        hand.root()?,
        hand.state_dir(),
        (&report, crate::BINARY),
        posting,
    )
}

fn post_where_told(hand: &mut Hand<'_>, gh: &Gh) -> anyhow::Result<()> {
    match DigestTarget::kept(hand.state_dir())? {
        Some(target) => post(hand, gh, &target, Posting::Writes).map(drop),
        None => Ok(()),
    }
}

fn kept(hand: &Hand<'_>) -> anyhow::Result<Listing> {
    Listing::kept(hand.state_dir())?.ok_or_else(|| anyhow::anyhow!(NEVER_READ))
}

fn replies(hand: &Hand<'_>, dismiss: Option<String>) -> anyhow::Result<()> {
    if let Some(url) = dismiss {
        Reply::dismiss(hand.state_dir(), &url, hand.now())?;
        return hand.show(&format!("Dismissed {url}"), &json!({"dismissed": url}));
    }
    let replies = Reply::unrecorded(hand.state_dir())?;
    let lines: Vec<_> = replies.iter().map(Reply::words).collect();
    let words = if lines.is_empty() {
        String::from("No unrecorded replies to the digest")
    } else {
        lines.join("\n")
    };
    hand.show(&words, &serde_json::to_value(&replies)?)
}

fn seen(hand: &Hand<'_>, goals: &[NonZeroU64], reply: Option<String>) -> anyhow::Result<()> {
    let numbers = goals.iter().map(|goal| goal.get()).collect();
    let seen = goals::OwnerView::local(hand.state_dir(), &kept(hand)?, hand.now())
        .with_reply(reply)?
        .on_github(&crate::github(), hand.root()?)
        .see(&numbers)?;
    let lines: Vec<String> = seen.iter().map(Seen::words).collect();
    hand.show(&lines.join("\n"), &serde_json::to_value(&seen)?)
}

impl Correct {
    fn run(self, hand: &Hand<'_>) -> anyhow::Result<()> {
        let goal = self.goal.get();
        let remark = Remark {
            misunderstood: self.misunderstood,
            wanted: self.wanted,
            issue: self.issue.map(NonZeroU64::get),
            mistake: self.mistake,
        };
        let named = if self.new_mistake {
            MistakeName::MayBeNew
        } else {
            MistakeName::InUse
        };
        let also: BTreeSet<u64> = self.also.into_iter().map(NonZeroU64::get).collect();
        let correction = goals::OwnerView::local(hand.state_dir(), &kept(hand)?, hand.now())
            .with_reply(self.reply)?
            .on_github(&crate::github(), hand.root()?)
            .correct(goal, &also, remark, named)?;
        let mut lines = vec![
            format!("Goal #{goal} is corrected: {}", correction.words()),
            format!("The correction is open until goals seen {goal}"),
        ];
        lines.extend(also.iter().map(|other| {
            format!("It is extended to goal #{other}, and open there until goals seen {other}")
        }));
        hand.show(
            &lines.join("\n"),
            &json!({"goal": goal, "also": also, "correction": correction}),
        )
    }
}

fn refresh(hand: &Hand<'_>) -> anyhow::Result<Listing> {
    match Listing::kept(hand.state_dir()) {
        Ok(Some(before)) => goals::record_changes(hand.state_dir(), &before, hand.now())?,
        Ok(None) => {}
        Err(error) => tracing::warn!(
            name: "goals.list_unread",
            error = format!("{error:#}"),
            "goals.list_unread"
        ),
    }
    let root = hand.root()?;
    let repo = (crate::QUEUE.repository)(root).map_err(anyhow::Error::msg)?;
    let listing = Listing::ask(&crate::github(), root, &repo, MOST_ISSUES, hand.now())?;
    listing.keep(hand.state_dir())?;
    Ok(listing)
}

fn judged<T>(hand: &mut Hand<'_>, judge: impl FnOnce(&Sources<'_>) -> T) -> T {
    let passes = GatePasses::read(hand.state_dir(), &crate::check().name);
    let copy = hand.run_copy();
    let hand = &*hand;
    judge(&Sources {
        demonstrated: &|unit| passes.demonstrated(unit),
        landed: &|commit| match hand.root() {
            Ok(root) => goals::landed_on(root, crate::red_tip::TIP, commit),
            Err(error) => Fact::Unknown {
                why: error.to_string(),
            },
        },
        active: &|commit| hand.run_holds(&copy, commit),
    })
}

fn places(hand: &Hand<'_>) -> anyhow::Result<Places> {
    Ok(Places::of(hand.state_dir(), hand.root().ok())?)
}

fn experiments_of(hand: &Hand<'_>) -> Result<OnRecord, String> {
    let root = hand.root().map_err(|error| error.to_string())?;
    OnRecord::in_checkout(root).map_err(|error| error.to_string())
}

fn report(hand: &mut Hand<'_>, since: Option<Cursor>) -> anyhow::Result<Report> {
    let listing = kept(hand)?;
    let state_dir = hand.state_dir().to_path_buf();
    let places = places(hand)?;
    let experiments = experiments_of(hand);
    let experiments = experiments.as_ref().map_err(String::as_str);
    judged(hand, |sources| {
        goals::report(
            &state_dir,
            crate::BINARY,
            &places,
            &listing,
            sources,
            experiments,
            since,
        )
    })
}

fn summarize_run(hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let listing = kept(hand).map_err(|error| format!("{error:#}"));
    let state_dir = hand.state_dir().to_path_buf();
    let places = places(hand)?;
    let experiments = experiments_of(hand).map_or_else(
        |error| {
            tracing::warn!(name: "goals.experiments_unread", error, "goals.experiments_unread");
            Vec::new()
        },
        |experiments| experiments.records,
    );
    let now = hand.now();
    judged(hand, |sources| {
        goals::summarize_run(
            &state_dir,
            crate::BINARY,
            &places,
            listing,
            sources,
            &experiments,
            now,
        )
    })?
    .keep(&state_dir)
}

fn run_summary(hand: &Hand<'_>, run: Option<RunId>) -> anyhow::Result<()> {
    let summary = match run {
        Some(run) => Some(goals::run_summary(hand.state_dir(), run)?),
        None => goals::last_run_summary(hand.state_dir())?,
    };
    let words = summary.as_ref().map_or_else(
        || String::from("No run has ended yet, so there is no summary"),
        goals::RunSummary::human,
    );
    hand.show(&words, &serde_json::to_value(&summary)?)
}

fn list(hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let places = places(hand)?;
    let goals = Goals::of(&kept(hand)?, &Work::read(hand.state_dir())?, &places);
    let goals = judged(hand, |sources| goals.with_progress(sources, &places));
    hand.show(&goals.human(), &serde_json::to_value(&goals)?)
}

fn measures(hand: &Hand<'_>, since: Option<Since>) -> anyhow::Result<()> {
    let since = since.map(|since| since.before(hand.now())).transpose()?;
    let measures = goals::measures(hand.state_dir(), &kept(hand)?, &crate::check().name, since)?;
    hand.show(&measures.human(), &serde_json::to_value(&measures)?)
}
