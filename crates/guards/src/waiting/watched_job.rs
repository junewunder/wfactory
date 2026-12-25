use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use jobs::JobId;
use os::JOB_PREFIX;
use wf::guard::Advice;
use wf::report::shell::{GoesOn, Loop, Place, RanIn};

use super::resolved;

const SLEEP: &str = "sleep";
const ONLY_PRINTS: [&str; 2] = ["echo", "printf"];
const COUNTS_THROUGH: [&str; 2] = ["for", "select"];
const TESTS: [&str; 3] = ["[", "[[", "test"];
const LOOKS_AT_A_FILE: [&str; 8] = ["-e", "-f", "-s", "-d", "-r", "-S", "-p", "-L"];
const ONLY_READS_AND_COUNTS: [&str; 24] = [
    "true", ":", "echo", "printf", "date", SLEEP, "break", "continue", "exit", "[", "[[", "test",
    "cat", "head", "tail", "grep", "egrep", "rg", "sed", "awk", "wc", "seq", "fi", "let",
];
const HOME: [&str; 3] = ["~/", "$HOME/", "${HOME}/"];

pub struct JobsHere {
    outputs: PathBuf,
    service_prefix: Option<String>,
}

impl JobsHere {
    pub fn in_state(state_dir: &Path) -> JobsHere {
        JobsHere {
            outputs: resolved(&state_dir.join(lane::JOBS_DIR)),
            service_prefix: store::Store::open_to_read(&state_dir.join(wf::DATABASE_FILE))
                .ok()
                .map(|store| jobs::name_prefix(&store.id().to_string())),
        }
    }

    fn named_by(&self, found: &RanIn) -> BTreeSet<JobId> {
        let by_output = paths_of(found).filter_map(|path| {
            let path = match HOME.iter().find_map(|home| path.strip_prefix(home)) {
                Some(below) => std::env::home_dir()?.join(below),
                None => found.folder.as_deref().unwrap_or(Path::new("")).join(path),
            };
            let job = job_of_output(&path)?;
            (resolved(path.parent()?) == self.outputs).then_some(job)
        });
        let by_service = found.ran.args.iter().filter_map(|word| {
            let (_, id) = word.split_once(self.service_prefix.as_deref()?)?;
            leading_id(id)
        });
        by_output.chain(by_service).collect()
    }
}

fn paths_of(found: &RanIn) -> impl Iterator<Item = &str> {
    let ran = &found.ran;
    ran.paths_named
        .iter()
        .chain(&ran.read_from)
        .map(String::as_str)
}

fn job_of_output(path: &Path) -> Option<JobId> {
    let name = path.file_name()?.to_str()?;
    let job = JobId(name.strip_suffix(".out")?.parse().ok()?);
    (jobs::output_in(path.parent()?, job) == path).then_some(job)
}

fn leading_id(text: &str) -> Option<JobId> {
    let digits = text.split(|letter: char| !letter.is_ascii_digit()).next()?;
    digits.parse().ok().map(JobId)
}

fn looks_like_a_service(word: &str) -> bool {
    word.split_once(JOB_PREFIX)
        .and_then(|(_, after)| after.split_once('-'))
        .is_some_and(|(store, id)| {
            store.chars().all(|letter| letter.is_ascii_hexdigit()) && leading_id(id).is_some()
        })
}

fn may_name_one(found: &RanIn) -> bool {
    let ran = &found.ran;
    !ONLY_PRINTS.contains(&ran.program.as_str())
        && (paths_of(found).any(|path| job_of_output(Path::new(path)).is_some())
            || ran.args.iter().any(|word| looks_like_a_service(word)))
}

fn looks_at_something(found: &RanIn) -> bool {
    let ran = &found.ran;
    let program = ran.program.as_str();
    let tests_a_file = TESTS.contains(&program)
        && ran
            .args
            .iter()
            .any(|word| LOOKS_AT_A_FILE.contains(&word.as_str()));
    tests_a_file || !ONLY_READS_AND_COUNTS.contains(&program)
}

fn looks_that_may_name_a_job(waits: &Loop) -> Vec<&RanIn> {
    if waits.place != Place::ThisMachine {
        return Vec::new();
    }
    let here = |found: &&RanIn| found.place == Place::ThisMachine && may_name_one(found);
    let asked: Vec<&RanIn> = waits.ran_in_condition.iter().filter(here).collect();
    if waits.goes_on != GoesOn::ThroughAList && !asked.is_empty() {
        return asked;
    }
    let every = || waits.ran_in_condition.iter().chain(&waits.ran_in_body);
    let sleeps = every().any(|found| found.ran.program == SLEEP);
    let waits_for_something_else = every()
        .filter(|found| !COUNTS_THROUGH.contains(&found.ran.program.as_str()) && !here(found))
        .any(looks_at_something);
    if !sleeps || waits_for_something_else {
        return Vec::new();
    }
    waits.ran_in_body.iter().filter(here).collect()
}

pub fn may_name_a_job(waits: &Loop) -> bool {
    !looks_that_may_name_a_job(waits).is_empty()
}

pub fn watched(loops: &[Loop], jobs: &JobsHere) -> BTreeSet<JobId> {
    loops
        .iter()
        .flat_map(looks_that_may_name_a_job)
        .flat_map(|found| jobs.named_by(found))
        .collect()
}

pub fn advice(watched: &BTreeSet<JobId>, factory: &str) -> Advice {
    let ids: Vec<String> = watched.iter().map(ToString::to_string).collect();
    let (jobs, ids) = match ids.as_slice() {
        [id] => (format!("job {id}"), format!("id {id}")),
        _ => {
            let ids = ids.join(", ");
            (format!("jobs {ids}"), format!("one of the ids {ids}"))
        }
    };
    Advice {
        reason: format!(
            "This loop watches wf's {jobs} by hand, though wf waits for a job to end itself."
        ),
        instead: format!(
            "Call the {} tool with {ids}, or {} again with the same check if a check started it: both wait inside the call. In the shell, run: {}",
            lane::JOB_TOOL,
            lane::RUN_CHECK_TOOL,
            lane::background_wait(&[factory.to_owned()], watched)
        ),
    }
}
