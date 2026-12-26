use anyhow::Context;
use strum::VariantNames;
use wf::clap::{Arg, ArgMatches, Command};
use wf::{Factory, Hand, SignedDuration};

use crate::changes::{Whose, merged_changes};
use crate::figures::Figures;
use crate::forecast::forecast;
use crate::opened::opened_sessions;
use crate::summary::summary;
use crate::units::{Group, Units, units};

const UNITS: &str = "units";
const SUMMARY: &str = "summary";
const FORECAST: &str = "forecast";
const SESSIONS: &str = "sessions";
const CHANGES: &str = "changes";
const BY: &str = "by";
const SINCE: &str = "since";
const SESSIONS_SINCE: &str = "28d";
const CHANGES_SINCE: &str = "7d";

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    Command::new("cost")
        .about("Show what the factory's sessions and those someone opened used, and when each plan's windows run out")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new(UNITS)
                .about("List what each unit's sessions used over all its attempts: landed, in flight and ended without landing, each with totals")
                .after_help("A unit's figures cover every attempt, counted or not. A unit never attempted is left out. IMPLEMENTATION, REPAIR and REVIEW are numbers of sessions: a review step's reviewer is a review, a session after a check, a review or a pull request step of its attempt is a repair, and any other is an implementation.\n\nIN is input not read from the provider's cache, CACHED is input read from it, and OUT is output. NO USAGE counts the sessions that reported no usage or only part of it, those still running among them. Their tokens are unknown, so a sum that includes one says \"at least\", or \"unknown\" when no session reported any.\n\nA unit that is done and landed nothing is under ended without landing.\n\nWith --json it prints one object with the fields since, landed, in_flight and ended_without_landing. Each group has units and totals. A unit and the totals have attempts_counted, attempts_not_counted, implementation, repair, review and total, and each of the last four has sessions, usage_unknown (the sessions under NO USAGE), input_tokens, cached_input_tokens and output_tokens. A token field is the sum of what was reported, or null when nothing was.")
                .arg(since_arg(
                    "Only units that landed or ended this recently, such as 8h or 7d (each day is 24 hours), each with all it ever used, and every unit in flight",
                )),
        )
        .subcommand(
            Command::new(SUMMARY)
                .about("Show the sessions and tokens spent per landed change: everything spent, on work that landed or not, divided by the changes that landed")
                .after_help("A landed change is a unit whose work passed its gate and was merged. Everything spent is every session of every attempt, whatever became of its unit, split by where the unit is now and by step. The steps are the ones cost units names.\n\nWith --since, both sides are of that period: the changes that landed in it, and the sessions that ended in it or still run. So a change that landed in it can have sessions from before it, which are left out. A session cut off with no end on record counts when it started.\n\nTOKENS is IN, CACHED and OUT added up: input not read from the provider's cache, input read from it, and output. NO USAGE counts the sessions that reported no usage or only part of it, those still running among them. A sum that includes one says \"at least\", or \"unknown\" when no session reported any.\n\nWith --json it prints one object with the fields since, landed (the changes), per_landed_change, spent, by_place (landed, in_flight and ended_without_landing) and by_step (implementation, repair and review). per_landed_change is left out when nothing landed. It, spent and each part have sessions, usage_unknown (the sessions under NO USAGE), tokens, input_tokens, cached_input_tokens and output_tokens. In per_landed_change, usage_unknown is the whole number of such sessions, not divided. A token field is null when sessions ran and none reported it.")
                .arg(since_arg(
                    "Only what landed and what was spent this recently, such as 8h or 7d (each day is 24 hours)",
                )),
        )
        .subcommand(
            Command::new(SESSIONS)
                .about("List what each session someone opened used, its subagents included, with totals per week")
                .after_help("Reads the transcripts of Claude Code and the histories of Codex for this checkout and its worktrees. A session no lane ran counts as opened, also when a program started it. Lanes' sessions are in cost units.\n\nIN is input not read from the provider's cache, CACHED is input read from it, and OUT is output, all in tokens. A session with subagents shows its own tokens + those of its subagents = the sum. Each reply counts once, however many lines the app wrote for it, and a reply copied into a fork of a session counts only for the session that made it. When a copy is not marked as one, the reply counts for the session that began first, and of those that began together for the one whose replies end first. A session left with no reply of its own is not listed but counted below the tables. A figure says \"at least\" when a reply was cut off before its last count, a line could not be read, or a Codex turn was stopped.\n\nAPP'S OWN TOTAL compares the sum with the total Claude Code wrote when it closed. It says how many tokens more or fewer the app counted, and is - when the app wrote none. The app also counts calls it writes no reply for, such as those that name a session. Codex's counts come from its own running total, so there is nothing to compare.\n\nTOOK names the units a session took. cost units counts such a session too, under NO USAGE, so do not add its tokens to those of cost units.\n\nA week starts on Monday, 00:00 UTC, and a reply counts in the week it was made. A listed session is shown with all it ever used, so its line can hold tokens from before the first week shown.\n\nWith --json it prints one object with the fields since (the first Monday), sessions, weeks, sessions_that_could_not_be_read, sessions_with_only_replies_of_others and left_out_on_request, which counts opened sessions only. A session has session, app, last_reply, branches, models, own, subagents, total, apps_own_total and units_taken. A week has from, sessions, own, subagents, total, sessions_that_took_a_unit and used_by_sessions_that_took_a_unit, which has own, subagents and total. Each of own, subagents and total has input_tokens, cached_input_tokens, output_tokens and at_least.")
                .arg(since_arg(
                    "Whole weeks from the one this long ago on, such as 7d or 90d, and the sessions with a reply in them",
                ).default_value(SESSIONS_SINCE))
                .arg(facts::transcripts_arg()),
        )
        .subcommand(
            Command::new(CHANGES)
                .about("Show what each merged change cost in tokens and time, and everything spent, on sessions that led to nothing too, divided by the changes merged")
                .after_help("Which session made which change is what facts changes shows: its --help says what a change is and when a session belongs to one. Tokens count as in cost sessions, and those of lanes are read the same way, from their transcripts and not from the log, so they can differ from cost summary. Each session counts once, whoever ran it, and what is copied into a fork, or into a new file a session goes on in, counts only for the session that made it: its tokens, its time and its edits.\n\nEverything spent is every session whose last event is in the period, whole, also what it used before. So a session that ended before the period counts in the line of the change it led to, and not in everything spent. A session with no reply of its own is left out. One that led to a change and whose transcript tells of no tokens counts, and its figures say \"at least\".\n\nTOKENS is IN, CACHED and OUT added up: input not read from the provider's cache, input read from it, and output. TIME is that of facts time without gaps over an hour: from the first event of a session to its last, waiting for a person included. Two sessions open at once count twice, a session and its subagents once.\n\nA session that led to several changes is split evenly between them. How much went to which is not known, so those lines say \"about\". A change made before the period by the same session gets no share.\n\nA change with no session that can be found counts as merged, and the figure per change then says \"at least\". So it does when a session of the period could not be read, or only in part. A session facts list knows from a folder not read here is one of those: --transcripts adds the folder. It says \"around\" when changes may be missing.\n\nA session that edited and led to no merged change was dropped, or its work is not merged yet: facts changes lists each with its branch. One that edited nothing changed no file of this repository, as far as its transcript shows, other than files git ignores.\n\nWith --json it prints one object with the fields of, since, by, changes, changes_only_others_made, per_merged_change, spent, by_outcome (led_to_a_change, edited_and_led_to_none, edited_only_before_the_period and edited_nothing), sessions_that_ended_before_the_period, sessions_not_read, github_not_read and history_is_cut_short. per_merged_change is left out when nothing merged, and its bound is exact, at_least or unsure. A change has pull_request, commit, title, landed, sessions, used (null when no session is known) and is_an_estimate. used, spent and each outcome have sessions, tokens, input_tokens, cached_input_tokens, output_tokens, at_least and seconds_without_long_gaps.")
                .arg(since_arg(
                    "Only changes merged, and sessions with their last event, this recently, such as 12h or 30d",
                ).default_value(CHANGES_SINCE))
                .arg(
                    Arg::new(BY)
                        .long(BY)
                        .value_name("WHOSE")
                        .default_value(<&str>::from(Whose::Both))
                        .value_parser(Whose::VARIANTS.to_vec())
                        .help("Count the sessions people opened, those of lanes, or both. A change only the others made is left out, and one with no known session is always counted"),
                )
                .arg(facts::limit_arg("How many changes to print. --json always has them all"))
                .arg(facts::transcripts_arg()),
        )
        .subcommand(
            Command::new(FORECAST)
                .about("Show for each plan's 5-hour window and week whether it lasts to its reset at the recent rate, or when it runs out")
                .after_help("The rate is the points of the window's share used per hour over the 24 hours up to its newest reading, from readings since the window's last reset only. READ is when that newest reading was taken, and the forecast counts on from there.\n\nA reading is a whole percentage. The earliest and latest times are what the first and last reading of those 24 hours allow when each is one point off, in the direction that brings the end closer or puts it further away.\n\nThe forecast is \"too little data\" when the readings span less than an hour or the share moved less than two points, and when the window has reset since its newest reading.\n\nThe readings are those this factory logged as they changed, and the newest one in the usage file that the factories on this machine share.\n\nWith --json it prints one object with the field windows. Each has provider, window, used_percent, read_at, resets_at, points_per_hour (null with too little data) and outlook. outlook is lasts, runs_out, used_up or too_little_data. runs_out comes with runs_out_at, earliest and latest, where latest is null if the window may last to its reset. lasts comes with earliest, null unless the window may run out before its reset."),
        )
}

