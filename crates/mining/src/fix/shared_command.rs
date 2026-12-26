use std::collections::{BTreeMap, BTreeSet};

use wf::report::shell::git::GitWords;

use crate::call_failures::commands_that_failed;
use crate::calls::{Call, Session};

const GIT: &str = "git";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedCommand {
    pub program: String,
    pub args_in_order: Vec<String>,
    public: BTreeSet<String>,
    first_args: Vec<String>,
}

#[derive(Default)]
struct Ran {
    sessions: BTreeSet<Session>,
    args: Vec<Vec<String>>,
}

impl SharedCommand {
    pub fn of_failed(failed: &[&Call], public: &[String]) -> Option<SharedCommand> {
        let sessions: BTreeSet<Session> = failed.iter().map(|call| call.session).collect();
        let mut by_program: BTreeMap<String, Ran> = BTreeMap::new();
        for call in failed {
            for (program, args) in commands_that_failed(&call.logged.input) {
                let ran = by_program.entry(program).or_default();
                ran.sessions.insert(call.session);
                ran.args.push(args);
            }
        }
        let (program, ran) = by_program
            .into_iter()
            .filter(|(_, ran)| 2 * ran.sessions.len() > sessions.len())
            .max_by_key(|(_, ran)| ran.sessions.len())?;
        let public: BTreeSet<String> = public
            .iter()
            .flat_map(|text| words(text))
            .map(String::from)
            .collect();
        let mut first_args = first_of_all(&program, &ran.args);
        let public_ones = first_args
            .iter()
            .take_while(|arg| public.contains(*arg))
            .count();
        first_args.truncate(public_ones);
        Some(SharedCommand {
            args_in_order: held_in_order_by_all(&ran.args),
            program,
            public,
            first_args,
        })
    }

    pub fn may_show(&self, word: &str) -> bool {
        self.public.contains(word)
    }

    pub fn words_if_public(&self) -> Option<String> {
        std::iter::once(&self.program)
            .chain(&self.args_in_order)
            .all(|word| self.may_show(word))
            .then(|| joined(&self.program, &self.args_in_order))
    }

    pub fn first_words(&self) -> Option<String> {
        self.may_show(&self.program)
            .then(|| joined(&self.program, &self.first_args))
    }
}

pub fn words(shown: &str) -> impl Iterator<Item = &str> {
    shown
        .split(|letter: char| letter.is_whitespace() || letter == ';')
        .filter(|word| !word.is_empty())
}

fn joined(program: &str, args: &[String]) -> String {
    std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

fn held_in_order_by_all(every: &[Vec<String>]) -> Vec<String> {
    let Some((first, others)) = every.split_first() else {
        return Vec::new();
    };
    let in_all: Vec<String> = first
        .iter()
        .filter(|arg| others.iter().all(|args| args.contains(arg)))
        .cloned()
        .collect();
    others
        .iter()
        .fold(in_all, |held, args| longest_in_order(&held, args))
}

fn longest_in_order(one: &[String], other: &[String]) -> Vec<String> {
    let mut longest = vec![Vec::new(); other.len() + 1];
    for word in one {
        let mut before_this_word = Vec::new();
        for (at, given) in other.iter().enumerate() {
            let with_neither = std::mem::replace(&mut before_this_word, longest[at + 1].clone());
            if word == given {
                longest[at + 1] = with_neither;
                longest[at + 1].push(word.clone());
            } else if longest[at].len() > longest[at + 1].len() {
                longest[at + 1] = longest[at].clone();
            }
        }
    }
    longest.pop().unwrap_or_default()
}

fn first_of_all(program: &str, every: &[Vec<String>]) -> Vec<String> {
    let after_options_of_git = |args: &Vec<String>| {
        let before = if program == GIT {
            GitWords::of(args).before.len()
        } else {
            0
        };
        args[before..].to_vec()
    };
    let mut every = every.iter().map(after_options_of_git);
    let first = every.next().unwrap_or_default();
    every.fold(first, |shared, args| {
        shared
            .into_iter()
            .zip(args)
            .take_while(|(one, other)| one == other)
            .map(|(one, _)| one)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::{first_of_all, held_in_order_by_all};

    fn args(every: &[&str]) -> Vec<Vec<String>> {
        every
            .iter()
            .map(|args| args.split(' ').map(String::from).collect())
            .collect()
    }

    #[test]
    fn only_the_arguments_every_call_gave_in_the_same_order_are_shared() {
        let every = args(&[
            "push -q --force origin",
            "push --force -q",
            "push x --force",
        ]);
        assert_eq!(held_in_order_by_all(&every), ["push", "--force"]);
        let more = args(&["a b c d", "c a b x d", "a y b d c"]);
        assert_eq!(held_in_order_by_all(&more), ["a", "b", "d"]);
        assert_eq!(first_of_all("git", &every), ["push"]);
    }

    #[test]
    fn the_first_arguments_of_git_come_after_the_folder_it_runs_in() {
        let every = args(&["-C a stash pop", "stash pop --index"]);
        assert_eq!(first_of_all("git", &every), ["stash", "pop"]);
        assert_eq!(first_of_all("gti", &every), [""; 0]);
    }
}
