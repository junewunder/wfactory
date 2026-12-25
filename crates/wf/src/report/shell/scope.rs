use std::borrow::Cow;
use std::collections::BTreeMap;

use super::{
    InlineScript, SEARCHES, Simple, WRAPPER_FLAGS_WITH_A_VALUE, WRAPPERS, Word, git, is_duration,
    is_keyword, is_variable_name, paths_among,
};

const SH_SPLITS_AT: [char; 3] = [' ', '\t', '\n'];
const EXPORT: &str = "export";
const DECLARES: [&str; 5] = [EXPORT, "declare", "local", "readonly", "typeset"];
const SETS_THE_FIRST_IT_NAMES: [&str; 2] = ["for", "select"];
const SETS_ALL_IT_NAMES: [&str; 4] = ["read", "unset", "mapfile", "readarray"];
const CHANGES_DIRECTORY: [&str; 2] = ["cd", "pushd"];
const SHOWS_FILES: [(&str, &[&str]); 7] = [
    ("cat", &[]),
    ("less", &[]),
    ("bat", &[]),
    ("nl", &[]),
    ("head", &["-n", "-c"]),
    ("tail", &["-n", "-c"]),
    (SED, &["-e", "-f", "-l"]),
];
const SED: &str = "sed";
const SEARCHES_WITH_A_SCRIPT: [&str; 2] = ["jq", "awk"];
const STARTS_ELSEWHERE: [&str; 2] = ["-C", "--chdir"];

pub type Variables = BTreeMap<String, String>;
type Held = BTreeMap<String, Vec<String>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Item {
    Nth(usize),
    Each,
    AllAsOne,
}

