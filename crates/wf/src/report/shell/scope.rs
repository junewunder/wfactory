use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::through::{ExitOfTheWrapper, HeldScript, SUDO, Wrapped, script_held_by, wrapped_by};
use super::{
    InlineScript, SEARCHES, Simple, Word, git, is_keyword, is_variable_name, normal, paths_among,
};

const SH_SPLITS_AT: [char; 3] = [' ', '\t', '\n'];
const FOLDER_OF_THE_SHELL: &str = "PWD";
pub(super) const HOME: &str = "HOME";
const VIRTUAL_ENV: &str = "VIRTUAL_ENV";
const VIRTUAL_ENV_LEFT_AS_WRITTEN: &str = "$VIRTUAL_ENV";
const CONDA_DEFAULT_ENV: &str = "CONDA_DEFAULT_ENV";
const CONDAS_OWN_ENVIRONMENT: &str = "base";
const ENVIRONMENTS_KEEP_PROGRAMS_IN: [&str; 2] = ["bin", "Scripts"];
const ENTERS_AN_ENVIRONMENT: [&str; 7] = [
    "activate",
    "activate.csh",
    "activate.fish",
    "activate.nu",
    "activate.ps1",
    "Activate.ps1",
    "activate.xsh",
];
const SUDO_SETS_ANEW: [&str; 3] = ["PATH", VIRTUAL_ENV, CONDA_DEFAULT_ENV];
const HOME_AS_WRITTEN: [&str; 3] = ["~", "$HOME", "${HOME}"];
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
const DEEPEST_SCRIPT_READ: usize = 8;

pub type Variables = BTreeMap<String, String>;
type Held = BTreeMap<String, Vec<Value>>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Value {
    text: String,
    quoted: bool,
}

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
    pub written: Vec<String>,
    pub exported: bool,
    pub lasts: bool,
}

#[derive(Debug, Clone, Default)]
struct Setting {
    name: String,
    value: Option<Vec<Value>>,
    written: Vec<String>,
    exported: bool,
    lasts: bool,
}

impl From<Setting> for Set {
    fn from(setting: Setting) -> Set {
        Set {
            name: setting.name,
            value: setting.value.map(texts_of),
            written: setting.written,
            exported: setting.exported,
            lasts: setting.lasts,
        }
    }
}

fn texts_of(values: Vec<Value>) -> Vec<String> {
    values.into_iter().map(|value| value.text).collect()
}

#[derive(Debug, Clone, Default)]
pub struct Scope {
    held: Held,
    outside: Vec<Outside>,
    scripts_around: usize,
    tells_its_folder: bool,
    substituted_before: Vec<String>,
    stands_in: Option<PathBuf>,
    is_run_by_sudo: bool,
    pub(super) doubtful: BTreeSet<String>,
    pub(super) folder_is_in_doubt: bool,
    pub(super) filled_in_later: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) word: String,
    pub(super) keeps_what_was_there: bool,
}

#[derive(Debug, Clone)]
struct Outside {
    subshell: usize,
    held: Held,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Input {
    #[default]
    OfTheShell,
    OfTheShellTakenByAWrapper,
    Text(String),
    FromAPipe,
    FromElsewhere,
}

impl Input {
    pub(super) fn text(&self) -> Option<&str> {
        match self {
            Input::Text(text) => Some(text),
            _ => None,
        }
    }

    fn taken_by_a_wrapper(self) -> Input {
        match self {
            Input::OfTheShell | Input::OfTheShellTakenByAWrapper => {
                Input::OfTheShellTakenByAWrapper
            }
            Input::Text(_) | Input::FromAPipe | Input::FromElsewhere => Input::FromElsewhere,
        }
    }
}

pub(super) struct SimpleRead {
    pub(super) ran: Option<Ran>,
    pub(super) typed: String,
    pub(super) runs_in_another_folder: bool,
    pub(super) exit: ExitOfTheWrapper,
    pub(super) input: Input,
    pub(super) filled_in_later: Option<String>,
    pub(super) is_run_by_sudo: bool,
    before_the_program: Vec<String>,
    sets: Vec<Setting>,
    held: Held,
}

impl SimpleRead {
    pub(super) fn home_the_call_sets(&self) -> Option<&str> {
        let home = self.held.get(HOME)?.first()?;
        Some(home.text.as_str())
    }

