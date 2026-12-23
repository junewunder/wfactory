use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use wf::clap::{self, ArgMatches, Command, FromArgMatches, Subcommand};
use wf::report::{self, LoggedCall, SessionKey, Sources, Step, shell};
use wf::{Factory, Hand, SignedDuration, anyhow, json};

use super::{GUIDES, Guide};
use crate::on_edit;

#[derive(Subcommand)]
enum GuideCommand {
    #[command(
        about = "Show which attempts were offered each guide, which opened it and how often a hook delivered it",
        after_help = "An attempt counts once per guide, across all its sessions. A Read or a shell command that reads the gathered guide file counts as an open. This includes commands passed to sh, bash or zsh with -c or -lc. Each delivery by an edit hook counts separately, even when the attempt had no offer."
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

pub fn register(factory: Factory) -> Factory {
    factory.command(
        GuideCommand::augment_subcommands(Command::new("guides").about("Report on session guides"))
            .subcommand_required(true),
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let GuideCommand::Used { since } = GuideCommand::from_arg_matches(matches)?;
    let since_micros = wf::since_micros(hand.now(), since)?;
    let reader = logdb::Reader::open(&wf::log_path(hand.state_dir()), None)?;
    let events = |name: &str| {
        reader.events(&logdb::Filter {
            name: Some(name.to_owned()),
            since_micros,
            limit: u32::MAX,
            ..Default::default()
        })
    };
    let given = events("arm.given")?;
    let mut offers = offered_by_guide(&given);
    let deliveries = events(on_edit::DELIVERED)?;
    let sources = if offers.is_empty() {
        Sources::default()
    } else {
        report::load(&reader, false, hand.state_dir(), since_micros)?
    };
    let guides: Vec<_> = GUIDES
        .iter()
        .map(|guide| {
            let attempts = offers.remove(guide.name).unwrap_or_default();
            usage(guide, attempts, &deliveries, &sources)
        })
        .collect();
    let human = guides
        .iter()
        .map(Usage::human)
        .collect::<Vec<_>>()
        .join("\n");
    hand.show(&human, &json!({ "guides": guides }))
}

#[derive(Serialize)]
struct Usage {
    name: &'static str,
    cue: &'static str,
    offered: usize,
    opened: usize,
    delivered: usize,
    attempts: Vec<Attempt>,
}

#[derive(Serialize)]
struct Attempt {
    unit: i64,
    attempt: i64,
    opened: bool,
}

fn offered_by_guide(given: &[logdb::EventRow]) -> BTreeMap<&str, BTreeMap<SessionKey, Attempt>> {
    let mut offers = BTreeMap::new();
    for row in given {
        if let Some(names) = row.fields["guides"].as_str()
            && let Some(session @ SessionKey::OfUnit { unit, attempt, .. }) =
                report::session_of(&row.fields)
        {
            for name in names.split(',').filter(|name| !name.is_empty()) {
                offers.entry(name).or_insert_with(BTreeMap::new).insert(
                    session.without_job(),
                    Attempt {
                        unit,
                        attempt,
                        opened: false,
                    },
                );
            }
        }
    }
    offers
}

fn usage(
    guide: &Guide,
    mut attempts: BTreeMap<SessionKey, Attempt>,
    deliveries: &[logdb::EventRow],
    sources: &Sources,
) -> Usage {
    let path = Path::new(lane::GATHERED_DIR).join(guide.file_name());
    for call in &sources.calls {
        if call.step == Step::Session
            && let Some(attempt) = attempts.get_mut(&call.session.without_job())
            && !attempt.opened
        {
            attempt.opened = reads(call, call.directory(&sources.workspaces), &path);
        }
    }
    Usage {
        name: guide.name,
        cue: guide.cue,
        offered: attempts.len(),
        opened: attempts.values().filter(|attempt| attempt.opened).count(),
        delivered: deliveries
            .iter()
            .filter(|row| row.fields["guide"] == guide.name)
            .count(),
        attempts: attempts.into_values().collect(),
    }
}

fn reads(call: &LoggedCall, workspace: Option<&Path>, guide: &Path) -> bool {
    let matches = |path: String| Path::new(&report::relative(&path, workspace)) == guide;
    match call.tool.as_str() {
        report::READ_TOOL => report::read_path(&call.input).is_some_and(matches),
        report::BASH_TOOL => shell_reads(&call.input, &matches),
        _ => false,
    }
}

fn shell_reads(command: &str, matches: &impl Fn(String) -> bool) -> bool {
    shell::pipelines(command)
        .iter()
        .flat_map(|pipeline| &pipeline.commands)
        .any(|simple| {
            if let [program, "-c" | "-lc", script, ..] = simple.program_and_arguments().as_slice()
                && matches!(program.rsplit('/').next(), Some("sh" | "bash" | "zsh"))
            {
                return shell_reads(script, matches);
            }
            simple.reads().into_iter().any(matches)
        })
}

impl Usage {
    fn human(&self) -> String {
        let mut lines = vec![format!(
            "{} ({})\n  {} offered, {} opened, {} delivered",
            self.cue, self.name, self.offered, self.opened, self.delivered
        )];
        for Attempt {
            unit,
            attempt,
            opened,
        } in &self.attempts
        {
            let read = if *opened { "opened" } else { "no read logged" };
            lines.push(format!("  unit {unit}, attempt {attempt}  {read}"));
        }
        lines.join("\n")
    }
}
