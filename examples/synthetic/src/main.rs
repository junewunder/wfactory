use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use clap::{ArgMatches, CommandFactory, Parser};
use synthetic::CHECK;
use synthetic_factory::{Asked, Assigned, GATE, GH_VAR, KIND, Rehearsal, Worked, Workload};
use wf::{
    Ask, BaseMoved, CONFLICT_ROUNDS, Check, Cx, Factory, Gh, Hand, MergeMethod, Merges,
    MustRunTests, Outcome, PullRequest, RunCheck, Said, Script, SignedDuration, Stop, Unit, UnitId,
    Verdict,
};

const REHEARSE: &str = "rehearse";
const APPLY_CHANGE: &str = "apply-change";
const LOOK: SignedDuration = SignedDuration::from_millis(100);
const LONG_ENOUGH_TO_ASK_GH_SEVERAL_TIMES: SignedDuration = SignedDuration::from_secs(2);
const SPARE: SignedDuration = SignedDuration::from_mins(5);
const METHOD: MergeMethod = MergeMethod::Merge;
const ROUNDS: u32 = 3;

#[derive(Debug, Parser)]
#[command(
    name = REHEARSE,
    bin_name = "synthetic-factory rehearse",
    about = "Run real lanes over a generated script of changes in a temporary repository, and say what landed",
    after_help = "Each change is a unit. A scripted session makes the change, the repository's own check gates it, and the factory merges its pull request on a stand-in for GitHub. No model, network or gh is used. Of every 40 changes 28 are independent, 8 come in pairs that edit one file, half of them in conflict, and 4 come in pairs that break each other. Fewer than 10 changes are all independent.\n\nIt prints which changes landed and which got stuck, how often the gate ran, how often the default branch was merged into a pushed branch, and how many changes landed per minute. Then it stops the lanes and removes everything it made, also when it is killed. It exits with a failure if the default branch fails its check at the end."
)]
struct Rehearse {
    #[arg(
        long,
        default_value_t = 1,
        help = "The same seed and number of changes give the same script"
    )]
    seed: u64,
    #[arg(long, value_name = "N", default_value_t = 2, value_parser = clap::value_parser!(u32).range(1..), help = "How many lanes work at once")]
    lanes: u32,
    #[arg(long, value_name = "N", default_value_t = 4, value_parser = clap::value_parser!(u32).range(1..), help = "How many changes the script holds")]
    changes: u32,
    #[arg(long, value_name = "DURATION", default_value = "0s", value_parser = parse_time, help = "How long each session works before it makes its change, such as 60s")]
    session_time: Duration,
    #[arg(long, value_name = "DURATION", default_value = "0s", value_parser = parse_time, help = "How long each gate run takes before the check, such as 30s")]
    gate_time: Duration,
    #[arg(long, value_name = "DURATION", default_value = "15m", value_parser = parse_time, help = "Stop the lanes after this long, even with changes left")]
    time_limit: Duration,
}

fn parse_time(text: &str) -> Result<Duration, String> {
    let given: SignedDuration = text
        .parse()
        .map_err(|error| format!("{error}: write a duration such as 90s or 15m"))?;
    Duration::try_from(given).map_err(|_| String::from("a duration cannot be negative"))
}

