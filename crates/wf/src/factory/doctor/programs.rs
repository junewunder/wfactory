use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use super::fix::OwnCommand;
use super::program::{Needed, needed_by};
use super::{Finding, Here, Stands};
use crate::factory::{Factory, harness_file};
use crate::script_tools::ScriptTools;

const LONGEST_FIRST_LINE: u64 = 1024;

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
        for (who, command) in commands_of(factory) {
            for program in needed_by(command, path.as_deref()) {
                needed.entry(program).or_default().push(who.clone());
            }
        }
        let scripts = factory.script_tools_in(top, &os::RunsWithInput::default());
        for script in &scripts.scripts {
            if let Some(program) = interpreter_of(&script.script) {
                needed
                    .entry(Needed::on(&program, here.path.as_deref()))
                    .or_default()
                    .push(format!("the tool {}", script.name));
            }
        }
        let count = needed.len();
        let mut seen: Vec<Stands> = needed
            .into_iter()
            .filter_map(|(program, who)| program.why_it_does_not_run(here, top, &who.join(" and ")))
            .chain(left_out(here, &scripts))
            .collect();
        if factory.refused_file().is_err() {
            seen.push(Stands::unknown(format!(
                "the checks and jobs of {} are not known while it cannot be used",
                harness_file::FILE
            )));
        }
        if seen.is_empty() {
            seen.push(Stands::working(match count {
                0 => String::from("no check, job or tool starts a program"),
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

fn interpreter_of(script: &Path) -> Option<String> {
    let file = std::fs::File::open(script).ok()?;
    let mut line = Vec::new();
    BufReader::new(file.take(LONGEST_FIRST_LINE))
        .read_until(b'\n', &mut line)
        .ok()?;
    let line = String::from_utf8(line).ok()?;
    let mut words = line.strip_prefix("#!")?.split_ascii_whitespace();
    let interpreter = words.next()?;
    if !interpreter.ends_with("/env") {
        return Some(interpreter.to_owned());
    }
    words
        .find(|word| !word.starts_with('-') && !word.contains('='))
        .map(str::to_owned)
}
