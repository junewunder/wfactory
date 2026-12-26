use std::collections::{BTreeMap, BTreeSet, VecDeque};

use repo_checks::{Check, Kind, Listing, Script, says_it_checks};
use serde::Serialize;
use toml_edit::Value;

use crate::repo_checks_view::from;
use crate::try_checks::declared::argv;

const SHOWN_OF_EACH: usize = 6;
const REWRITES: &[&str] = &["--fix", "--write", "--in-place"];
const REWRITES_BY_NAME: &[&str] = &["fix", "write"];
const KEEPS_RUNNING: &[&str] = &["--watch", "--watchAll", "nodemon", "watchexec", "watch"];
const KEEPS_RUNNING_BY_NAME: &[&str] = &["watch"];
const ONLY_COMPARES: &[&str] = &[
    "--check",
    "--check-only",
    "--diff",
    "--list-different",
    "--dry-run",
    "-c",
    "-d",
    "-l",
    "ci",
];
const ONLY_COMPARES_BY_NAME: &[&str] = &["check", "checks", "ci", "diff", "verify"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "lowercase")]
pub enum As {
    Check,
    Job,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Proposal {
    pub number: usize,
    #[serde(rename = "as")]
    pub proposed_as: As,
    pub name: String,
    pub command: String,
    pub directory: String,
    pub file: String,
    pub why: String,
    pub table: String,
    #[serde(skip)]
    pub is_shown_first: bool,
}

impl Proposal {
    pub fn place(&self) -> String {
        place(&self.command, &self.directory)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOut {
    pub command: String,
    pub directory: String,
    pub file: String,
    pub why: String,
}

#[derive(Debug, Default)]
pub struct InTheFile {
    pub names: BTreeSet<String>,
    pub commands: Vec<Vec<String>>,
    pub called: BTreeSet<(String, String)>,
    pub declined: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub struct Sorted {
    pub proposals: Vec<Proposal>,
    pub left_out: Vec<LeftOut>,
    pub in_the_file: usize,
    pub declined: usize,
}

pub fn place(command: &str, directory: &str) -> String {
    match directory {
        "." => command.to_owned(),
        directory => format!("{command} in {directory}"),
    }
}

struct Fit<'a> {
    check: &'a Check,
    proposed_as: As,
    why: String,
}

pub fn sorted(listing: &Listing, there: &InTheFile) -> Sorted {
    let mut sorted = Sorted::default();
    let by_place: BTreeMap<(&str, &str), &Script> = listing
        .checks
        .iter()
        .map(|check| &check.script)
        .chain(listing.not_checks.iter().map(|not| &not.script))
        .map(|script| ((script.command.as_str(), script.directory.as_str()), script))
        .collect();
    let mut fits = Vec::new();
    for check in &listing.checks {
        let script = &check.script;
        let key = (script.command.clone(), script.directory.clone());
        if there.called.contains(&key) || there.commands.contains(&argv(script)) {
            sorted.in_the_file += 1;
        } else if there
            .declined
            .contains(&place(&script.command, &script.directory))
        {
            sorted.declined += 1;
        } else {
            match judged(check, &by_place) {
                Ok((proposed_as, why)) => fits.push(Fit {
                    check,
                    proposed_as,
                    why,
                }),
                Err(why) => sorted.left_out.push(left_out(script, why)),
            }
        }
    }
    for not in &listing.not_checks {
        let why = format!("{} ({})", not.does, from(&not.from));
        sorted.left_out.push(left_out(&not.script, why));
    }
    sorted.proposals = numbered(in_order(fits), &there.names);
    sorted
}

fn left_out(script: &Script, why: String) -> LeftOut {
    LeftOut {
        command: script.command.clone(),
        directory: script.directory.clone(),
        file: script.file.clone(),
        why,
    }
}

fn judged(
    check: &Check,
    by_place: &BTreeMap<(&str, &str), &Script>,
) -> Result<(As, String), String> {
    let script = &check.script;
    if !script.needs.is_empty() {
        return Err(format!("takes arguments: {}", script.needs.join(", ")));
    }
    let all = with_all_it_calls(script, by_place);
    let any = |words: &[&str], in_names: &[&str], flag: Option<&str>| {
        all.iter().any(|script| {
            words_of(&script.name)
                .iter()
                .any(|word| in_names.contains(&word.as_str()))
                || script
                    .runs
                    .iter()
                    .flat_map(|text| tokens(text))
                    .any(|it| words.contains(&it) || flag == Some(it))
        })
    };
    let kind = check.kind;
    if any(
        KEEPS_RUNNING,
        KEEPS_RUNNING_BY_NAME,
        (kind == Kind::Types).then_some("-w"),
    ) {
        return Err(String::from("watches the files and does not end"));
    }
    let only_formats = kind == Kind::Format && !any(ONLY_COMPARES, ONLY_COMPARES_BY_NAME, None);
    if only_formats
        || any(
            REWRITES,
            REWRITES_BY_NAME,
            (kind == Kind::Format).then_some("-w"),
        )
    {
        return Err(String::from("rewrites files"));
    }
    let said = check.from.as_ref().map(from).unwrap_or_default();
    match kind {
        Kind::Build => Ok((
            As::Job,
            format!("it builds ({said}), which is heavy, and a job waits for room"),
        )),
        Kind::CannotTell if says_it_checks(&script.name) => Ok((
            As::Check,
            format!(
                "its name says that it checks something (name: {})",
                script.name
            ),
        )),
        Kind::CannotTell => Err(String::from("nothing says what it judges")),
        Kind::Format | Kind::Lint | Kind::Types | Kind::Tests => Ok((
            As::Check,
            format!("it judges the {} ({said})", subject(kind)),
        )),
    }
}

fn subject(kind: Kind) -> &'static str {
    match kind {
        Kind::Format => "format",
        Kind::Lint => "code by its lints",
        Kind::Types => "types",
        Kind::Tests | Kind::Build | Kind::CannotTell => "code by its tests",
    }
}

fn with_all_it_calls<'a>(
    script: &'a Script,
    by_place: &BTreeMap<(&str, &str), &'a Script>,
) -> Vec<&'a Script> {
    let mut seen = BTreeSet::from([(script.command.as_str(), script.directory.as_str())]);
    let mut to_read = VecDeque::from([script]);
    let mut all = Vec::new();
    while let Some(script) = to_read.pop_front() {
        all.push(script);
        for called in &script.calls {
            let key = (called.command.as_str(), called.directory.as_str());
            if let Some(script) = by_place.get(&key).filter(|_| seen.insert(key)) {
                to_read.push_back(script);
            }
        }
    }
    all
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|it: char| it.is_whitespace() || "\"'`;&|()".contains(it))
        .filter(|token| !token.is_empty())
}

