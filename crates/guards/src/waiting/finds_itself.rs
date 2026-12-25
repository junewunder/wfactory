use os::System;
use wf::guard::Advice;
use wf::report::shell::{Asks, Called, GoesOn, Joint, Loop, Ran};
use wf::shell_join;

use super::listing::{Search, ps_shows_every_command_line};
use crate::killing::{is_filled_in_by_the_shell, matches, name_of, selected_by_pgrep, substituted};

const LEAVES_THE_LOOP: [&str; 4] = ["break", "exit", "return", "exec"];
const SOME_ID: &str = "4242";
const ONLY_ASKS_FOR_THE_EXIT: &str = "--quiet";
const PASSES_LINES_ON: [&str; 5] = ["cat", "head", "tail", "sort", "uniq"];
const TESTS: [&str; 3] = ["[", "[[", "test"];
const ENDS_A_TEST: [&str; 2] = ["]", "]]"];
const PS: &str = "ps";
const PGREP: &str = "pgrep";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindsItself {
    searched_with: Vec<String>,
    is_kept_out_only_by_the_word_grep: bool,
    bracketed: Option<String>,
}

struct Shell<'a> {
    name: &'a str,
    command_line: String,
    system: System,
}

enum Printed {
    Lines(String),
    ACountAboveZero,
}

struct Finding {
    printed: Printed,
    found: FindsItself,
}

struct Says {
    yes: bool,
    found: FindsItself,
}

pub fn finds_itself(waits: &Loop, shell: &str, system: System) -> Option<FindsItself> {
    let goes_on_when = match waits.goes_on {
        GoesOn::WhileItsConditionHolds => true,
        GoesOn::UntilItsConditionHolds => false,
        _ => return None,
    };
    let may_be_left = waits
        .ran_in_body
        .iter()
        .any(|found| LEAVES_THE_LOOP.contains(&found.ran.program.as_str()));
    if may_be_left || waits.is_ended_by_timeout {
        return None;
    }
    waits.shells_around_hold.iter().find_map(|text| {
        let shell = Shell {
            name: name_of(shell),
            command_line: format!("{shell} -c {text}"),
            system,
        };
        let says = shell.always_told_by(&waits.condition)?;
        (says.yes == goes_on_when).then_some(says.found)
    })
}