impl Item {
    pub(super) fn at(subscript: &str) -> Option<Item> {
        match subscript {
            "@" => Some(Item::Each),
            "*" => Some(Item::AllAsOne),
            digits => digits.parse().ok().map(Item::Nth),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub program: String,
    pub args: Vec<String>,
    pub args_as_sh_splits_them: Vec<String>,
    pub paths_named: Vec<String>,
    pub read_from: Vec<String>,
    pub code: Option<InlineScript>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Set {
    pub name: String,
    pub value: Option<Vec<String>>,
    pub exported: bool,
    pub lasts: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Scope {
    held: Held,
    outside: Vec<Outside>,
}

#[derive(Debug, Clone)]
struct Outside {
    subshell: usize,
    held: Held,
}

struct Reading {
    ran: Option<Ran>,
    typed: String,
    before_the_program: Vec<String>,
    sets: Vec<Set>,
    held: Held,
}

impl From<Variables> for Scope {
    fn from(variables: Variables) -> Scope {
        Scope {
            held: variables
                .into_iter()
                .map(|(name, value)| (name, vec![value]))
                .collect(),
            outside: Vec::new(),
        }
    }
}

impl Scope {
    pub fn value(&self, name: &str) -> Option<&str> {
        self.held.get(name)?.first().map(String::as_str)
    }

    pub fn ran(&self, simple: &Simple) -> Option<Ran> {
        self.read(simple).ran
    }

    pub fn sets(&self, simple: &Simple) -> Vec<Set> {
        self.read(simple).sets
    }

    pub fn enter(&mut self, simple: &Simple) {
        while let Some(left) = self
            .outside
            .pop_if(|outside| !simple.subshells.contains(&outside.subshell))
        {
            self.held = left.held;
        }
        for subshell in simple.subshells.iter().skip(self.outside.len()) {
            self.outside.push(Outside {
                subshell: *subshell,
                held: self.held.clone(),
            });
        }
    }

    pub fn is_in_a_subshell(&self) -> bool {
        !self.outside.is_empty()
    }

    pub fn follow(&mut self, simple: &Simple) {
        for set in self.sets(simple) {
            if set.lasts {
                hold(&mut self.held, &set);
            }
        }
    }

    pub fn inside(&self) -> Scope {
        Scope {
            held: self.held.clone(),
            outside: Vec::new(),
        }
    }

    pub fn given_to(&self, simple: &Simple) -> Scope {
        Scope {
            held: self.read(simple).held,
            outside: Vec::new(),
        }
    }

    pub fn script_of(&self, simple: &Simple) -> Option<String> {
        simple.shell_script(&self.ran(simple)?)
    }

    pub(super) fn words_run(&self, simple: &Simple) -> Option<Vec<String>> {
        let Reading { ran, typed, .. } = self.read(simple);
        Some(
            std::iter::once(typed)
                .chain(ran?.args_as_sh_splits_them)
                .collect(),
        )
    }

    pub(super) fn starts_elsewhere(&self, simple: &Simple) -> bool {
        let reading = self.read(simple);
        reading.ran.is_some()
            && reading
                .before_the_program
                .iter()
                .any(|word| STARTS_ELSEWHERE.iter().any(|flag| word.starts_with(flag)))
    }

    fn read(&self, simple: &Simple) -> Reading {
        let mut reading = Reading {
            ran: None,
            typed: String::new(),
            before_the_program: Vec::new(),
            sets: Vec::new(),
            held: self.held.clone(),
        };
        if simple.is_only_data() {
            return reading;
        }
        let mut words = simple.words.clone();
        let mut at = 0;
        while let Some(word) = words.get(at) {
            if is_keyword(word) {
                at += 1;
                continue;
            }
            if let Some(set) = set_by(word, &reading.held) {
                hold(&mut reading.held, &set);
                reading.sets.push(set);
                at += 1;
                continue;
            }
            let spelled_out = word.given(&self.held, Unquoted::Split);
            words.splice(at..=at, spelled_out);
            let Some(typed) = words.get(at).map(|word| word.text.clone()) else {
                break;
            };
            let program = program_named(&typed);
            let rest = &words[at + 1..];
            if DECLARES.contains(&program.as_str()) {
                let declared = declared_by(&program, rest, &mut reading.held);
                reading.sets.extend(declared);
                break;
            }
            if WRAPPERS.contains(&program.as_str()) {
                at += 1 + taken_by_the_wrapper(&program, rest);
                continue;
            }
            reading.before_the_program = words[..at].iter().map(|word| word.text.clone()).collect();
            reading.typed = typed;
            reading.ran = Some(self.ran_with(simple, program, rest));
            break;
        }
        match &reading.ran {
            None => reading.sets.iter_mut().for_each(|set| set.lasts = true),
            Some(ran) => reading.sets.extend(ran.names_it_sets().map(|name| Set {
                name: name.clone(),
                value: None,
                exported: false,
                lasts: true,
            })),
        }
        reading
    }

    fn ran_with(&self, simple: &Simple, program: String, rest: &[Word]) -> Ran {
        let given = |unquoted: Unquoted| -> Vec<Word> {
            rest.iter()
                .flat_map(|word| word.given(&self.held, unquoted))
                .collect()
        };
        let texts = |words: Vec<Word>| words.into_iter().map(|word| word.text).collect();
        let split = given(Unquoted::Split);
        let args: Vec<String> = texts(given(Unquoted::Whole));
        let code_args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ran {
            paths_named: paths_among(&program, &split),
            code: simple.code_given_to(&program, &code_args),
            read_from: simple
                .redirects
                .iter()
                .filter(|(op, _)| op.ends_with('<'))
                .filter_map(|(_, target)| target.as_ref())
                .flat_map(|target| texts(target.given(&self.held, Unquoted::Whole)))
                .collect::<Vec<String>>(),
            args_as_sh_splits_them: texts(split),
            args,
            program,
        }
    }
}

fn hold(held: &mut Held, set: &Set) {
    match &set.value {
        Some(value) => held.insert(set.name.clone(), value.clone()),
        None => held.remove(&set.name),
    };
}

pub fn assigned_by(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let name = name.strip_suffix('+').unwrap_or(name);
    is_variable_name(name).then_some((name, value))
}

pub fn program_named(text: &str) -> String {
    text.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(text)
        .to_owned()
}

fn set_by(word: &Word, held: &Held) -> Option<Set> {
    let (name, _) = assigned_by(&word.text)?;
    let appends = word.text[name.len()..].starts_with('+');
    let given = match &word.array {
        Some(items) => items_of(items, held),
        None => word
            .given(held, Unquoted::Whole)
            .first()
            .and_then(|word| assigned_by(&word.text))
            .map(|(_, value)| vec![value.to_owned()]),
    };
    let value = match (given, held.get(name).filter(|_| appends)) {
        (Some(given), Some(before)) => Some(appended(before, given, word.array.is_some())),
        (Some(given), None) if !appends => Some(given),
        _ => None,
    };
    Some(Set {
        name: name.to_owned(),
        value,
        exported: false,
        lasts: false,
    })
}

fn items_of(items: &[Word], held: &Held) -> Option<Vec<String>> {
    let has_keys = items
        .iter()
        .any(|item| item.text.starts_with('[') && item.text.contains("]="));
    (!has_keys).then(|| {
        items
            .iter()
            .flat_map(|item| item.given(held, Unquoted::Split))
            .map(|word| word.text)
            .collect()
    })
}

fn appended(before: &[String], given: Vec<String>, as_items: bool) -> Vec<String> {
    let mut value = before.to_vec();
    match value.first_mut() {
        Some(first) if !as_items => first.push_str(&given.concat()),
        _ => value.extend(given),
    }
    value
}

fn declared_by(program: &str, words: &[Word], held: &mut Held) -> Vec<Set> {
    let exported = program == EXPORT
        || words.iter().any(|word| {
            word.text.starts_with('-') && !word.text.starts_with("--") && word.text.contains('x')
        });
    let mut sets = Vec::new();
    for word in words {
        let named = || {
            is_variable_name(&word.text).then(|| Set {
                name: word.text.clone(),
                value: held.get(&word.text).cloned(),
                exported,
                lasts: true,
            })
        };
        if let Some(set) = set_by(word, held).or_else(named) {
            hold(held, &set);
            sets.push(Set { exported, ..set });
        }
    }
    sets
}

fn taken_by_the_wrapper(wrapper: &str, words: &[Word]) -> usize {
    let takes_a_value = |word: &Word| {
        WRAPPER_FLAGS_WITH_A_VALUE
            .iter()
            .any(|(name, flags)| *name == wrapper && flags.contains(&word.text.as_str()))
    };
    let mut taken = 0;
    while let Some(word) = words.get(taken)
        && (word.text.starts_with('-') || is_duration(&word.text))
    {
        taken += if takes_a_value(word) { 2 } else { 1 };
    }
    taken.min(words.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unquoted {
    Split,
    Whole,
}

enum WordPart<'a> {
    Text(Cow<'a, str>),
    SplitBySh(&'a str),
    NextWord,
}

impl Word {
    fn given(&self, held: &Held, unquoted: Unquoted) -> Vec<Word> {
        if self.is_only_an_empty_array(held) {
            return Vec::new();
        }
        let mut words = Vec::new();
        let begins_with_a_word = self.quoted || unquoted == Unquoted::Whole;
        let mut word = begins_with_a_word.then(String::new);
        for part in self.parts(held, unquoted) {
            match part {
                WordPart::Text(text) if text.is_empty() => {}
                WordPart::Text(text) => word.get_or_insert_default().push_str(&text),
                WordPart::NextWord => words.extend(word.replace(String::new())),
                WordPart::SplitBySh(value) => {
                    for (at, piece) in value.split(SH_SPLITS_AT).enumerate() {
                        if at > 0 {
                            words.extend(word.take());
                        }
                        if !piece.is_empty() {
                            word.get_or_insert_default().push_str(piece);
                        }
                    }
                }
            }
        }
        words.extend(word);
        words
            .into_iter()
            .map(|text| Word {
                text,
                quoted: self.quoted,
                ..Word::default()
            })
            .collect()
    }

    fn is_only_an_empty_array(&self, held: &Held) -> bool {
        matches!(
            self.variables.as_slice(),
            [used] if used.item == Item::Each
                && used.at == (0..self.text.len())
                && held.get(&used.name).is_some_and(Vec::is_empty)
        )
    }

    fn parts<'a>(&'a self, held: &'a Held, unquoted: Unquoted) -> Vec<WordPart<'a>> {
        let mut parts = Vec::new();
        let mut copied = 0;
        for used in &self.variables {
            let Some(items) = held.get(&used.name) else {
                continue;
            };
            let splits = unquoted == Unquoted::Split && !used.in_double_quotes;
            let whole_or_split = |value: &'a String| {
                if splits {
                    WordPart::SplitBySh(value)
                } else {
                    WordPart::Text(Cow::Borrowed(value))
                }
            };
            let mut given = Vec::new();
            match used.item {
                Item::Nth(nth) => match items.get(nth) {
                    Some(value) => given.push(whole_or_split(value)),
                    None => continue,
                },
                Item::AllAsOne if used.in_double_quotes => {
                    given.push(WordPart::Text(Cow::Owned(items.join(" "))));
                }
                Item::Each | Item::AllAsOne => {
                    for (at, value) in items.iter().enumerate() {
                        if at > 0 {
                            given.push(WordPart::NextWord);
                        }
                        given.push(whole_or_split(value));
                    }
                }
            }
            parts.push(WordPart::Text(Cow::Borrowed(
                &self.text[copied..used.at.start],
            )));
            parts.extend(given);
            copied = used.at.end;
        }
        parts.push(WordPart::Text(Cow::Borrowed(&self.text[copied..])));
        parts
    }
}

impl Ran {
    pub fn reads(&self) -> Vec<String> {
        let Some((_, valued)) = SHOWS_FILES
            .iter()
            .find(|(program, _)| *program == self.program)
        else {
            return Vec::new();
        };
        let args = &self.args_as_sh_splits_them;
        let has = |flag: &str| args.iter().any(|arg| arg == flag);
        if self.program == SED && !has("-n") {
            return Vec::new();
        }
        let mut operands = Vec::new();
        let mut words = args.iter();
        while let Some(word) = words.next() {
            if valued.contains(&word.as_str()) {
                words.next();
            } else if !(word.starts_with('-') && word.len() > 1) {
                operands.push(word.clone());
            }
        }
        if self.program == SED && !has("-e") && !operands.is_empty() {
            operands.remove(0);
        }
        operands.retain(|operand| operand != "-");
        operands.extend(self.read_from.iter().cloned());
        operands
    }

    pub fn searches_in(&self) -> Vec<String> {
        let program = self.program.as_str();
        let searches = SEARCHES.contains(&program)
            || SEARCHES_WITH_A_SCRIPT.contains(&program)
            || (program == git::GIT && git::GitWords::of(&self.args).searches_files());
        if !searches {
            return Vec::new();
        }
        self.paths_named
            .iter()
            .chain(&self.read_from)
            .cloned()
            .collect()
    }

    pub fn changes_directory_to(&self) -> Option<&str> {
        CHANGES_DIRECTORY
            .contains(&self.program.as_str())
            .then(|| self.directory_named().map_or("~", String::as_str))
    }

    pub(super) fn directory_named(&self) -> Option<&String> {
        self.args
            .iter()
            .find(|arg| *arg == "-" || !arg.starts_with('-'))
    }

    fn names_it_sets(&self) -> impl Iterator<Item = &String> {
        let program = self.program.as_str();
        let most = if SETS_THE_FIRST_IT_NAMES.contains(&program) {
            1
        } else if SETS_ALL_IT_NAMES.contains(&program) {
            usize::MAX
        } else {
            0
        };
        self.args
            .iter()
            .filter(|arg| is_variable_name(arg))
            .take(most)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use shell_cases::{Held, SHELL_CASES};

    use super::{Ran, Scope, Variables};
    use crate::report::shell::{everything_ran, pipelines, placed};

    fn in_one_line(program: &str, args: &[String]) -> String {
        std::iter::once(program)
            .chain(args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn each_case_tells_what_it_runs_reads_and_searches() {
        for case in SHELL_CASES {
            let ran = everything_ran(&pipelines(case.command), Variables::new());
            let runs: Vec<String> = ran
                .iter()
                .map(|ran| in_one_line(&ran.program, &ran.args_as_sh_splits_them))
                .collect();
            assert_eq!(runs, case.runs, "runs: {}", case.command);
            let reads: Vec<String> = ran.iter().flat_map(Ran::reads).collect();
            assert_eq!(reads, case.reads, "reads: {}", case.command);
            let searches: Vec<String> = ran.iter().flat_map(Ran::searches_in).collect();
            assert_eq!(searches, case.searches, "searches: {}", case.command);
        }
    }

    #[test]
    fn each_case_places_the_commands_it_runs() {
        for case in SHELL_CASES {
            let mut runs: Vec<String> =
                placed(&pipelines(case.command), Path::new("/w"), Variables::new())
                    .iter()
                    .map(|placed| placed.words.join(" "))
                    .collect();
            let mut told = case.runs.to_vec();
            runs.sort_unstable();
            told.sort_unstable();
            assert_eq!(runs, told, "{}", case.command);
        }
    }

    #[test]
    fn each_case_leaves_the_shell_with_what_it_sets() {
        for case in SHELL_CASES {
            let mut scope = Scope::default();
            for simple in pipelines(case.command)
                .iter()
                .flat_map(|pipeline| &pipeline.commands)
            {
                scope.enter(simple);
                scope.follow(simple);
            }
            for (name, held) in case.sets {
                let found = scope.held.get(*name).map(Vec::as_slice);
                match held {
                    Held::Items(items) => {
                        assert_eq!(found.unwrap_or_default(), *items, "{}", case.command);
                    }
                    Held::Unknown => assert_eq!(found, None, "{name}: {}", case.command),
                }
            }
        }
    }

    #[test]
    fn a_program_nobody_can_tell_stays_unknown_and_still_names_its_file() {
        for command in ["$run a.out", "f=a.out; $run $f", "read run; $run a.out"] {
            let ran = everything_ran(&pipelines(command), Variables::new());
            let last = ran.last().unwrap();
            assert_eq!(last.program, "$run", "{command}");
            assert_eq!(last.paths_named, ["a.out"], "{command}");
        }
    }

    #[test]
    fn an_array_with_keys_or_a_part_of_one_stays_unknown() {
        for (command, runs) in [
            ("a=([x]=gh); ${a[@]} b", "${a[@]} b"),
            ("a=(gh pr); ${a[@]:1} b", "${a[@]:1} b"),
            ("a=(gh pr); ${a[5]} b", "${a[5]} b"),
            ("a+=(gh); ${a[@]} b", "${a[@]} b"),
            ("a=(); ls ${a[@]} b", "ls b"),
            ("a=(x 'y z'); ls \"${a[*]}\" $a", "ls x y z x"),
        ] {
            let ran = everything_ran(&pipelines(command), Variables::new());
            let [ran] = ran.as_slice() else {
                panic!("{command}: {ran:?}");
            };
            assert_eq!(in_one_line(&ran.program, &ran.args), runs, "{command}");
        }
    }
}