    pub(super) fn variables(&self) -> Variables {
        self.held
            .iter()
            .filter_map(|(name, values)| Some((name.clone(), values.first()?.text.clone())))
            .collect()
    }
}

impl From<Variables> for Scope {
    fn from(variables: Variables) -> Scope {
        Scope {
            held: variables
                .into_iter()
                .map(|(name, text)| (name, vec![Value { text, quoted: true }]))
                .collect(),
            ..Scope::default()
        }
    }
}

impl Scope {
    pub fn value(&self, name: &str) -> Option<&str> {
        self.held
            .get(name)?
            .first()
            .map(|value| value.text.as_str())
    }

    pub fn ran(&self, simple: &Simple) -> Option<Ran> {
        self.read(simple).ran
    }

    pub fn words_from_the_first_wrapper_to_the_program(&self, simple: &Simple) -> Vec<String> {
        let read = self.read(simple);
        if read.ran.is_none() || read.before_the_program.is_empty() {
            return Vec::new();
        }
        let mut words = read.before_the_program;
        words.push(read.typed);
        words
    }

    pub fn sets(&self, simple: &Simple) -> Vec<Set> {
        self.read(simple).sets.into_iter().map(Set::from).collect()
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
        let mut is_set = false;
        for set in self.read(simple).sets {
            if set.lasts {
                hold(&mut self.held, &set);
                is_set = true;
            }
        }
        if is_set {
            self.substituted_before = self.substitutes(simple);
        }
    }

    pub(super) fn substitutes(&self, simple: &Simple) -> Vec<String> {
        let mut all = self.substituted_before.clone();
        for script in simple.substitutions_it_runs() {
            if !all.contains(script) {
                all.push(script.clone());
            }
        }
        all
    }

    pub(super) fn that_tells_its_folder() -> Scope {
        Scope {
            tells_its_folder: true,
            ..Scope::default()
        }
    }

    pub(super) fn stands_in(&mut self, folder: Option<&Path>, is_in_doubt: bool) {
        self.folder_is_in_doubt = is_in_doubt;
        self.stands_in = folder.filter(|_| !is_in_doubt).map(Path::to_path_buf);
        if !self.tells_its_folder {
            return;
        }
        let name = FOLDER_OF_THE_SHELL.to_owned();
        match folder.filter(|_| !is_in_doubt) {
            Some(folder) => {
                let text = folder.to_string_lossy().into_owned();
                self.held.insert(name, vec![Value { text, quoted: true }]);
            }
            None => {
                self.held.remove(&name);
            }
        }
    }

    pub fn inside(&self) -> Scope {
        Scope {
            outside: Vec::new(),
            ..self.clone()
        }
    }

    pub fn given_to(&self, simple: &Simple) -> Scope {
        let read = self.read(simple);
        let mut inside = Scope {
            held: read.held,
            scripts_around: self.scripts_around + 1,
            substituted_before: self.substitutes(simple),
            is_run_by_sudo: read.is_run_by_sudo,
            ..self.inside()
        };
        inside.filled_in_later.extend(read.filled_in_later);
        inside
    }

    pub(super) fn elsewhere(&self) -> Scope {
        Scope {
            scripts_around: self.scripts_around + 1,
            ..Scope::default()
        }
    }

    pub(super) fn is_too_deep(&self) -> bool {
        self.scripts_around >= DEEPEST_SCRIPT_READ
    }

    pub fn script_of(&self, simple: &Simple) -> Option<String> {
        self.held_by(simple, &self.ran(simple)?)
            .map(|held| held.script)
    }

    pub(super) fn held_by(&self, simple: &Simple, ran: &Ran) -> Option<HeldScript> {
        let input = self.read(simple).input;
        script_held_by(ran, input.text()).filter(|_| !self.is_too_deep())
    }

    pub(super) fn has_unresolved_expansions(&self, simple: &Simple) -> bool {
        simple
            .command_words()
            .iter()
            .chain(&simple.heredoc)
            .chain(&simple.here_string)
            .any(|word| {
                !word.substitutions.is_empty()
                    || !word.live.is_empty()
                    || word.variables.iter().any(|used| {
                        let Some(values) = self.held.get(&used.name) else {
                            return true;
                        };
                        let unresolved = |value: &Value| value.text.contains(['$', '`']);
                        match used.item {
                            Item::Nth(nth) => values.get(nth).is_none_or(unresolved),
                            Item::Each | Item::AllAsOne => values.iter().any(unresolved),
                        }
                    })
            })
    }

