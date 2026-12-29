use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::path::Path;

use os::EarlierPeak;
use store::{Moved, Store};
use wf::report::shell::{Ran, everything_ran_from, only_reads, program_named, told_by_exit};

use super::job_line::{SHELLS_OF_A_SESSION, is_a_job_line, is_plain};
use super::{ENDS_THE_OPTIONS, HEAVY_ABOVE_ONE_IN, is_listed};

const GIVES_A_SCRIPT: &str = "-c";
const STILL_BEING_MADE: i64 = 0;
const USES_A_VARIABLE: char = '$';
const ONLY_TELLS: &[&str] = &["--help", "--version"];
const ONLY_TELLS_AT_THE_END: &str = "-h";
const WEIGHS_NOTHING: &[&str] = &[
    ".",
    ":",
    "bash",
    "break",
    "case",
    "chmod",
    "command",
    "continue",
    "cp",
    "dash",
    "date",
    "do",
    "done",
    "env",
    "eval",
    "exec",
    "exit",
    "export",
    "flock",
    "for",
    "ionice",
    "kill",
    "let",
    "ln",
    "mkdir",
    "mktemp",
    "mv",
    "nice",
    "nohup",
    "popd",
    "printf",
    "pushd",
    "rm",
    "set",
    "setsid",
    "sh",
    "source",
    "ssh",
    "stdbuf",
    "sudo",
    "systemd-run",
    "tee",
    "time",
    "timeout",
    "touch",
    "unset",
    "wait",
    "watch",
    "xargs",
    "zsh",
];

pub fn may_weigh_something(ran: &Ran) -> bool {
    let args: Vec<&str> = ran.args.iter().map(String::as_str).collect();
    let mut its_own = args.iter().take_while(|word| **word != ENDS_THE_OPTIONS);
    let only_tells = its_own.any(|word| ONLY_TELLS.contains(word))
        || args.last() == Some(&ONLY_TELLS_AT_THE_END);
    !only_tells
        && !WEIGHS_NOTHING.contains(&ran.program.as_str())
        && !only_reads(&ran.program, &args)
        && !is_a_job_line(ran)
}

pub fn is_the_same(one: &Ran, other: &Ran) -> bool {
    one.program == other.program && one.args == other.args
}

pub struct Known {
    store: Option<Store>,
    share: Option<u64>,
}

pub struct Weighed<'a> {
    pub ran: &'a Ran,
    pub reached: Option<EarlierPeak>,
}

struct Wanted<'a> {
    ran: &'a Ran,
    runs: Vec<Peaks>,
}

#[derive(Clone, Copy)]
struct Peaks {
    held: Option<u64>,
    with_files: Option<u64>,
}

#[derive(Clone, Copy)]
struct RunIn {
    was_beside_others: bool,
    exit_zero_means_it_passed: bool,
}

fn is_made_or_upgraded_first(store: Moved) -> bool {
    (STILL_BEING_MADE..store.understood).contains(&store.found)
}

impl Known {
    pub fn in_state(state_dir: &Path, memory: Option<u64>) -> anyhow::Result<Known> {
        let database = state_dir.join(wf::DATABASE_FILE);
        let store = if database.exists() {
            match Store::open_to_read(&database) {
                Err(store::Error::Moved(moved)) if is_made_or_upgraded_first(moved) => None,
                opened => Some(opened?),
            }
        } else {
            None
        };
        Ok(Known {
            store,
            share: memory.map(|memory| memory / HEAVY_ABOVE_ONE_IN),
        })
    }