fn main() -> ExitCode {
    let revision = wf::revision!();
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_none_or(|first| first != REHEARSE) {
        return factory().main(revision);
    }
    revision.names_this_program();
    match rehearse(&Rehearse::parse_from(args)) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn rehearse(args: &Rehearse) -> anyhow::Result<ExitCode> {
    let asked = Asked {
        workload: Workload {
            seed: args.seed,
            changes: usize::try_from(args.changes)?,
            session_time: args.session_time,
            gate_time: args.gate_time,
        },
        lanes: args.lanes,
        time_limit: args.time_limit,
    };
    let mut rehearsal = Rehearsal::start(&wf::executable()?, asked)?;
    rehearsal.wait_until_settled_or_out_of_time()?;
    let report = rehearsal.report()?;
    println!("{report}");
    rehearsal.stop()?;
    Ok(if report.red.is_none() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn factory() -> Factory {
    let gh = std::env::var(GH_VAR).ok();
    let factory = Factory::new("synthetic-factory")
        .gh(Gh {
            program: PathBuf::from(gh.as_deref().unwrap_or("gh")),
            ..Gh::on(wf::SystemClock)
        })
        .pull_requests(LONG_ENOUGH_TO_ASK_GH_SEVERAL_TIMES)
        .checks_merge_method(METHOD)
        .looks_at_jobs_every(LOOK)
        .looks_for_work_every(LOOK)
        .session_tools(false)
        .program(KIND, land_the_change)
        .command(Rehearse::command(), rehearse_comes_first)
        .command(
            clap::Command::new(APPLY_CHANGE)
                .about(
                    "Make the change of the unit this session works, as the scripted worker does",
                )
                .hide(true),
            apply_the_change,
        )
        .worker(Script {
            command: vec![
                wf::executable()
                    .map(|exe| exe.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| String::from("synthetic-factory")),
                String::from(APPLY_CHANGE),
            ],
        });
    match gh {
        Some(gh) => factory.env(GH_VAR, &gh),
        None => factory,
    }
}

fn rehearse_comes_first(_: &ArgMatches, _: &mut Hand<'_>) -> anyhow::Result<()> {
    bail!(
        "rehearse makes a state directory of its own, so no option goes before it: run synthetic-factory rehearse, then its options"
    )
}

fn apply_the_change(_: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let unit = session_variable("WF_UNIT")?;
    let submit = session_variable("WF_SUBMIT")?;
    let (unit, _) = hand.tracker().show(UnitId(unit.parse()?))?;
    let assigned: Assigned = unit.payload()?;
    std::thread::sleep(assigned.workload.session_time);
    let script = assigned.workload.script();
    let tree = std::env::current_dir()?;
    let (outcome, report) =
        match synthetic_factory::work(&script, assigned.change_in(&script)?, &tree)? {
            Worked::Done(report) => ("done", report),
            Worked::Cant(why) => ("cant", why),
        };
    let submitted = Command::new("sh")
        .arg("-c")
        .arg(format!("{submit} --outcome \"$1\" --report \"$2\""))
        .args(["submit", outcome, &report])
        .status()?;
    ensure!(submitted.success(), "submit failed: {submitted}");
    Ok(())
}

fn session_variable(name: &str) -> anyhow::Result<String> {
    std::env::var(name).with_context(|| {
        format!("{name} is not set: {APPLY_CHANGE} is the scripted worker, which a lane starts")
    })
}

fn gate(workload: &Workload) -> RunCheck {
    let slowed = [
        "sh",
        "-c",
        "sleep \"$1\" && shift && exec \"$@\"",
        "slowed",
        &workload.gate_time.as_secs_f64().to_string(),
    ];
    RunCheck {
        name: GATE.to_owned(),
        command: slowed
            .iter()
            .chain(&CHECK)
            .map(|word| (*word).to_owned())
            .collect(),
        time_limit: with_spare(workload.gate_time),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}

fn with_spare(time: Duration) -> SignedDuration {
    SignedDuration::try_from(time)
        .unwrap_or(SignedDuration::MAX)
        .saturating_add(SPARE)
}

fn land_the_change(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let Assigned { workload, .. } = unit.payload()?;
    let gate = vec![Check::Run(gate(&workload))];
    let ask = Ask {
        prompt: unit.body.clone(),
        time_limit: with_spare(workload.session_time),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    };
    let workspace = cx.workspace()?;
    let mut failed = String::new();
    for _ in 0..ROUNDS {
        let candidate = match cx.session_until_settled(&workspace, &ask, 1)? {
            Said::Done { candidate, .. } => candidate,
            Said::Cant { why, .. } => return Ok(Outcome::Cant { why }),
            Said::Needs { question, .. } => return Ok(Outcome::Needs { question }),
            Said::HandsBack { why, .. } | Said::Waits { report: why, .. } => {
                return Ok(Outcome::HandedBack { why });
            }
            Said::Silent => {
                return Ok(Outcome::HandedBack {
                    why: String::from("the session ended without submitting"),
                });
            }
            Said::Lost { how } => return Ok(Outcome::HandedBack { why: how }),
        };
        match cx.check(&workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => {
                return cx.land_by_pull_request(
                    &workspace,
                    checked,
                    &PullRequest {
                        title: unit.title.clone(),
                        body: unit.body.clone(),
                        merges: Merges::Factory,
                        method: METHOD,
                        fix: ask,
                        review: None,
                        gate,
                        after_review: Vec::new(),
                        rounds: ROUNDS,
                        base_moved: BaseMoved::Rechecks {
                            times: CONFLICT_ROUNDS,
                        },
                        conflict_rounds: CONFLICT_ROUNDS,
                        resolvers: Vec::new(),
                        remarks_send_it_back: false,
                    },
                );
            }
            Verdict::Fail(findings) => failed = findings.output(),
            Verdict::NoVerdict { check, why } => {
                return Ok(Outcome::HandedBack {
                    why: format!("{check} gave no verdict: {why}"),
                });
            }
        }
    }
    Ok(Outcome::Cant {
        why: format!("{ROUNDS} rounds did not pass the check: {failed}"),
    })
}
