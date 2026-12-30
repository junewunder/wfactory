#![deny(clippy::print_stdout, clippy::print_stderr)]

mod breach;
mod fault;
mod injector;
mod kill;
mod landed;
mod leftovers;
mod on_disk;
mod pairs;
mod plan;
mod promises;
mod random;
mod recovery;
mod report;
mod reproduction;
mod rig;
mod service_manager;
mod settled;
mod solutions;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use clap::Parser;
use clap::builder::PossibleValuesParser;
use jiff::{SignedDuration, Timestamp};

pub use breach::Breach;
pub use landed::{Remote, unchecked_landings};
pub use plan::{Number, Plan};
pub use promises::breaches;
pub use report::{Ended, Report};
pub use solutions::functions;

use fault::Run;
use injector::Injector;
use leftovers::Leftovers;
use pairs::{Candidates, PairResult};
use reproduction::Reproductions;
use rig::Rig;

#[derive(Debug, Parser)]
#[command(
    bin_name = "cargo xtask soak",
    about = "Run the toy factory with scripted workers for a bounded time and report what became of every unit",
    after_help = "Starts a real run under the systemd user session, in a repository, state directory and services of its own, and stops all of it at the end. Once --for has passed or the queue drains, undoes any reversible fault and, unless the queue drained, waits for the run to settle. Then judges every unit before the run stops, changing nothing. A unit is done with its function on the default branch, or still moving, or needs a person, each with its reason, or neither done nor explained: its holder has no live service and its lease has lapsed, a lane could take it and sat idle, work its session committed is on no branch, or the store holds no unit for a function the run was seeded with. Lists the units of each by title then id, with a lane left down under what needs a person. A kill sends SIGKILL to the selected service or pair of services and has no undo. Lane kills require a claim held by that lane. The toy normally rebases in the lander. With --faults, prints the fault plan first and each fault as it is injected and undone, and reports for each when it was injected and undone and how long after that the store has its unit taken up, handed off, finished or landed. With --pairs, times the recovery of both faults of a pair from the end of the later one, and says for each pair when both were active and whether the checks passed: a breach counts against the last pair to strike its unit, or else the last pair of all, and one that names no unit against every pair before it. A recovery longer than the recovers_within of the fault's record in soak/faults is slow, and a unit that did not move again before the run stopped is not recovered. After the run has stopped, reads state.db and log.db and names each unit that two holders had at once, that had jobs of two attempts alive at once or whose transitions do not follow on, and each state change that only one of the two records. If the log lacks one, first runs status for up to 20 seconds, since the next command to open the store logs what a killed process saved and did not log. Then compares the remote's default branch with the checks and landings in the store, and names each commit that landed unchecked. Then lists the processes, services, unit files, git locks and work trees of done units the run left behind, and removes only the services, their files and its own temporary directory. Exits non-zero on any of those, or when a unit is neither done nor explained, or when a recovery is slow or never came. With --reproductions, writes a file for each promise the run broke and each unit neither done nor explained and each thing it left behind, which reads as an issue: the plan, what broke, what the log said about its unit, if it has one, from the fault to the breach, and the command that reruns it. It prints where each file is and files nothing. The last line printed is the command that runs the same plan again."
)]
pub struct Options {
    #[arg(
        long = "for",
        value_name = "LENGTH",
        default_value = "5m",
        value_parser = length,
        help = "Stop this long after the run is up, such as 5s or 10m, unless the queue drains first"
    )]
    pub bound: Duration,
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..), help = "How many lanes the run keeps")]
    pub lanes: u32,
    #[arg(
        long = "function",
        value_name = "NAME",
        value_parser = PossibleValuesParser::new(functions()),
        help = "File a unit for this function; repeat it for more [default: every one]"
    )]
    pub functions: Vec<String>,
    #[arg(
        long = "hold",
        value_name = "NAME",
        value_parser = PossibleValuesParser::new(functions()),
        help = "Have this function's worker start and never finish; repeat it for more"
    )]
    pub held: Vec<String>,
    #[arg(
        long,
        default_value_t = 0,
        help = "Draw the fault plan from this number: the same seed, faults and units give the same plan"
    )]
    pub seed: u64,
    #[arg(
        long,
        value_name = "NAME,NAME",
        value_delimiter = ',',
        value_parser = fault_name,
        help = "Inject stalled-worker, remote-away, remote-rewound, store-locked, store-moved, tree-deleted, lock-left, worker-fails, starts-refused, starts-slow or kill-TARGET@STEP when the selected unit has the step open. remote-away takes the bare remote away for a second by default. remote-rewound needs a prior landing. It records the commit it removes and fails the run if it comes back. A unit stopped for carrying that commit is expected to be stuck and name it. store-locked holds a write transaction on the state database, by default for longer than a writer waits for it. store-moved sets the version of the state database one past what the toy understands, then restores it and runs up. tree-deleted deletes the directory of the unit's work tree during its session. lock-left leaves an empty lock file as a killed git would: beside the index of the unit's work tree when the plan strikes its session, beside the unit's branch when it strikes a check. The factory removes the branch's lock only when it is in the way and two minutes old, so a run that ends sooner lists it as left behind. worker-fails makes every worker exit non-zero at once. starts-refused makes the service manager refuse every start, and starts-slow makes it take longer over each. Say how long a fault stands with NAME:LENGTH, such as store-locked:90s, except remote-rewound, tree-deleted, lock-left and the kills, which nothing undoes. Name a fault twice to inject it twice, one at a time. A tree already gone or a lock already there cannot be struck again, so tree-deleted and lock-left then wait, for the unit's next attempt or for the lock to go. Use --faults kill alone to list the kills without starting a run"
    )]
    pub faults: Vec<String>,
    #[arg(
        long,
        value_name = "N",
        requires = "faults",
        value_parser = clap::value_parser!(u32).range(1..),
        help = "Inject N pairs drawn from --faults instead of each fault alone. Two faults that can strike at one step wait until both can, a kill for its target to run and a fault on disk for a tree to delete or room for its lock, and are injected in the same look at the store. The second fault of any other pair is injected before the undo of the first, or within a few seconds of a first fault that nothing undoes, or not at all. No pair holds one fault twice or two that a never_paired_with in soak/faults keeps apart. N may be no more than fit in --for at the longest a pair of these faults can stand, with time for each to recover"
    )]
    pub pairs: Option<u32>,
    #[arg(
        long,
        help = "Seed the toy in this directory and leave it there, instead of in a temporary one removed at the end"
    )]
    pub dir: Option<PathBuf>,
    #[arg(
        long,
        value_name = "DIR",
        help = "Write a file into this directory for each promise the run broke and each thing it left behind, to start a fix from; a run with neither writes no file"
    )]
    pub reproductions: Option<PathBuf>,
}

