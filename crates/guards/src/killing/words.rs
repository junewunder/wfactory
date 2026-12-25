use std::path::Path;

use os::System;
use wf::report::shell::{Ran, RanIn, Variables, everything_ran, everything_ran_from, pipelines};

const PKILL: &str = "pkill";
const PGREP: &str = "pgrep";
const KILLALL: &str = "killall";
const KILL: &str = "kill";
const SSH: &str = "ssh";
const SSH_LETTERS_TAKING_A_VALUE: &str = "BbcDEeFIiJLlmOoPpQRSWw";
const ENDS_THE_FLAGS: &str = "--";
const FILLED_IN_BY_XARGS: &str = "{}";
const THE_FOLDER: [&str; 3] = ["${PWD}", "$PWD", "$(pwd)"];
const ONLY_ASKS_WHETHER_IT_RUNS: [&str; 2] = ["0", "EXIT"];
const KILL_THAT_ONLY_TELLS: [&str; 7] = ["-l", "-L", "-p", "--list", "--table", "--pid", "--help"];
const KILL_NAMES_ITS_SIGNAL_NEXT: [&str; 3] = ["-s", "-n", "--signal"];
const EVERY_PROCESS: &str = "-1";
const OWN_GROUP: &str = "0";
const LONGEST_NAME_ON_LINUX: usize = 15;
const LONGEST_NAME_ON_MACOS: usize = 16;
const SIGNALS: [&str; 36] = [
    "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "IOT", "BUS", "FPE", "KILL", "USR1", "SEGV",
    "USR2", "PIPE", "ALRM", "TERM", "STKFLT", "CHLD", "CLD", "CONT", "STOP", "TSTP", "TTIN",
    "TTOU", "URG", "XCPU", "XFSZ", "VTALRM", "PROF", "WINCH", "IO", "POLL", "PWR", "SYS", "EXIT",
    "INFO",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kill {
    pub signal: Option<String>,
    pub targets: Vec<Target>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Process(u32),
    Group(u32),
    OwnShell,
    Every,
    Selected(Selection),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    pub patterns: Vec<String>,
    pub narrowed_by: Vec<String>,
    pub cut_names: Vec<String>,
    pub full: bool,
    pub ignores_case: bool,
    pub exact: bool,
    pub newest: bool,
    pub oldest: bool,
    pub inverts: bool,
    pub leaves_out_ancestors: bool,
    pub whole_groups: bool,
    pub can_leave_out_ancestors: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnAnotherMachine {
    pub command: String,
    pub kill: Kill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Full,
    IgnoresCase,
    Exact,
    Newest,
    Oldest,
    Inverts,
    LeavesOutAncestors,
    TakesInAncestors,
    Regexp,
    WholeGroups,
    Narrows,
    NarrowsByAValue,
    NarrowsByAFile,
    Signal,
    ChoosesNothing,
    ChoosesNothingByAValue,
    ListsNothing,
}

impl Role {
    fn takes_a_value(self) -> bool {
        matches!(
            self,
            Role::NarrowsByAValue
                | Role::NarrowsByAFile
                | Role::Signal
                | Role::ChoosesNothingByAValue
        )
    }
}

type Flag = (&'static str, &'static str, Role);

const PKILL_AND_PGREP_ON_LINUX: &[Flag] = &[
    ("-f", "--full", Role::Full),
    ("-i", "--ignore-case", Role::IgnoresCase),
    ("-x", "--exact", Role::Exact),
    ("-n", "--newest", Role::Newest),
    ("-o", "--oldest", Role::Oldest),
    ("-A", "--ignore-ancestors", Role::LeavesOutAncestors),
    ("-L", "--logpidfile", Role::Narrows),
    ("-F", "--pidfile", Role::NarrowsByAFile),
    ("-g", "--pgroup", Role::NarrowsByAValue),
    ("-G", "--group", Role::NarrowsByAValue),
    ("-O", "--older", Role::NarrowsByAValue),
    ("-p", "--pid", Role::NarrowsByAValue),
    ("-P", "--parent", Role::NarrowsByAValue),
    ("-s", "--session", Role::NarrowsByAValue),
    ("-t", "--terminal", Role::NarrowsByAValue),
    ("-u", "--euid", Role::NarrowsByAValue),
    ("-U", "--uid", Role::NarrowsByAValue),
    ("-r", "--runstates", Role::NarrowsByAValue),
    ("", "--cgroup", Role::NarrowsByAValue),
    ("", "--ns", Role::NarrowsByAValue),
    ("", "--nslist", Role::NarrowsByAValue),
    ("", "--env", Role::NarrowsByAValue),
    ("", "--signal", Role::Signal),
    ("", "--inverse", Role::Inverts),
    ("-c", "--count", Role::ChoosesNothing),
    ("-H", "--require-handler", Role::ChoosesNothing),
    ("-Q", "--shell-quote", Role::ChoosesNothing),
];

const ONLY_PKILL_ON_LINUX: &[Flag] = &[
    ("-e", "--echo", Role::ChoosesNothing),
    ("-m", "--mrelease", Role::ChoosesNothing),
    ("-q", "--queue", Role::ChoosesNothingByAValue),
];

const ONLY_PGREP_ON_LINUX: &[Flag] = &[
    ("-v", "", Role::Inverts),
    ("-l", "--list-name", Role::ChoosesNothing),
    ("-a", "--list-full", Role::ChoosesNothing),
    ("-w", "--lightweight", Role::ChoosesNothing),
    ("-d", "--delimiter", Role::ChoosesNothingByAValue),
    ("", "--quiet", Role::ListsNothing),
];

const PKILL_AND_PGREP_ON_MACOS: &[Flag] = &[
    ("-f", "", Role::Full),
    ("-i", "", Role::IgnoresCase),
    ("-x", "", Role::Exact),
    ("-n", "", Role::Newest),
    ("-o", "", Role::Oldest),
    ("-a", "", Role::TakesInAncestors),
    ("-L", "", Role::Narrows),
    ("-F", "", Role::NarrowsByAFile),
    ("-g", "", Role::NarrowsByAValue),
    ("-G", "", Role::NarrowsByAValue),
    ("-P", "", Role::NarrowsByAValue),
    ("-t", "", Role::NarrowsByAValue),
    ("-u", "", Role::NarrowsByAValue),
    ("-U", "", Role::NarrowsByAValue),
    ("-v", "", Role::Inverts),
    ("-l", "", Role::ChoosesNothing),
];

const ONLY_PKILL_ON_MACOS: &[Flag] = &[("-I", "", Role::ChoosesNothing)];

const ONLY_PGREP_ON_MACOS: &[Flag] = &[
    ("-d", "", Role::ChoosesNothingByAValue),
    ("-q", "", Role::ListsNothing),
];

const KILLALL_ON_LINUX: &[Flag] = &[
    ("-I", "--ignore-case", Role::IgnoresCase),
    ("-r", "--regexp", Role::Regexp),
    ("-g", "--process-group", Role::WholeGroups),
    ("-u", "--user", Role::NarrowsByAValue),
    ("-s", "--signal", Role::Signal),
    ("-e", "--exact", Role::ChoosesNothing),
    ("-i", "--interactive", Role::ChoosesNothing),
    ("-q", "--quiet", Role::ChoosesNothing),
    ("-v", "--verbose", Role::ChoosesNothing),
    ("-w", "--wait", Role::ChoosesNothing),
];

const KILLALL_ON_MACOS: &[Flag] = &[
    ("-m", "", Role::Regexp),
    ("-u", "", Role::NarrowsByAValue),
    ("-e", "", Role::ChoosesNothing),
    ("-q", "", Role::ChoosesNothing),
    ("-v", "", Role::ChoosesNothing),
    ("-z", "", Role::ChoosesNothing),
];

struct Given {
    flags: Vec<(&'static Flag, String)>,
    operands: Vec<String>,
}

fn read(words: &[String], known: &[&'static [Flag]], system: System) -> Option<Given> {
    let flag_where =
        |is_it: &dyn Fn(&Flag) -> bool| known.iter().copied().flatten().find(|flag| is_it(flag));
    let mut given = Given {
        flags: Vec::new(),
        operands: Vec::new(),
    };
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        let stays_for_the_flags = system == System::Linux || given.operands.is_empty();
        if word == ENDS_THE_FLAGS && stays_for_the_flags {
            given.operands.extend(rest.cloned());
            break;
        }
        if word.len() < 2 || !word.starts_with('-') || !stays_for_the_flags {
            given.operands.push(word.clone());
            continue;
        }
        if word.starts_with(ENDS_THE_FLAGS) {
            let (name, attached) = match word.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (word.as_str(), None),
            };
            let flag = flag_where(&|(_, long, _)| *long == name)?;
            let value = match attached {
                Some(value) => value,
                None if flag.2.takes_a_value() => rest.next()?.clone(),
                None => String::new(),
            };
            given.flags.push((flag, value));
            continue;
        }
        let letters = &word[1..];
        for (at, letter) in letters.char_indices() {
            let flag = flag_where(&|(short, ..)| {
                short.strip_prefix('-') == Some(letter.to_string().as_str())
            })?;
            if flag.2.takes_a_value() {
                let attached = &letters[at + letter.len_utf8()..];
                let value = if attached.is_empty() {
                    rest.next()?.clone()
                } else {
                    attached.to_owned()
                };
                given.flags.push((flag, value));
                break;
            }
            given.flags.push((flag, String::new()));
        }
    }
    Some(given)
}

fn signal_named(word: &str) -> Option<&str> {
    let name = word.strip_prefix('-')?;
    let is_a_number = !name.is_empty() && name.chars().all(|c| c.is_ascii_digit());
    let bare = name.strip_prefix("SIG").unwrap_or(name);
    (is_a_number || SIGNALS.contains(&bare) || bare.starts_with("RTM")).then_some(name)
}

fn without_its_signal(args: &[String]) -> (Option<String>, Vec<String>) {
    let before_the_operands = args
        .iter()
        .position(|word| word == ENDS_THE_FLAGS)
        .unwrap_or(args.len());
    let mut words = args.to_vec();
    let at = args[..before_the_operands]
        .iter()
        .position(|word| signal_named(word).is_some());
    let signal = at
        .map(|at| words.remove(at))
        .and_then(|word| signal_named(&word).map(str::to_owned));
    (signal, words)
}

fn selected_by(
    words: &[String],
    known: &[&'static [Flag]],
    system: System,
    folder: Option<&Path>,
) -> Option<(Option<String>, Selection, bool)> {
    let given = read(words, known, system)?;
    let mut signal = None;
    let mut is_a_regexp = false;
    let mut selection = Selection {
        patterns: given.operands,
        leaves_out_ancestors: system == System::MacOs,
        ..Selection::default()
    };
    for ((short, long, role), value) in given.flags {
        let flag = if short.is_empty() { long } else { short };
        match role {
            Role::Full => selection.full = true,
            Role::IgnoresCase => selection.ignores_case = true,
            Role::Exact => selection.exact = true,
            Role::Newest => selection.newest = true,
            Role::Oldest => selection.oldest = true,
            Role::Inverts => selection.inverts = true,
            Role::LeavesOutAncestors => selection.leaves_out_ancestors = true,
            Role::TakesInAncestors => selection.leaves_out_ancestors = false,
            Role::Regexp => is_a_regexp = true,
            Role::WholeGroups => selection.whole_groups = true,
            Role::Narrows => selection.narrowed_by.push((*flag).to_owned()),
            Role::NarrowsByAValue => selection.narrowed_by.extend([(*flag).to_owned(), value]),
            Role::NarrowsByAFile => {
                let file = folder?.join(value).to_string_lossy().into_owned();
                selection.narrowed_by.extend([(*flag).to_owned(), file]);
            }
            Role::Signal => signal = Some(value),
            Role::ChoosesNothing | Role::ChoosesNothingByAValue => {}
            Role::ListsNothing => return None,
        }
    }
    let chooses = !selection.patterns.is_empty() || !selection.narrowed_by.is_empty();
    chooses.then_some((signal, selection, is_a_regexp))
}

fn selected_by_pattern(
    words: &[String],
    known: [&'static [Flag]; 2],
    system: System,
    folder: Option<&Path>,
) -> Option<(Option<String>, Selection)> {
    let (signal, mut selection, _) = selected_by(words, &known, system, folder)?;
    let inverts_one = selection.inverts && (selection.newest || selection.oldest);
    if system == System::Linux && (selection.patterns.len() > 1 || inverts_one) {
        return None;
    }
    selection.can_leave_out_ancestors = system == System::Linux;
    Some((signal, selection))
}

fn selected_by_pkill(
    args: &[String],
    system: System,
    folder: Option<&Path>,
) -> Option<(Option<String>, Selection)> {
    let known = match system {
        System::Linux => [PKILL_AND_PGREP_ON_LINUX, ONLY_PKILL_ON_LINUX],
        System::MacOs => [PKILL_AND_PGREP_ON_MACOS, ONLY_PKILL_ON_MACOS],
    };
    let (first, words) = without_its_signal(args);
    let (named, selection) = selected_by_pattern(&words, known, system, folder)?;
    Some((named.or(first), selection))
}

pub fn selected_by_pgrep(
    args: &[String],
    system: System,
    folder: Option<&Path>,
) -> Option<Selection> {
    let known = match system {
        System::Linux => [PKILL_AND_PGREP_ON_LINUX, ONLY_PGREP_ON_LINUX],
        System::MacOs => [PKILL_AND_PGREP_ON_MACOS, ONLY_PGREP_ON_MACOS],
    };
    let (_, selection) = selected_by_pattern(args, known, system, folder)?;
    Some(selection)
}

pub fn as_the_system_keeps_it(name: &str, system: System) -> String {
    let longest = match system {
        System::Linux => LONGEST_NAME_ON_LINUX,
        System::MacOs => LONGEST_NAME_ON_MACOS,
    };
    name.chars().take(longest).collect()
}

fn literally(name: &str) -> String {
    let mut pattern = String::new();
    for letter in name.chars() {
        if ".[]()*+?{}|^$\\".contains(letter) {
            pattern.push('\\');
        }
        pattern.push(letter);
    }
    pattern
}

fn selected_by_name(
    args: &[String],
    system: System,
    folder: Option<&Path>,
) -> Option<(Option<String>, Vec<Selection>)> {
    let known = match system {
        System::Linux => KILLALL_ON_LINUX,
        System::MacOs => KILLALL_ON_MACOS,
    };
    let (first, words) = without_its_signal(args);
    let (named, all, is_a_regexp) = selected_by(&words, &[known], system, folder)?;
    let signal = named.or(first);
    let all = Selection {
        leaves_out_ancestors: false,
        ..all
    };
    if all.patterns.is_empty() {
        return Some((signal, vec![all]));
    }
    let each = all.patterns.iter().map(|name| {
        let one = all.clone();
        if is_a_regexp {
            Selection {
                patterns: vec![name.clone()],
                ..one
            }
        } else if name.contains('/') {
            Selection {
                patterns: vec![format!("^{}( |$)", literally(name))],
                full: true,
                ..one
            }
        } else {
            let cut = as_the_system_keeps_it(name, system);
            Selection {
                patterns: vec![literally(&cut)],
                cut_names: (cut != *name).then(|| name.clone()).into_iter().collect(),
                exact: true,
                ..one
            }
        }
    });
    Some((signal, each.collect()))
}

pub fn is_filled_in_by_the_shell(word: &str) -> bool {
    let mut letters = word.chars().peekable();
    while let Some(letter) = letters.next() {
        let names_something =
            |next: &char| next.is_ascii_alphanumeric() || "_({!?$@*#".contains(*next);
        if letter == '`' || (letter == '$' && letters.peek().is_some_and(names_something)) {
            return true;
        }
    }
    false
}

fn with_the_folder(args: &[String], folder: Option<&Path>) -> Vec<String> {
    let Some(folder) = folder else {
        return args.to_vec();
    };
    let folder = folder.to_string_lossy();
    args.iter()
        .map(|arg| {
            THE_FOLDER
                .iter()
                .fold(arg.clone(), |arg, name| arg.replace(name, &folder))
        })
        .collect()
}

pub fn substituted(word: &str) -> Option<&str> {
    let in_dollars = word
        .strip_prefix("$(")
        .and_then(|rest| rest.strip_suffix(')'));
    in_dollars.or_else(|| word.strip_prefix('`')?.strip_suffix('`'))
}

fn listed_by(command: &str, system: System, folder: Option<&Path>) -> Option<Target> {
    let ran = everything_ran(&pipelines(command), Variables::new());
    let [ran] = ran.as_slice() else {
        return None;
    };
    listed_by_pgrep(&ran.program, &ran.args, system, folder)
}

fn listed_by_pgrep(
    program: &str,
    args: &[String],
    system: System,
    folder: Option<&Path>,
) -> Option<Target> {
    let args = with_the_folder(args, folder);
    if program != PGREP || args.iter().any(|arg| is_filled_in_by_the_shell(arg)) {
        return None;
    }
    selected_by_pgrep(&args, system, folder).map(Target::Selected)
}

fn killed_by_id(
    args: &[String],
    before: Option<&RanIn>,
    system: System,
    folder: Option<&Path>,
) -> Option<Kill> {
    let mut words = args.iter().map(String::as_str).peekable();
    let first = *words.peek()?;
    if KILL_THAT_ONLY_TELLS.contains(&first) {
        return None;
    }
    let mut signal = None;
    if KILL_NAMES_ITS_SIGNAL_NEXT.contains(&first) {
        words.next();
        signal = Some(words.next()?.to_owned());
    } else if let Some(named) = signal_named(first) {
        words.next();
        signal = Some(named.to_owned());
    }
    words.next_if_eq(&ENDS_THE_FLAGS);
    let targets = words.filter_map(|word| match word {
        EVERY_PROCESS => Some(Target::Every),
        OWN_GROUP => Some(Target::OwnShell),
        FILLED_IN_BY_XARGS => {
            let before = before?;
            listed_by_pgrep(
                &before.ran.program,
                &before.ran.args,
                system,
                before.folder.as_deref(),
            )
        }
        _ => match (word.parse(), word.strip_prefix('-').map(str::parse)) {
            (Ok(id), _) => Some(Target::Process(id)),
            (_, Some(Ok(id))) => Some(Target::Group(id)),
            _ => listed_by(substituted(word)?, system, folder),
        },
    });
    Some(Kill {
        targets: targets.collect(),
        signal,
    })
}

fn killed_by(ran: &RanIn, before: Option<&RanIn>, system: System) -> Option<Kill> {
    let folder = ran.folder.as_deref().filter(|folder| folder.is_absolute());
    let program = ran.ran.program.as_str();
    let kill = if program == KILL {
        killed_by_id(&ran.ran.args, before, system, folder)?
    } else if [PKILL, KILLALL].contains(&program) {
        let args = with_the_folder(&ran.ran.args, folder);
        if args.iter().any(|arg| is_filled_in_by_the_shell(arg)) {
            return None;
        }
        let (signal, selections) = if program == PKILL {
            let (signal, selection) = selected_by_pkill(&args, system, folder)?;
            (signal, vec![selection])
        } else {
            selected_by_name(&args, system, folder)?
        };
        Kill {
            signal,
            targets: selections.into_iter().map(Target::Selected).collect(),
        }
    } else {
        return None;
    };
    let only_asks = kill.signal.as_deref().is_some_and(|signal| {
        ONLY_ASKS_WHETHER_IT_RUNS.contains(&signal.strip_prefix("SIG").unwrap_or(signal))
    });
    (!only_asks && !kill.targets.is_empty()).then_some(kill)
}

pub fn kills_here(ran: &[RanIn], system: System) -> Vec<Kill> {
    ran.iter()
        .enumerate()
        .filter_map(|(at, one)| {
            let before = at.checked_sub(1).and_then(|before| ran.get(before));
            killed_by(one, before, system)
        })
        .collect()
}

fn given_to_ssh(args: &[String]) -> Option<String> {
    let mut words = args.iter();
    let mut host = None;
    while let Some(word) = words.next() {
        if let Some(letters) = word.strip_prefix('-') {
            let value_at = letters.find(|letter| SSH_LETTERS_TAKING_A_VALUE.contains(letter));
            if value_at.is_some_and(|at| at + 1 == letters.len()) {
                words.next();
            }
        } else if host.is_none() {
            host = Some(word);
        } else {
            let rest = words.map(String::as_str);
            let command: Vec<&str> = std::iter::once(word.as_str()).chain(rest).collect();
            return Some(command.join(" "));
        }
    }
    None
}

pub fn kills_over_ssh(ran: &[Ran]) -> Vec<OnAnotherMachine> {
    ran.iter()
        .filter(|ran| ran.program == SSH)
        .filter_map(|ran| given_to_ssh(&ran.args))
        .flat_map(|command| {
            let there = everything_ran_from(&command, Path::new(""));
            kills_here(&there, System::Linux)
                .into_iter()
                .map(move |kill| OnAnotherMachine {
                    command: command.clone(),
                    kill,
                })
        })
        .collect()
}