fn since_arg(help: &'static str) -> Arg {
    Arg::new(SINCE)
        .long(SINCE)
        .value_parser(wf::parse_report_window)
        .help(help)
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let Some((report, matches)) = matches.subcommand() else {
        anyhow::bail!("cost needs a subcommand: see cost --help");
    };
    if report == FORECAST {
        let usage_file = lane::usage_file();
        let forecast = forecast(hand.state_dir(), usage_file.as_deref(), hand.now())?;
        return hand.show(&forecast.human(), &serde_json::to_value(&forecast)?);
    }
    let since = matches
        .get_one::<SignedDuration>(SINCE)
        .map(|ago| {
            hand.now()
                .checked_sub(*ago)
                .with_context(|| format!("--since {ago} reaches before any time wf can name"))
        })
        .transpose()?;
    if report == SUMMARY {
        let summary = summary(hand.state_dir(), since)?;
        return hand.show(&summary.human(), &serde_json::to_value(&summary)?);
    }
    if report == SESSIONS {
        let since = since.context("cost sessions looks back over a period: give --since AGO")?;
        let opened = opened_sessions(hand, since, &facts::folders(matches))?;
        return hand.show(&opened.human(), &serde_json::to_value(&opened)?);
    }
    if report == CHANGES {
        let since = since.context("cost changes looks back over a period: give --since AGO")?;
        let by: &String = matches
            .get_one(BY)
            .context("cost changes needs to know whose sessions to count: give --by")?;
        let changes = merged_changes(hand, since, &facts::folders(matches), by.parse()?)?;
        let words = changes.human(facts::limit(matches)?);
        return hand.show(&words, &serde_json::to_value(&changes)?);
    }
    let units = units(hand.state_dir(), since)?;
    hand.show(&units.human(), &serde_json::to_value(&units)?)
}

