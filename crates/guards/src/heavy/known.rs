use std::path::Path;

use jobs::PeakBefore;
use store::Store;
use wf::report::shell::{Ran, everything_ran_from, only_reads};

use super::job_line::is_a_job_line;
use super::{ENDS_THE_OPTIONS, HEAVY_ABOVE_ONE_IN, is_listed};

const MOST_JOBS_READ: u32 = 200;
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

fn is_the_same(one: &Ran, other: &Ran) -> bool {
    one.program == other.program && one.args == other.args
}

pub struct Known {
    store: Option<Store>,
    share: Option<u64>,
}

pub struct Weighed<'a> {
    pub ran: &'a Ran,
    pub reached: Option<u64>,
}

struct EarlierRun {
    peak: u64,
    was_beside_others: bool,
}

impl Known {
    pub fn in_state(state_dir: &Path, memory: Option<u64>) -> anyhow::Result<Known> {
        let database = state_dir.join(wf::DATABASE_FILE);
        Ok(Known {
            store: database
                .exists()
                .then(|| Store::open_to_read(&database))
                .transpose()?,
            share: memory.map(|memory| memory / HEAVY_ABOVE_ONE_IN),
        })
    }

    fn peak_of(&self, ran: &Ran, call: &[Ran], share: u64) -> anyhow::Result<Option<u64>> {
        let Some(store) = &self.store else {
            return Ok(None);
        };
        let found = jobs::latest_peaks_naming(store.sql()?, &ran.program, MOST_JOBS_READ)?;
        Ok(found
            .iter()
            .filter_map(|before| EarlierRun::of(ran, call, before))
            .filter(|run| !run.was_beside_others || run.peak <= share)
            .take(jobs::EARLIER_RUNS)
            .map(|run| run.peak)
            .max())
    }
}

impl EarlierRun {
    fn of(ran: &Ran, call: &[Ran], before: &PeakBefore) -> Option<EarlierRun> {
        let all = everything_ran_from(&lane::shell_join(&before.command), Path::new("/"));
        let (same, others): (Vec<_>, Vec<_>) = all
            .iter()
            .map(|found| &found.ran)
            .filter(|ran| may_weigh_something(ran))
            .partition(|found| is_the_same(found, ran));
        (!same.is_empty()).then_some(EarlierRun {
            peak: before.bytes,
            was_beside_others: others
                .iter()
                .any(|other| !call.iter().any(|ran| is_the_same(ran, other))),
        })
    }
}

pub fn weighed<'a>(
    call: &'a [Ran],
    listed: &[&str],
    known: &Known,
) -> anyhow::Result<Vec<Weighed<'a>>> {
    let mut heavy: Vec<Weighed<'a>> = Vec::new();
    for ran in call.iter().filter(|ran| may_weigh_something(ran)) {
        if heavy.iter().any(|heavy| is_the_same(heavy.ran, ran)) {
            continue;
        }
        let peak = match known.share {
            Some(share) => known
                .peak_of(ran, call, share)?
                .map(|peak| (peak, peak > share)),
            None => None,
        };
        match peak {
            Some((_, false)) => {}
            Some((peak, true)) => heavy.push(Weighed {
                ran,
                reached: Some(peak),
            }),
            None if is_listed(ran, listed) => heavy.push(Weighed { ran, reached: None }),
            None => {}
        }
    }
    Ok(heavy)
}
