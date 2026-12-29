use std::collections::{BTreeMap, BTreeSet};

use globset::GlobBuilder;

use crate::commands::{self, Call, Known, Reading, Where};
use crate::in_ci::AsInCi;
use crate::sources::{Entry, Runner};
use crate::{
    Called, Check, Command, Does, Evidence, Kind, NotACheck, Said, SaidBy, Script, guides, names,
    paths, shell,
};

pub struct Index<'a> {
    entries: &'a [Entry],
    named: BTreeMap<(Runner, &'a str), Vec<usize>>,
    homes: BTreeSet<(Runner, &'a str)>,
}

impl<'a> Index<'a> {
    pub fn of(entries: &'a [Entry]) -> Index<'a> {
        let mut index = Index {
            entries,
            named: BTreeMap::new(),
            homes: BTreeSet::new(),
        };
        for (at, entry) in entries.iter().enumerate() {
            index.homes.insert((entry.runner, &entry.directory));
            for name in std::iter::once(&entry.declared.name).chain(&entry.declared.aliases) {
                index
                    .named
                    .entry((entry.runner, name))
                    .or_default()
                    .push(at);
            }
        }
        index
    }

    pub fn scripts_called(&self, text: &str, directory: Option<&str>) -> Vec<Called> {
        self.scripts_in(&commands::read(&[text.to_owned()], directory, self))
    }

    pub fn scripts_called_by_words(&self, words: &[String]) -> Vec<Called> {
        self.scripts_in(&commands::read_words(words, Some(paths::TOP), self))
    }

    fn scripts_in(&self, reading: &Reading) -> Vec<Called> {
        let mut seen = BTreeSet::new();
        reading
            .calls
            .iter()
            .flat_map(|call| self.called(call))
            .filter(|at| seen.insert(*at))
            .map(|at| &self.entries[at])
            .filter(|entry| !entry.declared.only_called)
            .map(called)
            .collect()
    }

    pub fn entries(&self) -> &'a [Entry] {
        self.entries
    }

    pub fn entry(&self, at: usize) -> &'a Entry {
        &self.entries[at]
    }

    pub fn each_beside<'b>(&self, entry: &'b Entry) -> impl Iterator<Item = (&'b str, Vec<usize>)> {
        entry.declared.calls.iter().map(|name| {
            let found = self.called(&Call {
                runner: entry.runner,
                name: Some(name.clone()),
                at: Where::Here(entry.directory.clone()),
                is_a_dry_run: false,
                may_run_program: false,
            });
            (name.as_str(), found)
        })
    }

    fn beside(&self, entry: &Entry) -> Vec<usize> {
        self.each_beside(entry)
            .flat_map(|(_, found)| found)
            .collect()
    }

    fn defaults(&self, runner: Runner) -> Vec<usize> {
        (0..self.entries.len())
            .filter(|at| {
                let entry = &self.entries[*at];
                entry.runner == runner && entry.declared.is_the_default
            })
            .collect()
    }

    fn all_named(&self, runner: Runner, name: &str) -> Vec<usize> {
        if !name.contains('*') {
            return self.named.get(&(runner, name)).cloned().unwrap_or_default();
        }
        let glob = GlobBuilder::new(&name.replace(':', "/"))
            .literal_separator(true)
            .build();
        let Ok(glob) = glob.map(|glob| glob.compile_matcher()) else {
            return Vec::new();
        };
        self.named
            .iter()
            .filter(|((of, name), _)| *of == runner && glob.is_match(name.replace(':', "/")))
            .flat_map(|(_, entries)| entries.iter().copied())
            .collect()
    }

    fn in_directory(&self, named: Vec<usize>, directory: &str) -> Vec<usize> {
        named
            .into_iter()
            .filter(|at| self.entries[*at].directory == directory)
            .collect()
    }

    pub fn called(&self, call: &Call) -> Vec<usize> {
        let named = match &call.name {
            Some(name) => self.all_named(call.runner, name),
            None => self.defaults(call.runner),
        };
        match &call.at {
            Where::Here(directory) => self.in_directory(named, directory),
            Where::File(file) => named
                .into_iter()
                .filter(|at| self.entries[*at].file == *file)
                .collect(),
            Where::Upward(from) => {
                let stops_at_the_nearest = call.runner != Runner::Cargo;
                for directory in paths::upward(from) {
                    let found = self.in_directory(named.clone(), directory);
                    let is_a_home = self.homes.contains(&(call.runner, directory));
                    if !found.is_empty() || (is_a_home && stops_at_the_nearest) {
                        return found;
                    }
                }
                Vec::new()
            }
            Where::Everywhere => named,
            Where::Package(wanted) => {
                let as_path = wanted.trim_start_matches("./").trim_end_matches('/');
                let is_it = |at: &usize| {
                    let entry = &self.entries[*at];
                    entry.package.as_ref() == Some(wanted) || entry.directory == as_path
                };
                match named.iter().copied().filter(is_it).collect::<Vec<_>>() {
                    found if found.is_empty() && wanted.contains(['*', '.', '[']) => named,
                    found => found,
                }
            }
        }
    }
}

