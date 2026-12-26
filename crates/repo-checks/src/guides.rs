mod blocks;
mod mentions;
mod texts;

use std::collections::BTreeSet;

use self::mentions::{Mention, Programs};
use crate::ci::{Job, What};
use crate::commands;
use crate::covered::RUN_NOTHING_OF_THE_REPOSITORY;
use crate::files::Files;
use crate::judge::Index;
use crate::sources::{Declared, Entry, Runner};
use crate::wrappers::is_assignment;
use crate::{Advice, NotRead, Said, paths, shell, tools};

pub struct Found {
    pub said_of: Vec<Vec<Said>>,
    pub entries: Vec<Entry>,
    pub not_read: Vec<NotRead>,
    pub unlisted_commands: Vec<String>,
}

pub fn read(files: &Files, scripts: &Index<'_>, jobs: &mut [Job]) -> Found {
    let texts = texts::read(files);
    let programs = Programs::seen_in(scripts, jobs, &texts.guides);
    let mut unlisted_commands = Vec::new();
    let mentions: Vec<Named> = texts
        .guides
        .iter()
        .flat_map(|guide| mentions::of(guide, files, &programs))
        .filter_map(|mention| Named::of(mention, scripts, &mut unlisted_commands))
        .collect();
    for step in jobs.iter_mut().flat_map(|job| &mut job.steps) {
        if let What::Command {
            command, directory, ..
        } = &step.what
        {
            let directory = paths::joined(paths::TOP, directory);
            let ran = programs_run(command, directory.as_deref());
            let is_said = |named: &&Named| {
                named.said.advice.is_some() && ran.iter().any(|ran| named.is_just(ran))
            };
            for named in mentions.iter().filter(is_said) {
                add(&mut step.guides, &named.said);
            }
        }
    }
    let mut found = Found {
        said_of: vec![Vec::new(); scripts.entries().len()],
        entries: Vec::new(),
        not_read: texts.not_read,
        unlisted_commands,
    };
    let (called, others): (Vec<_>, Vec<_>) = mentions
        .into_iter()
        .map(|named| (named.scripts(scripts), named))
        .partition(|(scripts, _)| !scripts.is_empty());
    for (scripts, named) in called {
        for at in scripts {
            add(&mut found.said_of[at], &named.said);
        }
    }
    let of_the_script: Vec<Option<Advice>> = found.said_of.iter().map(|it| advice(it)).collect();
    for (_, named) in others {
        let is_told_apart = |at: usize| {
            let both = of_the_script[at].zip(named.said.advice);
            both.is_some_and(|(script, command)| script != command)
        };
        let does_just_that: Vec<usize> = (0..of_the_script.len())
            .filter(|at| !is_told_apart(*at) && named.is_all_of(scripts.entry(*at)))
            .collect();
        for at in &does_just_that {
            add(&mut found.said_of[*at], &named.said);
        }
        if does_just_that.is_empty() {
            found.add_its_own(named, of_the_script.len());
        }
    }
    found
}

pub fn advice(said: &[Said]) -> Option<Advice> {
    let has = |advice| said.iter().any(|said| said.advice == Some(advice));
    [Advice::Discouraged, Advice::Recommended]
        .into_iter()
        .find(|advice| has(*advice))
}

fn add(to: &mut Vec<Said>, said: &Said) {
    if !to.contains(said) {
        to.push(said.clone());
    }
}

fn program(words: &[String]) -> Option<&str> {
    let first = words.iter().find(|word| !is_assignment(word))?;
    Some(paths::file_name(first))
}

fn programs_run(text: &str, directory: Option<&str>) -> Vec<shell::Ran> {
    let mut ran = shell::commands(text, directory);
    ran.retain(|ran| program(&ran.words).is_some_and(|program| !tools::only_sets_up(program)));
    ran
}

fn is_at_or_below(directory: &str, above: &str) -> bool {
    paths::upward(directory).any(|at| at == above)
}

struct Named {
    said: Said,
    directory: String,
    needs: Vec<String>,
    ran: Vec<shell::Ran>,
}