impl Shell<'_> {
    fn always_told_by(&self, asked: &[Asks]) -> Option<Says> {
        let mut so_far: Option<Says> = None;
        for (nth, asks) in asked.iter().enumerate() {
            let next = self.always_told_by_one(asks);
            so_far = match (nth, asks.follows) {
                (0, _) | (_, Joint::Sequence | Joint::Background) => next,
                (_, Joint::And) => both(so_far, next, true),
                (_, Joint::Or) => both(so_far, next, false),
                (_, Joint::Group) => return None,
            };
        }
        so_far
    }

    fn always_told_by_one(&self, asks: &Asks) -> Option<Says> {
        let as_a_test = match asks.commands.as_slice() {
            [called] => called
                .ran
                .as_ref()
                .filter(|ran| TESTS.contains(&ran.program.as_str()))
                .map(|ran| (ran, &called.substituted)),
            _ => None,
        };
        let says = match as_a_test {
            Some((test, substituted)) => self.always_told_by_a_test(&test.args, substituted)?,
            None => Says {
                yes: true,
                found: self.printed_by(&asks.commands)?.found,
            },
        };
        Some(Says {
            yes: says.yes != asks.is_negated,
            ..says
        })
    }

    fn always_told_by_a_test(&self, args: &[String], scripts: &[Vec<Asks>]) -> Option<Says> {
        let [script] = scripts else {
            return None;
        };
        let [asks] = script.as_slice() else {
            return None;
        };
        let Finding { printed, found } = self.printed_by(&asks.commands)?;
        let words: Vec<&str> = args
            .iter()
            .map(String::as_str)
            .filter(|word| !ENDS_A_TEST.contains(word))
            .collect();
        let (is_negated, words) = match words.as_slice() {
            ["!", rest @ ..] => (true, rest),
            words => (false, words),
        };
        let is_the_script = |word: &str| substituted(word).is_some();
        let yes = match words {
            [word] | ["-n", word] | [word, "!=", ""] if is_the_script(word) => true,
            ["-z", word] | [word, "=" | "==", ""] if is_the_script(word) => false,
            [word, compares, number]
                if is_the_script(word) && matches!(printed, Printed::ACountAboveZero) =>
            {
                match (*compares, *number) {
                    ("-gt" | "-ne" | "!=", "0") | ("-ge", "1") => true,
                    ("-eq" | "-le" | "=" | "==", "0") | ("-lt", "1") => false,
                    _ => return None,
                }
            }
            _ => return None,
        };
        Some(Says {
            yes: yes != is_negated,
            found,
        })
    }

    fn printed_by(&self, commands: &[Called]) -> Option<Finding> {
        let (first, filters) = commands.split_first()?;
        let first = first.ran.as_ref()?;
        let mut printed = match first.program.as_str() {
            PGREP => self.printed_by_pgrep(first)?,
            PS if ps_shows_every_command_line(&first.args) => {
                Printed::Lines(self.line_with_its_command())
            }
            _ => return None,
        };
        let mut searches: Vec<Search> = Vec::new();
        let mut is_kept_out_only_by_the_word_grep = false;
        for filter in filters {
            let filter = filter.ran.as_ref()?;
            let Printed::Lines(line) = &printed else {
                return None;
            };
            if filter.args.iter().any(|arg| is_filled_in_by_the_shell(arg)) {
                return None;
            }
            let program = filter.program.as_str();
            if program == "wc" && filter.args == ["-l"] {
                printed = Printed::ACountAboveZero;
                continue;
            }
            if PASSES_LINES_ON.contains(&program) {
                if filter.args.iter().all(|arg| arg.starts_with('-')) {
                    continue;
                }
                return None;
            }
            let search = Search::of_its_input(program, &filter.args)?;
            let drops_the_shell = search.matches(line)? == search.inverts;
            if drops_the_shell && !search.only_drops_the_search_itself() {
                return None;
            }
            is_kept_out_only_by_the_word_grep |= drops_the_shell;
            if search.counts {
                printed = Printed::ACountAboveZero;
            }
            searches.push(search);
        }
        let searched_with = if first.program == PS {
            let named = searches.iter().find(|search| !search.inverts)?;
            let ignores_case = named.ignores_case.then_some("-i");
            std::iter::once("-f")
                .chain(ignores_case)
                .chain([named.pattern.as_str()])
                .map(str::to_owned)
                .collect()
        } else {
            first.args.clone()
        };
        Some(Finding {
            printed,
            found: FindsItself {
                bracketed: self.missed_with_a_bracket(&searched_with),
                searched_with,
                is_kept_out_only_by_the_word_grep,
            },
        })
    }

    fn line_with_its_command(&self) -> String {
        format!("{SOME_ID} {}", self.command_line.replace('\n', " "))
    }

    fn printed_by_pgrep(&self, pgrep: &Ran) -> Option<Printed> {
        let args: Vec<String> = pgrep
            .args
            .iter()
            .filter(|arg| *arg != ONLY_ASKS_FOR_THE_EXIT)
            .cloned()
            .collect();
        if args.iter().any(|arg| is_filled_in_by_the_shell(arg)) || !self.is_found_by(&args)? {
            return None;
        }
        let has = |letter: char, long: &str| {
            args.iter().any(|arg| {
                let is_short = arg.starts_with('-') && !arg.starts_with("--");
                arg == long || (is_short && arg.contains(letter))
            })
        };
        Some(if has('c', "--count") {
            Printed::ACountAboveZero
        } else if has('a', "--list-full") {
            Printed::Lines(self.line_with_its_command())
        } else if has('l', "--list-name") {
            Printed::Lines(format!("{SOME_ID} {}", self.name))
        } else {
            Printed::Lines(SOME_ID.to_owned())
        })
    }

    fn is_found_by(&self, args: &[String]) -> Option<bool> {
        let selection = selected_by_pgrep(args, self.system, None)?;
        let may_find_it = !selection.leaves_out_ancestors
            && !selection.inverts
            && selection.narrowed_by.is_empty();
        Some(may_find_it && matches(&selection, self.name, &self.command_line))
    }

    fn missed_with_a_bracket(&self, args: &[String]) -> Option<String> {
        let (pattern, flags) = args.split_last()?;
        let first = pattern.chars().next().filter(char::is_ascii_alphanumeric)?;
        let with_a_bracket = format!("[{first}]{}", &pattern[1..]);
        let as_it_would_read = Shell {
            command_line: self.command_line.replacen(pattern, &with_a_bracket, 1),
            ..*self
        };
        let mut bracketed = flags.to_vec();
        bracketed.push(with_a_bracket);
        let is_missed = as_it_would_read.is_found_by(&bracketed) == Some(false);
        is_missed.then(|| pgrep_with(None, &bracketed))
    }
}

fn both(one: Option<Says>, other: Option<Says>, all_must_hold: bool) -> Option<Says> {
    let settles = |says: &Says| says.yes != all_must_hold;
    match (one, other) {
        (Some(one), _) if settles(&one) => Some(one),
        (_, Some(other)) if settles(&other) => Some(other),
        (Some(_), Some(other)) => Some(other),
        _ => None,
    }
}

fn pgrep_with(flag: Option<&str>, args: &[String]) -> String {
    let words: Vec<String> = std::iter::once(PGREP)
        .chain(flag)
        .map(str::to_owned)
        .chain(args.iter().cloned())
        .collect();
    shell_join(&words)
}

impl FindsItself {
    pub fn advice(&self) -> Advice {
        let reason = if self.is_kept_out_only_by_the_word_grep {
            "The shell that runs this loop holds the text it searches the processes for. Only the word grep in that same text keeps the shell out, and `grep -v grep` hides every other process that names grep as well."
        } else {
            "This loop never ends: the shell that runs it holds the text it searches the processes for, so the search always finds that shell."
        };
        let mut instead = format!(
            "Ask with -A, which leaves out the shell that asks and all it runs under: {}",
            pgrep_with(Some("-A"), &self.searched_with)
        );
        if let Some(bracketed) = &self.bracketed {
            instead.push_str("\nWhere pgrep has no -A, use a pattern that misses its own text: ");
            instead.push_str(bracketed);
        }
        Advice {
            reason: reason.to_owned(),
            instead,
        }
    }
}