fn called(entry: &Entry) -> Called {
    Called {
        command: entry.declared.command.clone(),
        directory: paths::shown(&entry.directory),
    }
}

impl Known for Index<'_> {
    fn has(&self, call: &Call) -> bool {
        !self.called(call).is_empty()
    }

    fn takes_arguments(&self, call: &Call) -> bool {
        self.called(call)
            .iter()
            .any(|at| self.entries[*at].declared.takes_arguments)
    }
}

struct Judged<'a> {
    entry: &'a Entry,
    reading: Reading,
    commands: Vec<(Vec<String>, Vec<usize>)>,
    calls: Vec<usize>,
    really_run: Vec<usize>,
    called_before_or_after: usize,
}

fn commands_of(
    entry: &Entry,
    reading: &Reading,
    index: &Index<'_>,
) -> Vec<(Vec<String>, Vec<usize>)> {
    let beside = index
        .each_beside(entry)
        .map(|(name, found)| (entry.runner.call_of(name), found));
    let texts = entry.declared.runs.iter();
    let substituted: Vec<String> = texts.flat_map(|text| shell::substituted(text)).collect();
    let substituted = commands::read(&substituted, Some(&entry.directory), index);
    let ran = substituted.ran.iter().chain(&reading.ran).map(|ran| {
        let calls = ran.calls.iter().filter(|call| !call.is_a_dry_run);
        let called = calls.flat_map(|call| index.called(call)).collect();
        (ran.words.clone(), called)
    });
    beside.chain(ran).collect()
}

struct Judge<'a> {
    judged: Vec<Judged<'a>>,
    said_of: &'a [Vec<Said>],
    in_ci: &'a [AsInCi],
}

fn judged<'a>(index: &Index<'a>) -> Vec<Judged<'a>> {
    index
        .entries
        .iter()
        .enumerate()
        .map(|(own, entry)| {
            let reading = commands::read(&entry.declared.runs, Some(&entry.directory), index);
            let mut seen = BTreeSet::from([own]);
            let mut calls: Vec<usize> = index
                .beside(entry)
                .into_iter()
                .filter(|at| seen.insert(*at))
                .collect();
            let called_before_or_after = calls.len();
            calls.extend(
                reading
                    .calls
                    .iter()
                    .flat_map(|call| index.called(call))
                    .filter(|at| seen.insert(*at)),
            );
            let mut really_run = calls[..called_before_or_after].to_vec();
            really_run.extend(
                reading
                    .calls
                    .iter()
                    .filter(|call| !call.is_a_dry_run)
                    .flat_map(|call| index.called(call)),
            );
            Judged {
                entry,
                commands: commands_of(entry, &reading, index),
                reading,
                calls,
                really_run,
                called_before_or_after,
            }
        })
        .collect()
}

pub fn listed_as_checks(index: &Index<'_>) -> Vec<usize> {
    let judge = Judge {
        judged: judged(index),
        said_of: &[],
        in_ci: &[],
    };
    (0..index.entries.len())
        .filter(|at| !index.entries[*at].declared.only_called && judge.act(*at).is_none())
        .collect()
}

pub fn sorted(
    index: &Index<'_>,
    said_of: &[Vec<Said>],
    in_ci: &[AsInCi],
) -> (Vec<Check>, Vec<NotACheck>) {
    let entries = index.entries;
    let judge = Judge {
        judged: judged(index),
        said_of,
        in_ci,
    };
    let mut checks = Vec::new();
    let mut not_checks = Vec::new();
    for (at, entry) in entries.iter().enumerate() {
        if entry.declared.only_called {
            continue;
        }
        let script = judge.script(at);
        match judge.act(at) {
            Some((does, from)) => not_checks.push(NotACheck { script, does, from }),
            None => {
                let (kind, said) = judge.kind(at);
                let from = if entry.runner == Runner::Convention {
                    Some(Evidence {
                        by: SaidBy::Convention,
                        words: vec![paths::file_name(&entry.file).to_owned()],
                    })
                } else {
                    said
                };
                checks.push(Check { script, kind, from });
            }
        }
    }
    (checks, not_checks)
}

