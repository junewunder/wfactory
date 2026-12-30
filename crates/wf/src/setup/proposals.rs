use std::collections::{BTreeMap, BTreeSet};

use repo_checks::{
    Advice, Check, Effect, InCi, Kind, Listing, Script, build_word_in, says_it_checks,
};
use serde::Serialize;
use toml_edit::Value;

use crate::repo_checks_view::from;
use crate::try_checks::declared::argv;

pub(super) const SHOWN_OF_EACH: usize = 6;
const REWRITES_BY_NAME: &[&str] = &["fix", "write"];
const KEEPS_RUNNING_BY_NAME: &[&str] = &["watch"];
const COMPARES_BY_NAME: &[&str] = &["check", "checks", "ci", "diff", "verify"];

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
    pub all_commands: Vec<Vec<String>>,
    pub called: BTreeSet<(String, String)>,
    pub declined: BTreeSet<String>,
}

impl InTheFile {
    pub fn add(&mut self, other: InTheFile) {
        self.names.extend(other.names);
        self.commands.extend(other.commands);
        self.all_commands.extend(other.all_commands);
        self.called.extend(other.called);
        self.declined.extend(other.declined);
    }

    fn runs(&self, script: &Script) -> bool {
        let key = (script.command.clone(), script.directory.clone());
        self.called.contains(&key) || self.commands.contains(&argv(script))
    }

    fn declines(&self, script: &Script) -> bool {
        let place = place(&script.command, &script.directory);
        self.declined.contains(&place)
    }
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
    script: &'a Script,
    kind: Kind,
    proposed_as: As,
    why: String,
}