    fn peaks_of(&self, wanted: &[&Ran], call: &[Ran]) -> anyhow::Result<Vec<Option<EarlierPeak>>> {
        let mut wanted: Vec<Wanted<'_>> = wanted.iter().copied().map(Wanted::of).collect();
        if let (Some(store), Some(share)) = (&self.store, self.share)
            && !wanted.is_empty()
        {
            let programs: Vec<&str> = wanted
                .iter()
                .map(|wanted| wanted.ran.program.as_str())
                .collect();
            let mut read: BTreeMap<Vec<String>, Vec<Option<RunIn>>> = BTreeMap::new();
            jobs::latest_runs_naming(store.sql()?, &programs, |before| {
                let peaks = Peaks {
                    held: before.held_peak,
                    with_files: before.peak_with_files,
                };
                let succeeded = before.succeeded;
                let found = read.entry(before.command).or_insert_with_key(|command| {
                    wanted
                        .iter()
                        .map(|wanted| RunIn::found(wanted.ran, call, command))
                        .collect()
                });
                for (wanted, found) in wanted.iter_mut().zip(found) {
                    if let Some(found) = found
                        && !wanted.has_enough()
                        && found.speaks_for_it(&peaks, succeeded, share)
                    {
                        wanted.runs.push(peaks);
                    }
                }
                if wanted.iter().all(Wanted::has_enough) {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })?;
        }
        Ok(wanted.iter().map(Wanted::peak).collect())
    }
}

impl<'a> Wanted<'a> {
    fn of(ran: &'a Ran) -> Wanted<'a> {
        Wanted {
            ran,
            runs: Vec::new(),
        }
    }

    fn has_enough(&self) -> bool {
        self.runs.len() == jobs::EARLIER_RUNS
    }

    fn peak(&self) -> Option<EarlierPeak> {
        let counts_files = self.runs.iter().all(|run| run.held.is_none());
        self.runs
            .iter()
            .filter_map(|run| {
                if counts_files {
                    run.with_files
                } else {
                    run.held
                }
            })
            .max()
            .map(|bytes| EarlierPeak {
                bytes,
                counts_files,
            })
    }
}

impl RunIn {
    fn found(ran: &Ran, call: &[Ran], command: &[String]) -> Option<RunIn> {
        let text = lane::shell_join(command);
        if !text.contains(USES_A_VARIABLE)
            && ran
                .args
                .iter()
                .any(|arg| is_plain(arg) && !text.contains(arg))
        {
            return None;
        }
        let all = everything_ran_from(&text, Path::new("/"));
        let (same, others): (Vec<_>, Vec<_>) = all
            .iter()
            .map(|found| &found.ran)
            .filter(|ran| may_weigh_something(ran))
            .partition(|found| is_the_same(found, ran));
        if same.is_empty() {
            return None;
        }
        let script = match command {
            [shell, gives, script]
                if gives == GIVES_A_SCRIPT
                    && SHELLS_OF_A_SESSION.contains(&program_named(shell).as_str()) =>
            {
                script
            }
            _ => &text,
        };
        Some(RunIn {
            was_beside_others: others
                .iter()
                .any(|other| !call.iter().any(|ran| is_the_same(ran, other))),
            exit_zero_means_it_passed: told_by_exit(script, None)
                .iter()
                .any(|told| told.zero_means_it_passed && is_the_same(&told.ran, ran)),
        })
    }

    fn speaks_for_it(self, peaks: &Peaks, succeeded: bool, share: u64) -> bool {
        if peaks.held.or(peaks.with_files) > Some(share) {
            !self.was_beside_others
        } else {
            succeeded && self.exit_zero_means_it_passed
        }
    }
}

pub fn weighed<'a>(
    call: &'a [Ran],
    listed: &[&str],
    known: &Known,
) -> anyhow::Result<Vec<Weighed<'a>>> {
    let mut wanted: Vec<&Ran> = Vec::new();
    for ran in call.iter().filter(|ran| may_weigh_something(ran)) {
        if !wanted.iter().any(|earlier| is_the_same(earlier, ran)) {
            wanted.push(ran);
        }
    }
    let peaks = known.peaks_of(&wanted, call)?;
    Ok(wanted
        .into_iter()
        .zip(peaks)
        .filter(|(ran, peak)| match peak {
            Some(peak) => known.share.is_some_and(|share| peak.bytes > share),
            None => is_listed(ran, listed),
        })
        .map(|(ran, reached)| Weighed { ran, reached })
        .collect())
}