    pub(super) fn input_of(&self, simple: &Simple) -> Input {
        if let Some(word) = simple.heredoc.as_ref().or(simple.here_string.as_ref()) {
            let given = word.given(&self.held, Unquoted::Whole);
            return Input::Text(given.into_iter().map(|word| word.text).collect());
        }
        if simple.redirects_input() {
            Input::FromElsewhere
        } else if simple.is_fed_by_a_pipe {
            Input::FromAPipe
        } else {
            Input::OfTheShell
        }
    }

    pub(super) fn words_run(&self, simple: &Simple) -> Option<Vec<String>> {
        let SimpleRead { ran, typed, .. } = self.read(simple);
        Some(
            std::iter::once(typed)
                .chain(ran?.args_as_sh_splits_them)
                .collect(),
        )
    }

    pub(super) fn opened_to_write(&self, simple: &Simple) -> Vec<Target> {
        simple
            .redirects
            .iter()
            .filter(|(op, _)| op.contains('>'))
            .filter_map(|(op, target)| Some((op, target.as_ref()?)))
            .filter(|(_, target)| !target.is_data)
            .flat_map(|(op, target)| {
                let may_be_a_stream = op.ends_with('&');
                target
                    .given(&self.held, Unquoted::Whole)
                    .into_iter()
                    .map(|word| word.text)
                    .filter(move |text| !may_be_a_stream || !names_a_stream(text))
                    .map(|word| Target {
                        word,
                        keeps_what_was_there: op.contains(">>"),
                    })
            })
            .collect()
    }

    pub(super) fn redirected_into(&self, simple: &Simple) -> Vec<String> {
        simple
            .redirects
            .iter()
            .filter(|(op, _)| op.contains('>'))
            .filter_map(|(_, target)| target.as_ref())
            .flat_map(|target| target.given(&self.held, Unquoted::Whole))
            .map(|target| target.text)
            .collect()
    }

    pub(super) fn starts_elsewhere(&self, simple: &Simple) -> bool {
        let read = self.read(simple);
        read.ran.is_some() && read.runs_in_another_folder
    }