type Place<'a> = (&'a str, &'a str);
type ByPlace<'a> = BTreeMap<Place<'a>, (&'a Script, Option<Kind>)>;

#[derive(Default)]
struct Followed<'a> {
    open: BTreeSet<Place<'a>>,
    told: BTreeMap<(Place<'a>, Vec<String>), BTreeSet<Effect>>,
}

pub fn sorted(listing: &Listing, there: &InTheFile) -> Sorted {
    let mut sorted = Sorted::default();
    let checks = listing.checks.iter();
    let not_checks = listing.not_checks.iter();
    let by_place: ByPlace<'_> = checks
        .map(|check| (&check.script, Some(check.kind)))
        .chain(not_checks.map(|not| (&not.script, None)))
        .map(|(script, kind)| (place_of(script), (script, kind)))
        .collect();
    let mut fits = Vec::new();
    for check in &listing.checks {
        let script = &check.script;
        let guess = as_guessed(script);
        let is_any = |is_it: &dyn Fn(&Script) -> bool| is_it(script) || guess.iter().any(is_it);
        if is_any(&|script| there.runs(script)) {
            sorted.in_the_file += 1;
        } else if is_any(&|script| there.declines(script)) {
            sorted.declined += 1;
        } else {
            match judged(check, &by_place) {
                Ok(fit) => fits.push(fit),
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

fn as_guessed(script: &Script) -> Option<Script> {
    let taken = script.in_ci.taken.as_ref()?;
    Some(Script {
        command: taken.guess.clone(),
        ..script.clone()
    })
}

fn listed(all: &[InCi]) -> String {
    let all: Vec<String> = all.iter().map(ToString::to_string).collect();
    all.join(" and ")
}

fn told_by_ci(script: &Script) -> String {
    let in_ci = &script.in_ci;
    let mut told = String::new();
    if let Some(taken) = &in_ci.taken {
        told.push_str(&format!(
            ". CI runs this in {}, so it stands here in place of `{}`",
            taken.from.place(),
            taken.guess
        ));
    }
    if !in_ci.otherwise.is_empty() {
        told.push_str(&format!(
            ". CI does not run it so, but runs {}",
            listed(&in_ci.otherwise)
        ));
    }
    if !in_ci.without_checking.is_empty() {
        told.push_str(&format!(
            ". CI runs {} too, which does not run the check itself",
            listed(&in_ci.without_checking)
        ));
    }
    if !in_ci.builds_first.is_empty() {
        told.push_str(&format!(
            ". CI first builds with {}, and without that build it may fail",
            listed(&in_ci.builds_first)
        ));
    }
    told
}

fn left_out(script: &Script, why: String) -> LeftOut {
    LeftOut {
        command: script.command.clone(),
        directory: script.directory.clone(),
        file: script.file.clone(),
        why,
    }
}

fn place_of(script: &Script) -> Place<'_> {
    (&script.command, &script.directory)
}

fn why_the_guides_leave_it_out(script: &Script) -> Option<String> {
    if script.advice == Some(Advice::Discouraged) {
        let mut said = script.guides.iter();
        let said = said.find(|said| said.advice == script.advice)?;
        let sentence = said.sentence.as_deref().unwrap_or_default();
        return Some(format!(
            "{}:{} discourages it: {sentence}",
            said.file, said.line
        ));
    }
    script
        .is_only_in_a_guide()
        .then(|| format!("only the text of {} names it", script.file))
}

fn judged<'a>(check: &'a Check, by_place: &ByPlace<'a>) -> Result<Fit<'a>, String> {
    let script = &check.script;
    if !script.needs.is_empty() {
        return Err(format!("takes arguments: {}", script.needs.join(", ")));
    }
    if let Some(why) = why_the_guides_leave_it_out(script) {
        return Err(why);
    }
    let effects = effects(
        script,
        Some(check.kind),
        &[],
        by_place,
        &mut Followed::default(),
    );
    let has = |effect| effects.contains(&effect);
    if has(Effect::KeepsRunning) {
        return Err(String::from("watches the files and does not end"));
    }
    if has(Effect::Rewrites) {
        return Err(String::from("rewrites files"));
    }
    if check.kind == Kind::Format && !has(Effect::Compares) {
        return Err(String::from(
            "prints the files formatted and judges nothing",
        ));
    }
    let said = check.from.as_ref().map(from).unwrap_or_default();
    let fits = |kind, proposed_as, why| {
        Ok(Fit {
            script,
            kind,
            proposed_as,
            why,
        })
    };
    let builds = |said: &str| {
        let why = format!("it builds ({said}), which is heavy, and a job waits for room");
        fits(Kind::Build, As::Job, why)
    };
    if check.kind == Kind::Build {
        return builds(&said);
    }
    if let Some(word) = build_word_in(&script.name) {
        return builds(&format!("name: {word}"));
    }
    let why = match check.kind {
        Kind::CannotTell if says_it_checks(&script.name) => format!(
            "its name says that it checks something (name: {})",
            script.name
        ),
        Kind::CannotTell => return Err(String::from("nothing says what it judges")),
        kind => format!("it judges the {} ({said})", subject(kind)),
    };
    fits(check.kind, As::Check, why)
}

fn subject(kind: Kind) -> &'static str {
    match kind {
        Kind::Format => "format",
        Kind::Lint => "code by its lints",
        Kind::Types => "types",
        Kind::Tests | Kind::Build | Kind::CannotTell => "code by its tests",
    }
}

fn effects<'a>(
    script: &'a Script,
    kind: Option<Kind>,
    passed: &[String],
    by_place: &ByPlace<'a>,
    followed: &mut Followed<'a>,
) -> BTreeSet<Effect> {
    let place = place_of(script);
    let key = (place, passed.to_vec());
    if let Some(told) = followed.told.get(&key) {
        return told.clone();
    }
    let mut found = BTreeSet::new();
    if !followed.open.insert(place) {
        return found;
    }
    for (nth, command) in script.commands.iter().enumerate() {
        let is_last = nth + 1 == script.commands.len();
        let command = command.given(if is_last { passed } else { &[] });
        found.extend(command.effects());
        for called in &command.calls {
            let called = (called.command.as_str(), called.directory.as_str());
            if let Some((called, kind)) = by_place.get(&called) {
                let passed = command.passes_on_to(&called.name);
                found.extend(effects(called, *kind, &passed, by_place, followed));
            }
        }
    }
    let words = words_of(&script.name);
    for (effect, names) in [
        (Effect::Rewrites, REWRITES_BY_NAME),
        (Effect::KeepsRunning, KEEPS_RUNNING_BY_NAME),
        (Effect::Compares, COMPARES_BY_NAME),
    ] {
        if words.iter().any(|word| names.contains(&word.as_str())) {
            found.insert(effect);
        }
    }
    let says_what_it_does = found.contains(&Effect::Compares) || found.contains(&Effect::Prints);
    if kind == Some(Kind::Format) && !says_what_it_does {
        found.insert(Effect::Rewrites);
    }
    followed.open.remove(&place);
    followed.told.insert(key, found.clone());
    found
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
        let directory = &fit.script.directory;
        let depth = if directory == "." {
            0
        } else {
            directory.split('/').count()
        };
        (depth, words_of(&fit.script.name).len())
    });
    let mut met: BTreeMap<Kind, usize> = BTreeMap::new();
    let mut ranked: Vec<(As, usize, usize, Fit<'_>)> = fits
        .into_iter()
        .map(|fit| {
            let turn = met.entry(fit.kind).or_default();
            *turn += 1;
            (fit.proposed_as, *turn, turn_of(fit.kind), fit)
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
            let script = fit.script;
            let name = free_name(script, &mut taken);
            let nth = met.entry(fit.proposed_as).or_default();
            *nth += 1;
            Proposal {
                number: index + 1,
                proposed_as: fit.proposed_as,
                table: table(fit.proposed_as, &name, script, fit.kind),
                name,
                command: script.command.clone(),
                directory: script.directory.clone(),
                file: script.file.clone(),
                why: format!("{}{}", fit.why, told_by_ci(script)),
                is_shown_first: *nth <= SHOWN_OF_EACH,
            }
        })
        .collect()
}

fn free_name(script: &Script, taken: &mut BTreeSet<String>) -> String {
    let named = if script.name.is_empty() {
        let taken = script.in_ci.taken.as_ref();
        let runs = taken
            .map(|taken| &taken.guess_runs)
            .or(script.runs.first())
            .unwrap_or(&script.command);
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