impl Named {
    fn of(mention: Mention, scripts: &Index<'_>, unlisted: &mut Vec<String>) -> Option<Named> {
        let Mention {
            said,
            directory,
            needs,
        } = mention;
        let ran = programs_run(&said.command, Some(&directory));
        let runs_nothing = ran.iter().all(|ran| {
            program(&ran.words)
                .is_some_and(|program| RUN_NOTHING_OF_THE_REPOSITORY.contains(&program))
        });
        let acts = || {
            let text = [said.command.clone()];
            !commands::read(&text, Some(&directory), scripts)
                .acts
                .is_empty()
        };
        if ran.is_empty() || (runs_nothing && !acts()) {
            unlisted.push(said.command);
            return None;
        }
        Some(Named {
            said,
            directory,
            needs,
            ran,
        })
    }

    fn is_just(&self, ran: &shell::Ran) -> bool {
        let [own] = self.ran.as_slice() else {
            return false;
        };
        let is_below = match (&ran.directory, &own.directory) {
            (Some(directory), Some(above)) => is_at_or_below(directory, above),
            _ => false,
        };
        own.words == ran.words && is_below
    }

    fn is_all_of(&self, entry: &Entry) -> bool {
        let ran = programs_run(&entry.declared.runs.join("\n"), Some(&entry.directory));
        entry.declared.calls.is_empty()
            && !entry.declared.only_called
            && matches!(ran.as_slice(), [ran] if self.is_just(ran))
    }

    fn scripts(&self, scripts: &Index<'_>) -> Vec<usize> {
        let [own] = self.ran.as_slice() else {
            return Vec::new();
        };
        let is_the_same_program = |entry: &Entry| {
            let runner = entry.declared.command.split(' ').next();
            program(&own.words) == runner && !entry.declared.only_called
        };
        let called = paths::upward(&self.directory).find_map(|directory| {
            let text = [self.said.command.clone()];
            let reading = commands::read(&text, Some(directory), scripts);
            let has_more = reading.ran.iter().any(|ran| ran.has_more);
            let [call] = reading.calls.as_slice() else {
                return None;
            };
            let mut called = scripts.called(call);
            called.retain(|at| is_the_same_program(scripts.entry(*at)));
            (!has_more && !called.is_empty()).then_some(called)
        });
        called.unwrap_or_else(|| {
            let is_its_command = |entry: &Entry| {
                let command = &entry.declared.command;
                matches!(entry.runner, Runner::Python | Runner::Convention)
                    && matches!(programs_run(command, Some(&entry.directory)).as_slice(), [ran] if self.is_just(ran))
            };
            (0..scripts.entries().len())
                .filter(|at| is_its_command(scripts.entry(*at)))
                .collect()
        })
    }

    fn name(&self) -> String {
        let [own] = self.ran.as_slice() else {
            return String::new();
        };
        let mut words = own.words.iter().skip_while(|word| is_assignment(word));
        let program = words.next().map_or("", |word| paths::stem(word));
        let first = words.find(|word| !word.starts_with(['-', '+']));
        format!("{program} {}", first.map_or("", String::as_str))
    }
}

impl Found {
    fn add_its_own(&mut self, named: Named, declared: usize) {
        let words = |ran: &[shell::Ran]| -> Vec<Vec<String>> {
            ran.iter().map(|ran| ran.words.clone()).collect()
        };
        let same = self.entries.iter().position(|entry| {
            let ran = programs_run(&entry.declared.command, Some(&entry.directory));
            words(&ran) == words(&named.ran) && is_at_or_below(&named.directory, &entry.directory)
        });
        if let Some(same) = same {
            add(&mut self.said_of[declared + same], &named.said);
            return;
        }
        self.entries.push(Entry {
            runner: Runner::Guide,
            file: named.said.file.clone(),
            package: None,
            declared: Declared {
                name: named.name(),
                command: named.said.command.clone(),
                runs: vec![named.said.command.clone()],
                needs: named.needs,
                ..Declared::default()
            },
            directory: named.directory,
        });
        self.said_of.push(vec![named.said]);
    }
}

fn programs_in<'a>(texts: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    texts
        .flat_map(|text| programs_run(text, None))
        .filter_map(|ran| program(&ran.words).map(str::to_owned))
        .collect()
}