fn cells(figures: &Figures, named: String) -> Vec<String> {
    let total = &figures.total;
    vec![
        figures.attempts_counted.to_string(),
        figures.attempts_not_counted.to_string(),
        figures.implementation.sessions.to_string(),
        figures.repair.sessions.to_string(),
        figures.review.sessions.to_string(),
        total.in_words(total.input_tokens),
        total.in_words(total.cached_input_tokens),
        total.in_words(total.output_tokens),
        total.usage_unknown.to_string(),
        named,
    ]
}

impl Group {
    fn human(&self, name: &str) -> String {
        if self.units.is_empty() {
            return format!("{name}: no units");
        }
        let header = [
            "COUNTED",
            "NOT COUNTED",
            "IMPLEMENTATION",
            "REPAIR",
            "REVIEW",
            "IN",
            "CACHED",
            "OUT",
            "NO USAGE",
            "UNIT",
        ];
        let mut rows = vec![header.map(String::from).to_vec()];
        rows.extend(
            self.units
                .iter()
                .map(|unit| cells(&unit.figures, format!("{} ({})", unit.title, unit.unit))),
        );
        rows.push(cells(&self.totals, format!("total, {name}")));
        format!("{name}\n{}", wf::table(&rows))
    }
}

impl Units {
    pub fn human(&self) -> String {
        [
            self.landed.human("landed"),
            self.in_flight.human("in flight"),
            self.ended_without_landing.human("ended without landing"),
        ]
        .join("\n\n")
    }
}
