use std::path::{Path, PathBuf};

use harness_file::{GuardAnswer, HarnessFile, Instead, Mistake};
use serde::Serialize;

use super::Factory;
use crate::guard::{
    ALLOWS_ITSELF, Advice, Answer, CommandLine, Example, Examples, Guard, Pattern, reaches_into_wf,
};
use crate::own_harness::is_the_same_name;
use crate::script_tools::LeftOut;

pub type GivesGuides = fn(Factory) -> Factory;

const COMMAND_OF_THE_GUIDES: &str = "guides";

#[derive(Debug, Clone, Default)]
pub(super) struct GuardsOfAFile {
    file: PathBuf,
    guards: Vec<harness_file::Guard>,
    pub(super) mistakes: Vec<Mistake>,
    switches_guides_on: Option<usize>,
}

#[derive(Default)]
pub(super) struct FromFiles {
    guards: Vec<InAFile>,
    left_out: Vec<LeftOut>,
}

struct InAFile {
    file: PathBuf,
    line: usize,
    guard: Guard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct WrongInAFile {
    pub(crate) place: String,
    pub(crate) why: String,
}

impl WrongInAFile {
    pub(crate) fn line(&self) -> String {
        format!("{}: {}\n", self.place, self.why)
    }
}

impl From<&LeftOut> for WrongInAFile {
    fn from(left: &LeftOut) -> WrongInAFile {
        WrongInAFile {
            place: left.place(),
            why: left.why.clone(),
        }
    }
}

impl GuardsOfAFile {
    pub(super) fn of(file: &Path, read: &HarnessFile) -> GuardsOfAFile {
        GuardsOfAFile {
            file: file.to_owned(),
            guards: read.guards.clone(),
            mistakes: read.guard_mistakes.clone(),
            switches_guides_on: read.guides_switched_on_line,
        }
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.guards.iter().map(|guard| guard.name.as_str())
    }

    fn left_out(&self, line: usize, why: String) -> LeftOut {
        LeftOut {
            tool: None,
            file: self.file.clone(),
            line: Some(line),
            why,
        }
    }
}

fn ending_a_sentence(text: &str) -> String {
    let ends = text.ends_with(|last: char| !last.is_alphanumeric());
    if ends {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

fn declared(guard: &harness_file::Guard) -> Guard {
    let commands = guard.commands.iter().map(|command| CommandLine {
        program: command.program.clone(),
        arguments_in_order: command.arguments.clone(),
    });
    let each = |examples: &[String]| examples.iter().map(|it| Example::runs(it)).collect();
    Guard {
        name: guard.name.clone(),
        stops: Pattern::Runs(commands.collect()),
        answer: match guard.answer {
            GuardAnswer::Refuse => Answer::Refuse,
            GuardAnswer::Warn => Answer::Warn,
        },
        advice: Advice {
            reason: ending_a_sentence(&guard.reason),
            instead: match &guard.instead {
                Instead::Text(text) => ending_a_sentence(text),
                Instead::Check(name) => {
                    format!("Run the check {name} instead, with the tool run_check.")
                }
                Instead::Job(name) => {
                    format!("Start the job {name} instead, with the tool start_job.")
                }
            },
        },
        examples: Examples {
            stopped: each(&guard.stops),
            let_through: each(&guard.lets_through),
        },
        looks_again: None,
        follows_commands: None,
        after_the_call: None,
        at_git: None,
    }
}

impl InAFile {
    fn decided_otherwise(&self) -> impl Iterator<Item = WrongInAFile> {
        let Examples {
            stopped,
            let_through,
        } = &self.guard.examples;
        let stopped = stopped.iter().map(|example| (example, true));
        let let_through = let_through.iter().map(|example| (example, false));
        stopped
            .chain(let_through)
            .filter_map(|(example, is_stopped)| {
                let does = match self.guard.matches_example(example) {
                    Ok(matched) if matched == is_stopped => return None,
                    Ok(true) => "it answers this command, which lets_through lists",
                    Ok(false) => "it lets this command through, which stops lists",
                    Err(_) => "it fails on this command",
                };
                let Example::Runs(command) = example else {
                    return None;
                };
                Some(WrongInAFile {
                    place: format!("{}:{}", self.file.display(), self.line),
                    why: format!(
                        "guard {}: {does}: {command:?}; correct its commands or the example",
                        self.guard.name
                    ),
                })
            })
    }
}

impl Factory {
    pub(super) fn with_the_guards_and_guides_of_its_files(mut self) -> Factory {
        let files: Vec<GuardsOfAFile> = self.guards_in_files().cloned().collect();
        for of_a_file in files {
            let mistakes = of_a_file.mistakes.iter().map(|mistake| {
                let why = format!("{}: {}; {}", mistake.key, mistake.wrong, mistake.fix);
                of_a_file.left_out(mistake.line, why)
            });
            self.from_files.left_out.extend(mistakes);
            for guard in &of_a_file.guards {
                self = self.with_the_guard(&of_a_file, guard);
            }
            if let Some(line) = of_a_file.switches_guides_on {
                self = self.with_guides_switched_on(&of_a_file, line);
            }
        }
        self
    }

    fn with_the_guard(mut self, of_a_file: &GuardsOfAFile, guard: &harness_file::Guard) -> Factory {
        let of_wf = [
            String::from(ALLOWS_ITSELF),
            reaches_into_wf::guard().name.clone(),
        ];
        let known = self.guards.all().iter().map(|known| &known.guard.name);
        let is_taken = known
            .chain(&of_wf)
            .any(|known| is_the_same_name(known, &guard.name));
        if is_taken {
            let why = format!(
                "guard {}: another guard of this harness has this name; rename this one",
                guard.name
            );
            let left_out = of_a_file.left_out(guard.line, why);
            self.from_files.left_out.push(left_out);
            return self;
        }
        let declared = declared(guard);
        self.from_files.guards.push(InAFile {
            file: of_a_file.file.clone(),
            line: guard.line,
            guard: declared.clone(),
        });
        self.add_guard(declared)
    }

    fn with_guides_switched_on(mut self, of_a_file: &GuardsOfAFile, line: usize) -> Factory {
        if self.gives_guides_already() {
            return self;
        }
        if let Some(gives_guides) = self.gives_guides {
            return gives_guides(self);
        }
        let why = format!(
            "guides: {} is built without the library that gives guides; call guides::register in its code, or take the line out",
            self.name
        );
        let left_out = of_a_file.left_out(line, why);
        self.from_files.left_out.push(left_out);
        self
    }

    pub(super) fn gives_guides_already(&self) -> bool {
        let mut commands = self.commands.iter();
        commands.any(|own| own.command.get_name() == COMMAND_OF_THE_GUIDES)
    }

    pub(super) fn left_out_of_its_files(&self) -> &[LeftOut] {
        &self.from_files.left_out
    }

    pub(super) fn wrong_in_its_files(&self) -> Vec<WrongInAFile> {
        let left_out = self.from_files.left_out.iter().map(WrongInAFile::from);
        let guards = self.from_files.guards.iter();
        left_out
            .chain(guards.flat_map(InAFile::decided_otherwise))
            .collect()
    }
}