fn fault_name(text: &str) -> Result<String, String> {
    if text == "kill" {
        return Ok(text.to_owned());
    }
    let fault = fault::named(text)?;
    match (text.split_once(':'), fault.undo) {
        (Some((name, _)), Some(undo)) => {
            let stands = length_in_one_word(undo.after).map_err(|error| error.to_string())?;
            Ok(format!("{name}:{stands}"))
        }
        _ => Ok(text.to_owned()),
    }
}

fn length_in_one_word(length: Duration) -> Result<String, jiff::Error> {
    Ok(format!("{:#}", SignedDuration::try_from(length)?).replace(' ', ""))
}

impl Options {
    fn chosen(&self) -> Vec<&str> {
        functions()
            .into_iter()
            .filter(|name| {
                self.functions.is_empty() || self.functions.iter().any(|chosen| chosen == name)
            })
            .collect()
    }

    pub fn plan(&self) -> anyhow::Result<Plan> {
        ensure!(
            !self.faults.iter().any(|name| name == "kill"),
            "use --faults kill alone to list the kills, or name each kill with kill-TARGET@STEP"
        );
        let faults = self
            .faults
            .iter()
            .map(|name| fault::named(name).map_err(anyhow::Error::msg))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let not_held: Vec<i64> = (1..)
            .zip(self.chosen())
            .filter(|(_, function)| !self.held.iter().any(|held| held == function))
            .map(|(unit, _)| unit)
            .collect();
        ensure!(
            faults.is_empty() || !not_held.is_empty(),
            "--faults has no unit to strike, as --hold holds the worker of every one: hold fewer, or add --function"
        );
        let Some(pairs) = self.pairs else {
            return Plan::draw(self.seed, &faults, &not_held);
        };
        let pairs = usize::try_from(pairs)?;
        let candidates = Candidates::among(&faults)?;
        candidates.refuse_more_than_fit(pairs, self.bound)?;
        Plan::draw_pairs(self.seed, pairs, candidates, &not_held)
    }