impl Judge<'_> {
    fn script(&self, at: usize) -> Script {
        let Judged { entry, calls, .. } = &self.judged[at];
        Script {
            name: entry.declared.name.clone(),
            runs: entry.declared.runs.clone(),
            commands: self.commands(at, &mut BTreeSet::new()),
            command: entry.declared.command.clone(),
            directory: paths::shown(&entry.directory),
            file: entry.file.clone(),
            needs: entry.declared.needs.clone(),
            calls: calls
                .iter()
                .map(|at| self.judged[*at].entry)
                .filter(|entry| !entry.declared.only_called)
                .map(called)
                .collect(),
            advice: guides::advice(&self.said_of[at]),
            guides: self.said_of[at].clone(),
            in_ci: self.in_ci.get(at).cloned().unwrap_or_default(),
        }
    }

    fn commands(&self, at: usize, seen: &mut BTreeSet<usize>) -> Vec<Command> {
        seen.insert(at);
        let mut commands = Vec::new();
        for (words, called_ones) in &self.judged[at].commands {
            let mut calls = Vec::new();
            for at in called_ones {
                let entry = self.judged[*at].entry;
                if !entry.declared.only_called {
                    calls.push(called(entry));
                } else if !seen.contains(at) {
                    commands.extend(self.commands(*at, seen));
                }
            }
            commands.push(Command {
                words: words.clone(),
                calls,
            });
        }
        commands
    }

    fn own_act(&self, at: usize) -> Option<(Does, Evidence)> {
        let Judged {
            entry,
            reading,
            calls,
            ..
        } = &self.judged[at];
        if let Some((does, said)) = reading.acts.first() {
            return Some((
                *does,
                Evidence {
                    by: SaidBy::Tools,
                    words: vec![said.clone()],
                },
            ));
        }
        let is_understood = !reading.ran_unknown && (reading.ran_known || !calls.is_empty());
        if is_understood {
            return None;
        }
        let (does, word) = names::act(&entry.declared.name)?;
        Some((
            does,
            Evidence {
                by: SaidBy::Name,
                words: vec![word],
            },
        ))
    }

    fn act(&self, at: usize) -> Option<(Does, Evidence)> {
        if let Some(own) = self.own_act(at) {
            return Some(own);
        }
        let mut seen = BTreeSet::from([at]);
        let mut to_look_at: Vec<usize> = self.judged[at].really_run.iter().rev().copied().collect();
        while let Some(called) = to_look_at.pop() {
            if !seen.insert(called) {
                continue;
            }
            if let Some((does, from)) = self.own_act(called) {
                let mut words = vec![self.judged[called].entry.declared.command.clone()];
                if from.by == SaidBy::Tools {
                    words.extend(from.words);
                }
                return Some((
                    does,
                    Evidence {
                        by: SaidBy::Calls,
                        words,
                    },
                ));
            }
            to_look_at.extend(self.judged[called].really_run.iter().rev());
        }
        None
    }

    fn kind(&self, at: usize) -> (Kind, Option<Evidence>) {
        self.kind_unless_seen(at, &mut BTreeMap::new())
    }

    fn kind_unless_seen(
        &self,
        at: usize,
        seen: &mut BTreeMap<usize, Kind>,
    ) -> (Kind, Option<Evidence>) {
        let Judged {
            entry,
            reading,
            calls,
            called_before_or_after,
            ..
        } = &self.judged[at];
        if let Some((kind, words)) = names::kind(&entry.declared.name) {
            return (
                kind,
                Some(Evidence {
                    by: SaidBy::Name,
                    words,
                }),
            );
        }
        seen.insert(at, Kind::CannotTell);
        let (around, inside) = calls.split_at(*called_before_or_after);
        let mut said = reading.kinds.clone();
        let decide = if !said.is_empty() || !inside.is_empty() {
            inside
        } else if reading.ran_unknown {
            &[]
        } else {
            around
        };
        for called in decide {
            let kind = match seen.get(called) {
                Some(kind) => *kind,
                None => {
                    let (kind, _) = self.kind_unless_seen(*called, seen);
                    seen.insert(*called, kind);
                    kind
                }
            };
            if kind != Kind::CannotTell {
                said.push((kind, self.judged[*called].entry.declared.command.clone()));
            }
        }
        let by = if reading.kinds.is_empty() {
            SaidBy::Calls
        } else {
            SaidBy::Tools
        };
        match names::the_one_kind(said) {
            None => (Kind::CannotTell, None),
            Some((kind, words)) => (kind, Some(Evidence { by, words })),
        }
    }
}
