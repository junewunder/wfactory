use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use super::fix::OwnCommand;
use super::program::{self, Needed, needed_by, set_variable};
use super::{Finding, Here, Stands};
use crate::factory::{Factory, harness_file};
use crate::script_tools::{ScriptTools, StartedBy};

const LONGEST_FIRST_LINE: u64 = 1024;
const COMPILED: [&[u8]; 4] = [
    b"\x7fELF",
    b"\xcf\xfa\xed\xfe",
    b"\xce\xfa\xed\xfe",
    b"\xca\xfe\xba\xbe",
];

pub(super) struct Programs;

impl Finding for Programs {
    fn about(&self) -> &'static str {
        "programs"
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        let factory = here.factory;
        let Some(top) = &here.top else {
            return vec![Stands::unknown(
                "checks, jobs and tools run at the top of a checkout, and this folder is in none",
            )];
        };
        let passed = factory.passed_env();
        let path = match &here.runner {
            Ok(runner) => runner.path_for_a_job(&passed).path,
            Err(_) => passed.get(os::PATH).cloned(),
        }
        .or_else(|| here.path.clone());
        let mut needed: BTreeMap<Needed, Vec<String>> = BTreeMap::new();
        let mut not_told: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (who, command) in commands_of(factory) {
            let found = needed_by(command, path.as_deref());
            name_each(found, &who, &mut needed, &mut not_told);
        }
        let scripts = factory.script_tools_in(top, &os::RunsWithInput::default());
        for script in &scripts.scripts {
            let who = format!("the tool {}", script.name);
            let script = match &script.started_by {
                StartedBy::Script(script) => script,
                StartedBy::Command(command) => {
                    let found = needed_by(&command.words(), here.path.as_deref());
                    name_each(found, &who, &mut needed, &mut not_told);
                    continue;
                }
            };
            match runs(script) {
                Ok(RunBy::Itself) => {}
                Ok(RunBy::Interpreter(program)) => {
                    let program = Needed::on(&program, here.path.as_deref());
                    name_once(needed.entry(program).or_default(), &who);
                }
                Err(why) => name_once(not_told.entry(why).or_default(), &who),
            }
        }
        let names: BTreeSet<&str> = needed
            .keys()
            .map(|needed| needed.program.as_str())
            .collect();
        let count = names.len();
        let mut seen: Vec<Stands> = needed
            .into_iter()
            .filter_map(|(program, who)| {
                program.why_it_does_not_run(
                    here.os(),
                    here.path.as_deref(),
                    top,
                    &who.join(" and "),
                )
            })
            .chain(not_told.into_iter().map(|(why, who)| {
                Stands::unknown(format!(
                    "not every program that {} needs is known: {why}",
                    who.join(" and ")
                ))
            }))
            .chain(left_out(here, &scripts))
            .collect();
        if factory.refused_file().is_err() {
            seen.push(Stands::unknown(format!(
                "the checks, jobs and tools of {} are not known while it cannot be used",
                harness_file::FILE
            )));
        }
        if factory.held_back().is_some() {
            seen.push(Stands::unknown(format!(
                "the programs that the checks, jobs and tools of {} start are not looked for while it is held back",
                harness_file::FILE
            )));
        }
        if seen.is_empty() {
            seen.push(Stands::working(match count {
                0 => String::from("no check, job or tool needs another program"),
                _ => format!("of {count} that the checks, jobs and tools start, none is missing"),
            }));
        }
        seen
    }
}

fn commands_of(factory: &Factory) -> Vec<(String, &[String])> {
    let jobs = factory
        .owner_jobs
        .iter()
        .map(|run| (format!("the job {}", run.name), run.command.as_slice()));
    let checks = factory.owner_checks.iter().flat_map(|check| {
        let fix = check.fix().map(|fix| {
            (
                format!("the fix {}", fix.run.name),
                fix.run.command.as_slice(),
            )
        });
        std::iter::once((
            format!("the check {}", check.run.name),
            check.run.command.as_slice(),
        ))
        .chain(fix)
    });
    let servers = factory.dev_servers.iter().map(|server| {
        (
            format!("the dev server {}", server.name()),
            server.command(),
        )
    });
    let of_landing = factory
        .scopes
        .iter()
        .flat_map(lane::Scope::checks)
        .chain(factory.stack_lander.iter().map(|(gate, _)| gate))
        .chain(&factory.stack_lander_quick_check)
        .chain(&factory.stack_lander_same_check)
        .chain(&factory.stack_lander_settles_with)
        .chain(&factory.stack_lander_checks_reused_with)
        .chain(
            factory
                .stack_lander_named_tests
                .iter()
                .map(|tests| &tests.run),
        )
        .map(|check| {
            (
                format!("the check {}", check.name),
                check.command.as_slice(),
            )
        });
    let mut all: Vec<(String, &[String])> = jobs
        .chain(checks)
        .chain(servers)
        .chain(of_landing)
        .collect();
    all.sort();
    all.dedup();
    all
}

fn left_out(here: &Here<'_>, scripts: &ScriptTools) -> Vec<Stands> {
    scripts
        .left_out
        .iter()
        .map(|left_out| {
            Stands::mended_by_hand(
                format!("a script tool is left out, {left_out}"),
                format!(
                    "mend that, and {} runs the tool's example",
                    here.own(OwnCommand::TryTheScriptTools)
                ),
            )
        })
        .collect()
}

fn name_each(
    found: program::Programs,
    who: &str,
    needed: &mut BTreeMap<Needed, Vec<String>>,
    not_told: &mut BTreeMap<String, Vec<String>>,
) {
    for program in found.needed {
        name_once(needed.entry(program).or_default(), who);
    }
    for why in found.not_told {
        name_once(not_told.entry(why).or_default(), who);
    }
}

fn name_once(names: &mut Vec<String>, who: &str) {
    if !names.iter().any(|name| name == who) {
        names.push(who.to_owned());
    }
}

enum RunBy {
    Itself,
    Interpreter(String),
}

fn runs(script: &Path) -> Result<RunBy, String> {
    let at = script.display();
    let mut line = Vec::new();
    std::fs::File::open(script)
        .and_then(|file| BufReader::new(file.take(LONGEST_FIRST_LINE)).read_until(b'\n', &mut line))
        .map_err(|error| format!("{at} cannot be read: {error}"))?;
    if COMPILED.iter().any(|start| line.starts_with(start)) {
        return Ok(RunBy::Itself);
    }
    let names_none = || format!("{at} names no interpreter in its first line, such as #!/bin/sh");
    let line = line.strip_prefix(b"#!").ok_or_else(names_none)?;
    let line = std::str::from_utf8(line)
        .map_err(|error| format!("the first line of {at} is not text: {error}"))?;
    let mut words = line.split_ascii_whitespace();
    let interpreter = words.next().ok_or_else(names_none)?;
    if !interpreter.ends_with("/env") {
        return Ok(RunBy::Interpreter(interpreter.to_owned()));
    }
    for word in words {
        match set_variable(word) {
            _ if word == "-S" => {}
            Some((os::PATH, _)) => return Err(format!("the first line of {at} sets PATH")),
            Some(_) => {}
            None if word.starts_with('-') => {
                return Err(format!(
                    "the first line of {at} gives env {word}, and what it starts then is not read"
                ));
            }
            None => return Ok(RunBy::Interpreter(word.to_owned())),
        }
    }
    Err(names_none())
}