    pub(super) fn read(&self, simple: &Simple) -> SimpleRead {
        let mut reading = SimpleRead {
            ran: None,
            typed: String::new(),
            runs_in_another_folder: false,
            exit: ExitOfTheWrapper::IsItsOwn,
            input: self.input_of(simple),
            filled_in_later: None,
            is_run_by_sudo: self.is_run_by_sudo,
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
            match wrapped_by(&program, rest) {
                Wrapped::Through(through) => {
                    reading.runs_in_another_folder |= through.runs_in_another_folder;
                    reading.exit = reading.exit.max(through.exit);
                    if through.takes_the_input {
                        reading.input = reading.input.taken_by_a_wrapper();
                    }
                    reading.filled_in_later =
                        through.filled_in_later.or(reading.filled_in_later.take());
                    if program == SUDO {
                        reading.is_run_by_sudo = true;
                        for name in SUDO_SETS_ANEW {
                            reading.held.remove(name);
                        }
                    }
                    reading.before_the_program.push(typed);
                    let taken = through.taken_by_the_wrapper.iter();
                    reading.before_the_program.extend(
                        taken
                            .flat_map(|word| word.given(&self.held, Unquoted::Whole))
                            .map(|word| word.text),
                    );
                    words = through.command;
                    at = 0;
                    continue;
                }
                Wrapped::Nothing => break,
                Wrapped::NoWrapper => {}
            }
            reading.typed = typed;
            reading.ran = Some(self.ran_with(simple, program, rest));
            break;
        }
        match &reading.ran {
            None => reading.sets.iter_mut().for_each(|set| set.lasts = true),
            Some(ran) => {
                reading.sets.extend(ran.names_it_sets().map(|name| Setting {
                    name: name.clone(),
                    lasts: true,
                    ..Setting::default()
                }));
                reading
                    .sets
                    .extend(ran.environment_it_enters_or_leaves(self.stands_in.as_deref()));
            }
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

fn environment_entered_by(script: &str) -> Option<&Path> {
    let script = Path::new(script);
    let programs = script.parent()?;
    let is_one_of = |path: &Path, names: &[&str]| {
        names
            .iter()
            .any(|name| path.file_name() == Some(name.as_ref()))
    };
    (is_one_of(script, &ENTERS_AN_ENVIRONMENT)
        && is_one_of(programs, &ENVIRONMENTS_KEEP_PROGRAMS_IN))
    .then(|| programs.parent())?
}

fn as_the_shell_holds_it(environment: &Path, folder: Option<&Path>) -> String {
    let below_home = HOME_AS_WRITTEN
        .iter()
        .find_map(|home| environment.strip_prefix(home).ok());
    let there = match (below_home, folder) {
        (Some(_), _) => environment.to_path_buf(),
        (None, Some(folder)) => normal(&folder.join(environment)),
        (None, None) => environment.to_path_buf(),
    };
    let is_the_same_from_any_folder = below_home.is_some() || there.is_absolute();
    let filled_in = below_home.unwrap_or(&there).to_string_lossy();
    if is_the_same_from_any_folder && !filled_in.contains(['$', '`', '~']) {
        there.to_string_lossy().into_owned()
    } else {
        VIRTUAL_ENV_LEFT_AS_WRITTEN.to_owned()
    }
}

fn names_a_stream(text: &str) -> bool {
    text.starts_with('$')
        || text
            .trim_end_matches('-')
            .chars()
            .all(|c| c.is_ascii_digit())
}

fn hold(held: &mut Held, set: &Setting) {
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

fn set_by(word: &Word, held: &Held) -> Option<Setting> {
    let (name, _) = assigned_by(&word.text)?;
    let appends = word.text[name.len()..].starts_with('+');
    let given = match &word.array {
        Some(items) => items_of(items, held),
        None => word
            .given(held, Unquoted::Whole)
            .first()
            .and_then(|word| assigned_by(&word.text))
            .map(|(_, value)| {
                vec![Value {
                    text: value.to_owned(),
                    quoted: word.quoted,
                }]
            }),
    };
    let written = match (&given, &word.array) {
        (Some(given), _) => texts_of(given.clone()),
        (None, Some(items)) => values_with_keys(items, held),
        (None, None) => Vec::new(),
    };
    let value = match (given, held.get(name).filter(|_| appends)) {
        (Some(given), Some(before)) => Some(appended(before, given, word.array.is_some())),
        (Some(given), None) if !appends => Some(given),
        _ => None,
    };
    Some(Setting {
        name: name.to_owned(),
        value,
        written,
        ..Setting::default()
    })
}

const ENDS_A_KEY: &str = "]=";

fn after_its_key(item: &str) -> Option<&str> {
    let (_, value) = item.strip_prefix('[')?.split_once(ENDS_A_KEY)?;
    Some(value)
}

fn items_of(items: &[Word], held: &Held) -> Option<Vec<Value>> {
    let has_keys = items.iter().any(|item| after_its_key(&item.text).is_some());
    (!has_keys).then(|| {
        items
            .iter()
            .flat_map(|item| item.given(held, Unquoted::Split))
            .map(|word| Value {
                text: word.text,
                quoted: word.quoted,
            })
            .collect()
    })
}

fn values_with_keys(items: &[Word], held: &Held) -> Vec<String> {
    items
        .iter()
        .flat_map(|item| item.given(held, Unquoted::Whole))
        .map(|word| match after_its_key(&word.text) {
            Some(value) => value.to_owned(),
            None => word.text,
        })
        .collect()
}

fn appended(before: &[Value], given: Vec<Value>, as_items: bool) -> Vec<Value> {
    let mut value = before.to_vec();
    match value.first_mut() {
        Some(first) if !as_items => {
            first.quoted |= given.iter().any(|value| value.quoted);
            first.text.push_str(&texts_of(given).concat());
        }
        _ => value.extend(given),
    }
    value
}

fn declared_by(program: &str, words: &[Word], held: &mut Held) -> Vec<Setting> {
    let exported = program == EXPORT
        || words.iter().any(|word| {
            word.text.starts_with('-') && !word.text.starts_with("--") && word.text.contains('x')
        });
    let mut sets = Vec::new();
    for word in words {
        let named = || {
            is_variable_name(&word.text).then(|| Setting {
                name: word.text.clone(),
                value: held.get(&word.text).cloned(),
                lasts: true,
                ..Setting::default()
            })
        };
        if let Some(set) = set_by(word, held).or_else(named) {
            hold(held, &set);
            sets.push(Setting { exported, ..set });
        }
    }
    sets
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unquoted {
    Split,
    Whole,
}

enum WordPart<'a> {
    Text { text: Cow<'a, str>, quoted: bool },
    SplitBySh { text: &'a str, quoted: bool },
    NextWord,
}

#[derive(Default)]
struct Built {
    text: String,
    quoted: bool,
}

impl Built {
    fn push(&mut self, text: &str, quoted: bool) {
        self.text.push_str(text);
        self.quoted |= quoted;
    }
}

impl Word {
    fn given(&self, held: &Held, unquoted: Unquoted) -> Vec<Word> {
        if self.is_only_an_empty_array(held) {
            return Vec::new();
        }
        let mut words = Vec::new();
        let begins_with_a_word = self.quoted || unquoted == Unquoted::Whole;
        let mut word = begins_with_a_word.then(Built::default);
        for part in self.parts(held, unquoted) {
            match part {
                WordPart::Text { text, .. } if text.is_empty() => {}
                WordPart::Text { text, quoted } => {
                    word.get_or_insert_default().push(&text, quoted);
                }
                WordPart::NextWord => words.extend(word.replace(Built::default())),
                WordPart::SplitBySh { text, quoted } => {
                    for (at, piece) in text.split(SH_SPLITS_AT).enumerate() {
                        if at > 0 {
                            words.extend(word.take());
                        }
                        if !piece.is_empty() {
                            word.get_or_insert_default().push(piece, quoted);
                        }
                    }
                }
            }
        }
        words.extend(word);
        words
            .into_iter()
            .map(|Built { text, quoted }| Word {
                quoted: quoted || (self.quoted && text.is_empty()),
                text,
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
            let whole_or_split = |value: &'a Value| {
                let quoted = match used.item {
                    Item::Nth(_) => self.quoted && value.quoted,
                    Item::Each | Item::AllAsOne => value.quoted,
                };
                let text = value.text.as_str();
                if splits {
                    WordPart::SplitBySh { text, quoted }
                } else {
                    WordPart::Text {
                        text: Cow::Borrowed(text),
                        quoted,
                    }
                }
            };
            let mut given = Vec::new();
            match used.item {
                Item::Nth(nth) => match items.get(nth) {
                    Some(value) => given.push(whole_or_split(value)),
                    None => continue,
                },
                Item::AllAsOne if used.in_double_quotes => {
                    given.push(WordPart::Text {
                        text: Cow::Owned(texts_of(items.clone()).join(" ")),
                        quoted: true,
                    });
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
            parts.push(self.literally(copied..used.at.start));
            parts.extend(given);
            copied = used.at.end;
        }
        parts.push(self.literally(copied..self.text.len()));
        parts
    }

    fn literally(&self, at: Range<usize>) -> WordPart<'_> {
        WordPart::Text {
            text: Cow::Borrowed(&self.text[at]),
            quoted: self.quoted,
        }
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

    fn environment_it_enters_or_leaves(&self, folder: Option<&Path>) -> Option<Setting> {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let (name, entered) = match (self.program.as_str(), args.as_slice()) {
            ("." | "source", [script, given @ ..]) => {
                let around = environment_entered_by(script)?;
                match given {
                    [named, ..] => (CONDA_DEFAULT_ENV, Some((*named).to_owned())),
                    [] => (VIRTUAL_ENV, Some(as_the_shell_holds_it(around, folder))),
                }
            }
            ("deactivate", _) => (VIRTUAL_ENV, None),
            ("conda" | "mamba" | "micromamba", ["activate", given @ ..]) => {
                let named = given.iter().find(|word| !word.starts_with('-'));
                let named = named.copied().unwrap_or(CONDAS_OWN_ENVIRONMENT);
                (CONDA_DEFAULT_ENV, Some(named.to_owned()))
            }
            ("conda" | "mamba" | "micromamba", ["deactivate", ..]) => (CONDA_DEFAULT_ENV, None),
            _ => return None,
        };
        Some(Setting {
            name: name.to_owned(),
            value: entered.map(|text| vec![Value { text, quoted: true }]),
            exported: true,
            lasts: true,
            ..Setting::default()
        })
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

    use shell_cases::{At, Held, SHELL_CASES};

    use super::{Ran, Scope, Variables};
    use crate::report::shell::{Place, everything_ran, pipelines, placed, read_command};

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
    fn each_case_tells_where_what_it_runs_runs_and_what_cannot_be_read() {
        let top = tempfile::tempdir().unwrap();
        std::fs::create_dir(top.path().join("a")).unwrap();
        for case in SHELL_CASES {
            let reading = read_command(case.command, top.path());
            let unread: Vec<&str> = reading.unread.iter().map(|part| &*part.text).collect();
            assert_eq!(unread, case.unread, "unread: {}", case.command);
            if case.places.is_empty() {
                continue;
            }
            let told: Vec<_> = reading
                .ran
                .iter()
                .map(|found| {
                    let folder = found.folder.as_deref().map(|folder| {
                        let folder = folder.strip_prefix(top.path()).unwrap_or(folder);
                        folder.display().to_string()
                    });
                    let run = in_one_line(&found.ran.program, &found.ran.args_as_sh_splits_them);
                    (run, found.place.clone(), folder)
                })
                .collect();
            let expected: Vec<_> = case
                .places
                .iter()
                .map(|at| {
                    let place = match at.place {
                        At::ThisMachine => Place::ThisMachine,
                        At::OtherMachine(host) => Place::OtherMachine(host.to_owned()),
                        At::Container(name) => Place::Container(name.to_owned()),
                    };
                    (at.run.to_owned(), place, at.folder.map(str::to_owned))
                })
                .collect();
            assert_eq!(told, expected, "{}", case.command);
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
                let found = scope.held.get(*name).cloned().map(super::texts_of);
                match held {
                    Held::Items(items) => {
                        assert_eq!(
                            found.as_deref().unwrap_or_default(),
                            *items,
                            "{}",
                            case.command
                        );
                    }
                    Held::Unknown => assert_eq!(found, None, "{name}: {}", case.command),
                }
            }
        }
    }

    #[test]
    fn only_words_the_wrappers_took_stand_between_the_first_wrapper_and_the_program() {
        for (command, words) in [
            ("git log --grep x", ""),
            ("g=git; $g log --grep x", ""),
            ("g='git -C a'; $g log --grep x", ""),
            ("A=b git log", ""),
            ("command git log --grep x -- a/git", "command git"),
            (
                "w='flock -w 5'; l=k; $w $l bin/git log",
                "flock -w 5 k bin/git",
            ),
            (
                "flock k nice -n 5 env -u A B=c git log",
                "flock k nice -n 5 env -u A git",
            ),
            ("sudo -l", ""),
            ("env A=b", ""),
        ] {
            let mut scope = Scope::default();
            let mut found = Vec::new();
            for simple in pipelines(command).iter().flat_map(|all| &all.commands) {
                found = scope.words_from_the_first_wrapper_to_the_program(simple);
                scope.follow(simple);
            }
            assert_eq!(found.join(" "), words, "{command}");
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
    fn what_is_written_is_told_also_when_the_whole_value_is_unknown() {
        for (command, value, written) in [
            ("f=a", Some(vec!["a"]), vec!["a"]),
            ("f+=a", None, vec!["a"]),
            ("f+=(a b)", None, vec!["a", "b"]),
            ("f=([x]=a [y]='b c')", None, vec!["a", "b c"]),
            ("export f+=a", None, vec!["a"]),
            ("read f", None, vec![]),
        ] {
            let simple = &pipelines(command)[0].commands[0];
            let [set] = &Scope::default().sets(simple)[..] else {
                panic!("{command}");
            };
            let told = set.value.as_deref();
            assert_eq!(
                told.map(|told| told.iter().map(String::as_str).collect()),
                value
            );
            assert_eq!(set.written, written, "{command}");
        }
    }

    #[test]
    fn a_search_given_by_an_array_names_the_paths_the_same_search_written_out_does() {
        for (by_array, written_out) in [
            ("a=(-n x src); grep \"${a[@]}\"", "grep -n x src"),
            ("a=(-n x src); grep ${a[@]}", "grep -n x src"),
            ("a=(-n); a+=(x src); grep \"${a[@]}\"", "grep -n x src"),
            ("a=(-n); grep \"${a[@]}\" x src", "grep -n x src"),
            (
                "a=(-n); b=(\"${a[@]}\" x src); grep \"${b[@]}\"",
                "grep -n x src",
            ),
            ("a=(-n); grep \"${a[0]}\" x src", "grep -n x src"),
            (
                "a=(-c -- '-x' src); grep \"${a[@]}\"",
                "grep -c -- '-x' src",
            ),
            ("a=(-c -- '-x' src); grep ${a[@]}", "grep -c -- '-x' src"),
            ("a=(-e x src lib); grep \"${a[@]}\"", "grep -e x src lib"),
        ] {
            let named = |command: &str| {
                let ran = everything_ran(&pipelines(command), Variables::new());
                ran[0].paths_named.clone()
            };
            assert_eq!(named(by_array), named(written_out), "{by_array}");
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