    pub fn rerun(&self) -> anyhow::Result<String> {
        let length = length_in_one_word(self.bound)?;
        let mut command = format!(
            "cargo xtask soak --for {length} --lanes {} --seed {}",
            self.lanes, self.seed
        );
        for function in &self.functions {
            command.push_str(&format!(" --function {function}"));
        }
        for held in &self.held {
            command.push_str(&format!(" --hold {held}"));
        }
        if !self.faults.is_empty() {
            command.push_str(&format!(" --faults {}", self.faults.join(",")));
        }
        if let Some(pairs) = self.pairs {
            command.push_str(&format!(" --pairs {pairs}"));
        }
        Ok(command)
    }
}

fn length(text: &str) -> Result<Duration, String> {
    SignedDuration::from_str(text)
        .ok()
        .and_then(|length| Duration::try_from(length).ok())
        .filter(|length| !length.is_zero())
        .ok_or_else(|| format!("{text:?} is not a length: give one such as 5s or 10m"))
}

#[derive(Debug, Clone)]
pub struct Programs {
    pub toy: PathBuf,
    pub toy_seed: PathBuf,
}

impl Programs {
    pub fn beside(dir: &Path) -> Programs {
        Programs {
            toy: dir.join("toy"),
            toy_seed: dir.join("toy-seed"),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Clock<'a> {
    pub elapsing: &'a dyn Fn() -> Instant,
    pub wall: &'a dyn Fn() -> Timestamp,
}

pub fn run(
    programs: &Programs,
    options: &Options,
    clock: Clock<'_>,
    out: &mut dyn Write,
) -> anyhow::Result<ExitCode> {
    if options.faults == ["kill"] {
        for kill in fault::kills() {
            writeln!(out, "{kill}")?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let chosen = options.chosen();
    for held in &options.held {
        ensure!(
            chosen.contains(&held.as_str()),
            "--hold {held} holds no worker, as no unit is filed for {held}: add --function {held}"
        );
    }
    let plan = options.plan()?;
    let rerun = options.rerun()?;
    if let Some(into) = &options.reproductions {
        std::fs::create_dir_all(into)
            .with_context(|| format!("cannot make --reproductions {}", into.display()))?;
    }
    write!(out, "{plan}")?;
    let finished = match &options.dir {
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            soak(
                programs,
                options,
                &chosen,
                &plan,
                &dir.canonicalize()?,
                clock,
                out,
            )?
        }
        None => {
            let dir = tempfile::tempdir()?;
            soak(
                programs,
                options,
                &chosen,
                &plan,
                &dir.path().canonicalize()?,
                clock,
                out,
            )?
        }
    };
    let Finished {
        report,
        leftovers,
        pairs,
        reproductions,
    } = finished;
    write!(out, "{report}{leftovers}")?;
    if !pairs.is_empty() {
        writeln!(out, "each pair of faults:")?;
    }
    for pair in pairs {
        writeln!(out, "  {pair}")?;
    }
    for written in reproductions {
        match written {
            Ok(path) => writeln!(out, "to start a fix from: {}", path.display())?,
            Err(error) => writeln!(out, "a reproduction could not be written: {error:#}")?,
        }
    }
    writeln!(out, "run this plan again: {rerun}")?;
    Ok(if leftovers.is_empty() {
        report.exit()
    } else {
        ExitCode::FAILURE
    })
}

struct Finished {
    report: Report,
    leftovers: Leftovers,
    pairs: Vec<PairResult>,
    reproductions: Vec<anyhow::Result<PathBuf>>,
}

fn soak(
    programs: &Programs,
    options: &Options,
    chosen: &[&str],
    plan: &Plan,
    dir: &Path,
    clock: Clock<'_>,
    out: &mut dyn Write,
) -> anyhow::Result<Finished> {
    let rig = Rig::seed(programs, dir, chosen, &options.held, clock)?;
    let function_of = |unit| {
        (1..)
            .zip(chosen)
            .find_map(|(id, function)| (id == unit).then_some(*function))
    };
    let faulted = Run {
        root: dir,
        repo: rig.repo(),
        database: rig.database(),
        up: &|| rig.up_again(),
    };
    let mut injector = Injector::new(
        plan,
        &faulted,
        rig.remote()?,
        function_of,
        rig.read_store()?,
        clock.wall,
        rig.kills(),
    )?;
    rig.up(options.lanes)?;
    let ended = rig.until_drained(options.bound, |now| {
        injector.look(now, out)?;
        Ok(injector.awaits())
    });
    let undone = injector
        .end(out)
        .context("the last faults could not be ended");
    let ended = ended?;
    undone?;
    let verdict = rig.judged_once_settled(chosen, &injector.remote);
    let judged_at = (clock.wall)();
    let recoveries = injector.recoveries();
    rig.down()?;
    let report = Report::new(
        ended,
        verdict?,
        recoveries?,
        rig.breaches(&injector.remote)?,
    );
    let leftovers = rig.leftovers()?;
    let mut broken = report.broken_promises(judged_at);
    broken.extend(leftovers.breaches());
    let pairs = PairResult::of_each(report.recoveries(), &broken)?;
    let reproductions = match &options.reproductions {
        Some(into) => Reproductions {
            options,
            plan,
            recoveries: report.recoveries(),
            root: dir,
            log: &rig.log(),
        }
        .write_each(&broken, into),
        None => Vec::new(),
    };
    Ok(Finished {
        report,
        leftovers,
        pairs,
        reproductions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Options, clap::Error> {
        Options::try_parse_from([&["soak"], args].concat())
    }

    #[test]
    fn every_function_is_soaked_unless_some_are_named() {
        assert_eq!(parsed(&[]).unwrap().chosen(), functions());
        let two = parsed(&["--function", "roman", "--function", "clamp"]).unwrap();
        assert_eq!(two.chosen(), ["clamp", "roman"]);
    }

    #[test]
    fn a_length_of_nothing_or_an_unknown_function_is_refused() {
        for args in [["--for", "0s"], ["--for", "-5s"], ["--function", "made_up"]] {
            assert!(parsed(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn the_rerun_command_parses_back_to_the_same_run_and_plan() {
        for args in [
            vec![],
            vec![
                "--faults",
                "kill-lane@rebase,remote-away:2s,remote-rewound,stalled-worker,starts-slow,store-locked:90s,worker-fails:5s,store-moved,starts-refused,kill-lane-with-job@session",
            ],
            vec![
                "--faults",
                "store-locked:1m 30s,store-moved:1 minute 30 seconds",
            ],
            vec![
                "--faults",
                "stalled-worker,store-locked:20s,kill-lane@session,kill-lander@push",
                "--pairs",
                "3",
                "--seed",
                "4",
            ],
            vec![
                "--for",
                "90s",
                "--seed",
                "18446744073709551615",
                "--faults",
                "stalled-worker",
            ],
            vec![
                "--for",
                "1500ms",
                "--lanes",
                "2",
                "--function",
                "clamp",
                "--function",
                "roman",
                "--function",
                "chunks",
                "--hold",
                "clamp",
                "--seed",
                "9",
                "--faults",
                "stalled-worker,stalled-worker,tree-deleted,lock-left",
                "--dir",
                "/tmp/left-out",
                "--reproductions",
                "/tmp/left-out-too",
            ],
        ] {
            let options = parsed(&args).unwrap();
            let command = options.rerun().unwrap();
            let again = command.strip_prefix("cargo xtask ").unwrap();
            let mut again = Options::try_parse_from(again.split(' ')).unwrap();
            assert_eq!(
                again.plan().unwrap().to_string(),
                options.plan().unwrap().to_string()
            );
            again.dir.clone_from(&options.dir);
            again.reproductions.clone_from(&options.reproductions);
            assert_eq!(format!("{again:?}"), format!("{options:?}"), "{command}");
        }
    }

    #[test]
    fn a_fault_given_a_length_stands_that_long_and_a_kill_takes_none() {
        let planned = |fault| {
            parsed(&["--function", "clamp", "--faults", fault])
                .unwrap()
                .plan()
                .unwrap()
                .to_string()
        };
        assert!(planned("store-locked:90s").contains("1. store-locked for 90s once unit 1"));
        assert!(planned("store-locked").contains("1. store-locked for 40s once unit 1"));
        for (fault, why) in [
            ("store-moved:0s", "is not a length"),
            ("kill-lane@session:5s", "without a length"),
            ("lock-left:5s", "without a length"),
            ("made-up", "stalled-worker, store-locked, store-moved"),
        ] {
            let refused = parsed(&["--faults", fault]).unwrap_err().to_string();
            assert!(refused.contains(why), "{refused}");
        }
    }

    #[test]
    fn pairs_need_faults_and_no_more_of_them_than_fit_in_the_run() {
        assert!(parsed(&["--pairs", "1"]).is_err());
        assert!(
            parsed(&[
                "--faults",
                "stalled-worker,kill-lane@session",
                "--pairs",
                "0"
            ])
            .is_err()
        );
        let refused = |faults, pairs| {
            parsed(&["--for", "5m", "--faults", faults, "--pairs", pairs])
                .unwrap()
                .plan()
                .map(|plan| plan.to_string())
                .map_err(|error| error.to_string())
        };
        assert!(refused("store-locked,kill-lane@session", "5").is_ok());
        let past = refused("store-locked,kill-lane@session", "6").unwrap_err();
        assert!(past.contains("the cap of 5 for --for 300s"), "{past}");
        let apart = refused("store-locked,store-moved", "1").unwrap_err();
        assert!(apart.contains("never_paired_with"), "{apart}");
    }

    #[test]
    fn listing_the_kills_never_starts_the_toy_and_every_choice_plans_the_named_step() {
        let options = parsed(&["--faults", "kill"]).unwrap();
        let clock = Clock {
            elapsing: &|| panic!("no run to time"),
            wall: &|| panic!("no run to time"),
        };
        let mut out = Vec::new();
        let exit = run(
            &Programs::beside(Path::new("/nowhere")),
            &options,
            clock,
            &mut out,
        )
        .unwrap();
        assert_eq!(exit, ExitCode::SUCCESS);
        let listed = String::from_utf8(out).unwrap();
        for choice in [
            "kill-keeper@session",
            "kill-lane@rebase",
            "kill-lander@push",
            "kill-session-job@session",
            "kill-check-job@check",
            "kill-lane-with-job@session",
        ] {
            assert!(
                listed.lines().any(|line| line == choice),
                "list {choice} with --faults kill"
            );
        }
        for choice in listed.lines() {
            let plan = parsed(&["--faults", choice]).unwrap().plan().unwrap();
            let planned = &plan.entries[0].first;
            assert_eq!(
                choice,
                format!("{}@{}", planned.fault.name, planned.trigger.step)
            );
            assert!(planned.fault.undo.is_none());
        }
    }

    #[test]
    fn a_step_the_toy_never_journals_is_refused_by_name() {
        let refused = parsed(&["--faults", "kill-lane@invented"])
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("invented") && refused.contains("rebase"),
            "{refused}"
        );
        assert!(parsed(&["--faults", "kill-session-job@check"]).is_err());
        assert!(parsed(&["--faults", "kill-keeper"]).is_err());
        assert!(
            parsed(&["--faults", "kill,stalled-worker"])
                .unwrap()
                .plan()
                .is_err()
        );
    }

    #[test]
    fn faults_spare_the_held_units_and_are_refused_when_every_unit_is_held() {
        let two = [
            "--function",
            "clamp",
            "--function",
            "roman",
            "--hold",
            "clamp",
        ];
        for seed in 0..20 {
            let seed = seed.to_string();
            let args = [&two[..], &["--faults", "stalled-worker", "--seed", &seed]].concat();
            let plan = parsed(&args).unwrap().plan().unwrap();
            assert_eq!(plan.entries[0].first.trigger.unit, 2);
        }
        let all = [&two[..], &["--hold", "roman", "--faults", "stalled-worker"]].concat();
        let refused = parsed(&all).unwrap().plan().unwrap_err().to_string();
        assert!(refused.contains("no unit to strike"), "{refused}");
    }

    #[test]
    fn a_hold_on_a_function_with_no_unit_is_refused_before_anything_starts() {
        let options = parsed(&["--function", "clamp", "--hold", "roman"]).unwrap();
        let nowhere = Programs::beside(Path::new("/nowhere"));
        let unread = Clock {
            elapsing: &|| panic!("nothing may start"),
            wall: &|| panic!("nothing may start"),
        };
        let refused = run(&nowhere, &options, unread, &mut Vec::new()).unwrap_err();
        assert!(
            refused.to_string().contains("add --function roman"),
            "{refused}"
        );
    }
}
