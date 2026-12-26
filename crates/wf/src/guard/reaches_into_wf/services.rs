use os::JOB_PREFIX;

const SYSTEMCTL: &str = "systemctl";
const ENDS_A_SERVICE: [&str; 3] = ["stop", "kill", "disable"];
const ON_ANOTHER_MACHINE: [&str; 4] = ["-H", "--host", "-M", "--machine"];
const TAKE_THE_NEXT_WORD: [&str; 15] = [
    "-t",
    "--type",
    "--state",
    "-p",
    "--property",
    "-P",
    "-n",
    "--lines",
    "-o",
    "--output",
    "-s",
    "--signal",
    "--job-mode",
    "--kill-whom",
    "--root",
];
const KINDS_OF_UNIT: [&str; 2] = [".service", ".timer"];
const EVERY_JOB: &str = "wf.slice";
const KEEPER: &str = "keeper-";
const PLANNED: &str = "at-";
const PATTERN_LETTERS: [char; 3] = ['*', '?', '['];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    One { unit: String, is: Is, of: String },
    AllThatBeginWith { pattern: String, literal: String },
    KnownOnlyWhenItRuns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Is {
    Job(u64),
    Keeper,
    Planned(u64),
}

fn of_and_number(rest: &str) -> Option<(&str, u64)> {
    let (of, id) = rest.split_once('-')?;
    is_of_a_store(of).then_some((of, id.parse().ok()?))
}

fn is_of_a_store(of: &str) -> bool {
    !of.is_empty() && of.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn one(unit: &str) -> Option<Ended> {
    let name = KINDS_OF_UNIT
        .iter()
        .find_map(|kind| unit.strip_suffix(kind))
        .unwrap_or(unit);
    let rest = name.strip_prefix(JOB_PREFIX)?;
    let (is, of) = if let Some(of) = rest.strip_prefix(KEEPER) {
        (Is::Keeper, of)
    } else if let Some((of, id)) = rest.strip_prefix(PLANNED).and_then(of_and_number) {
        (Is::Planned(id), of)
    } else {
        let (of, id) = of_and_number(rest)?;
        (Is::Job(id), of)
    };
    is_of_a_store(of).then(|| Ended::One {
        unit: unit.to_owned(),
        is,
        of: of.to_owned(),
    })
}

fn named(unit: &str, mentions_a_job: bool) -> Option<Ended> {
    if unit == EVERY_JOB {
        return Some(Ended::AllThatBeginWith {
            pattern: unit.to_owned(),
            literal: JOB_PREFIX.to_owned(),
        });
    }
    if super::calls::is_known_only_when_it_runs(unit) {
        return mentions_a_job.then_some(Ended::KnownOnlyWhenItRuns);
    }
    match unit.split_once(PATTERN_LETTERS) {
        Some((literal, _)) => (literal.starts_with(JOB_PREFIX) || JOB_PREFIX.starts_with(literal))
            .then(|| Ended::AllThatBeginWith {
                pattern: unit.to_owned(),
                literal: literal.to_owned(),
            }),
        None => one(unit),
    }
}

pub fn ended_by(program: &str, args: &[String], mentions_a_job: bool) -> Vec<Ended> {
    if program != SYSTEMCTL {
        return Vec::new();
    }
    let mut operands = Vec::new();
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        let name = word.split('=').next().unwrap_or(word);
        if ON_ANOTHER_MACHINE.contains(&name) {
            return Vec::new();
        }
        if TAKE_THE_NEXT_WORD.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            operands.push(word);
        }
    }
    match operands.split_first() {
        Some((verb, units)) if ENDS_A_SERVICE.contains(verb) => units
            .iter()
            .filter_map(|unit| named(unit, mentions_a_job))
            .collect(),
        _ => Vec::new(),
    }
}

pub fn may_take_in(literal: &str, of: &str) -> bool {
    ["", KEEPER, PLANNED].iter().any(|kind| {
        let begins = format!("{JOB_PREFIX}{kind}{of}");
        begins.starts_with(literal) || literal.starts_with(&begins)
    })
}