fn words_of(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut after_lowercase = false;
    for it in name.chars() {
        let starts_a_word = it.is_uppercase() && after_lowercase;
        after_lowercase = it.is_lowercase();
        if starts_a_word || !it.is_ascii_alphanumeric() {
            words.push(String::new());
        }
        if it.is_ascii_alphanumeric()
            && let Some(word) = words.last_mut()
        {
            word.push(it.to_ascii_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

fn in_order(mut fits: Vec<Fit<'_>>) -> Vec<Fit<'_>> {
    fits.sort_by_key(|fit| {
        let directory = &fit.check.script.directory;
        let depth = if directory == "." {
            0
        } else {
            directory.split('/').count()
        };
        (depth, words_of(&fit.check.script.name).len())
    });
    let mut met: BTreeMap<Kind, usize> = BTreeMap::new();
    let mut ranked: Vec<(As, usize, usize, Fit<'_>)> = fits
        .into_iter()
        .map(|fit| {
            let turn = met.entry(fit.check.kind).or_default();
            *turn += 1;
            (fit.proposed_as, *turn, turn_of(fit.check.kind), fit)
        })
        .collect();
    ranked.sort_by_key(|(proposed_as, turn, kind, _)| (*proposed_as, *turn, *kind));
    let mut counted: BTreeMap<As, usize> = BTreeMap::new();
    let (shown, counted_only): (Vec<_>, Vec<_>) = ranked
        .into_iter()
        .map(|(proposed_as, _, _, fit)| {
            let nth = counted.entry(proposed_as).or_default();
            *nth += 1;
            (*nth <= SHOWN_OF_EACH, fit)
        })
        .partition(|(is_shown, _)| *is_shown);
    shown
        .into_iter()
        .chain(counted_only)
        .map(|(_, fit)| fit)
        .collect()
}

fn turn_of(kind: Kind) -> usize {
    match kind {
        Kind::Lint => 0,
        Kind::Types => 1,
        Kind::Tests => 2,
        Kind::Format => 3,
        Kind::CannotTell => 4,
        Kind::Build => 5,
    }
}

fn numbered(fits: Vec<Fit<'_>>, names: &BTreeSet<String>) -> Vec<Proposal> {
    let mut taken = names.clone();
    taken.insert(String::from(lane::ALL_NEEDED));
    let mut met: BTreeMap<As, usize> = BTreeMap::new();
    fits.into_iter()
        .enumerate()
        .map(|(index, fit)| {
            let script = &fit.check.script;
            let name = free_name(script, &mut taken);
            let nth = met.entry(fit.proposed_as).or_default();
            *nth += 1;
            Proposal {
                number: index + 1,
                proposed_as: fit.proposed_as,
                table: table(fit.proposed_as, &name, script, fit.check.kind),
                name,
                command: script.command.clone(),
                directory: script.directory.clone(),
                file: script.file.clone(),
                why: fit.why,
                is_shown_first: *nth <= SHOWN_OF_EACH,
            }
        })
        .collect()
}

fn free_name(script: &Script, taken: &mut BTreeSet<String>) -> String {
    let named = if script.name.is_empty() {
        let runs = script.runs.first().unwrap_or(&script.command);
        let words = runs.split_whitespace();
        let program: Vec<&str> = words
            .take_while(|word| !word.starts_with(['-', '.']))
            .collect();
        words_of(&program.join(" "))
    } else {
        words_of(&script.name)
    };
    let plain = if named.is_empty() {
        String::from("check")
    } else {
        named.join("-")
    };
    let directory = words_of(&script.directory).join("-");
    let runner = words_of(script.command.split(' ').next().unwrap_or_default()).join("-");
    let in_its_directory = (!directory.is_empty()).then(|| format!("{plain}-{directory}"));
    let first_choices = std::iter::once(plain.clone())
        .chain(in_its_directory)
        .chain([format!("{runner}-{plain}")]);
    let mut choices = first_choices.chain((2..).map(|nth| format!("{plain}-{nth}")));
    let free = choices.find(|name| !taken.contains(name)).unwrap_or(plain);
    taken.insert(free.clone());
    free
}

fn guessed_time(kind: Kind) -> &'static str {
    match kind {
        Kind::Format => "5m",
        Kind::Lint | Kind::Types => "10m",
        Kind::Tests | Kind::Build | Kind::CannotTell => "30m",
    }
}

pub fn as_toml(text: &str) -> String {
    Value::from(text).to_string()
}

fn table(proposed_as: As, name: &str, script: &Script, kind: Kind) -> String {
    let words = argv(script);
    let command = match words.as_slice() {
        [shell, flag, text] if shell == "sh" && flag == "-c" => as_toml(text),
        words => {
            let words: Vec<String> = words.iter().map(|word| as_toml(word)).collect();
            format!("[{}]", words.join(", "))
        }
    };
    format!(
        "[{proposed_as}.{name}]\ncommand = {command}\ntime = \"{}\" # a guess\n",
        guessed_time(kind)
    )
}
