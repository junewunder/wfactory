use anyhow::Context;
use wf::clap::{Arg, ArgMatches, Command};
use wf::{Factory, Hand, SignedDuration};

use crate::figures::Figures;
use crate::summary::summary;
use crate::units::{Group, Units, units};

const UNITS: &str = "units";
const SUMMARY: &str = "summary";
const SINCE: &str = "since";

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    Command::new("cost")
        .about("Show what the factory's sessions used")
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
