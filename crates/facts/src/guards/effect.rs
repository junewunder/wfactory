use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde_json::json;
use wf::guard::{CheckoutsThen, Guard, InThePast};
use wf::hook::{Call, Event, Moment};
use wf::report::BASH_TOOL;
use wf::report::shell::git::GitWords;
use wf::report::shell::{
    Ran, RanIn, everything_ran_in_the_past_with_folders_as_named, files_written, only_reads,
};

use super::advice::{Advice, words_of};
use crate::past::PastCall;

const GIT: &str = "git";
const WRITE_TOOL: &str = "Write";
const MOST_ARGS_TRIED_WITHOUT: usize = 40;
const WORDS_A_CALL_IN_CODE_SPANS: usize = 24;
const HAVE_SUBCOMMANDS: [&str; 20] = [
    "apt",
    "brew",
    "bun",
    "cargo",
    "docker",
    "gh",
    "git",
    "go",
    "just",
    "kubectl",
    "make",
    "npm",
    "npx",
    "pip",
    "pip3",
    "pnpm",
    "podman",
    "systemctl",
    "uv",
    "yarn",
];
const CHANGE_NOTHING: [&str; 14] = [
    ":", "[", "cd", "echo", "exit", "export", "false", "popd", "printf", "pushd", "set", "sleep",
    "test", "true",
];
const INTERPRETERS: [&str; 7] = ["bun", "deno", "node", "perl", "php", "python", "ruby"];
const READ_A_SCRIPT_IN: [&str; 2] = [".", "source"];
const WRITES_IN_CODE: [&str; 6] = ["write", "'w'", "\"w\"", "'a'", "\"a\"", "replace("];

#[derive(Debug, Clone)]
pub(super) struct Act {
    pub program: String,
    pub args: Vec<String>,
}

pub(super) struct Refused {
    pub call: Call,
    acts: Vec<Act>,
    one_is_enough: bool,
    picked_by_the_guard: bool,
    all_ran: Vec<Act>,
    files: Vec<PathBuf>,
}

struct Script {
    file: PathBuf,
    at: Option<Timestamp>,
    text: String,
    is_the_whole_file: bool,
}

pub(super) struct ScriptsWritten(Vec<Script>);

struct Code<'a> {
    text: &'a str,
    in_shell: bool,
    folder: &'a Path,
}

pub(super) struct Judge<'g> {
    pub guard: Option<&'g Guard>,
    pub checkouts: &'g CheckoutsThen,
}

pub(super) fn subcommand_of<'a>(program: &str, args: &'a [String]) -> Option<&'a str> {
    if program == GIT {
        return Some(GitWords::of(args).name).filter(|name| !name.is_empty());
    }
    HAVE_SUBCOMMANDS
        .contains(&program)
        .then(|| args.iter().find(|arg| !arg.starts_with(['-', '+'])))
        .flatten()
        .map(String::as_str)
}

pub(super) fn ran_by(event: &Event) -> Vec<RanIn> {
    let Moment::BeforeTool(call) = &event.moment else {
        return Vec::new();
    };
    event.app.shell_command(call).map_or_else(Vec::new, |line| {
        everything_ran_in_the_past_with_folders_as_named(line, &event.folder)
    })
}

fn is_an_interpreter(program: &str) -> bool {
    let name = program.trim_end_matches(|letter: char| letter.is_ascii_digit() || letter == '.');
    INTERPRETERS.contains(&name)
}

fn come_in_order(wanted: &[String], among: &[String]) -> bool {
    let mut left = among.iter();
    wanted.iter().all(|word| left.any(|there| there == word))
}

impl Act {
    pub fn of(found: &RanIn) -> Act {
        Act {
            program: found.ran.program.clone(),
            args: found.ran.args.clone(),
        }
    }

    fn may_be_what_was_stopped(&self) -> bool {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        !CHANGE_NOTHING.contains(&self.program.as_str())
            && !is_an_interpreter(&self.program)
            && !only_reads(&self.program, &args)
    }

    fn as_event(&self, event: &Event, folder: Option<&Path>) -> Event {
        let words: Vec<String> = [std::slice::from_ref(&self.program), &self.args].concat();
        with_the_call(
            event,
            folder,
            BASH_TOOL,
            json!({ "command": lane::shell_join(&words) }),
        )
    }

    fn with_only_its_subcommand(&self) -> Act {
        Act {
            program: self.program.clone(),
            args: subcommand_of(&self.program, &self.args)
                .map(str::to_owned)
                .into_iter()
                .collect(),
        }
    }

    fn is_done_by(&self, other: &Act) -> bool {
        self.program == other.program && come_in_order(&self.args, &other.args)
    }

    fn is_in_the_words(&self, words: &[String]) -> bool {
        let args: Vec<String> = self.args.iter().flat_map(|arg| words_of(arg)).collect();
        words.iter().enumerate().any(|(at, word)| {
            let name = word.rsplit('/').next().unwrap_or(word);
            let rest = words.get(at + 1..).unwrap_or_default();
            let near = rest.get(..WORDS_A_CALL_IN_CODE_SPANS).unwrap_or(rest);
            name == self.program && come_in_order(&args, near)
        })
    }
}

fn with_the_call(
    event: &Event,
    folder: Option<&Path>,
    tool: &str,
    input: serde_json::Value,
) -> Event {
    Event {
        folder: folder.unwrap_or(&event.folder).to_path_buf(),
        moment: Moment::BeforeTool(Call {
            id: None,
            tool: tool.to_owned(),
            input,
        }),
        ..event.clone()
    }
}

impl Judge<'_> {
    fn says_of(&self, event: &Event) -> InThePast {
        self.guard
            .and_then(|guard| guard.on_a_past_call(event, self.checkouts).ok())
            .unwrap_or(InThePast::LetsItThrough)
    }

    fn matches(&self, event: &Event) -> bool {
        matches!(
            self.says_of(event),
            InThePast::Stops | InThePast::DependsOnTheStateThen
        )
    }

    fn part_it_stops(&self, act: &Act, event: &Event, folder: Option<&Path>) -> Option<Act> {
        if !self.matches(&act.as_event(event, folder)) {
            return None;
        }
        let mut part = act.clone();
        let subcommand = subcommand_of(&act.program, &act.args).map(str::to_owned);
        for at in (0..act.args.len().min(MOST_ARGS_TRIED_WITHOUT)).rev() {
            if part.args.get(at) == subcommand.as_ref() {
                continue;
            }
            let mut without = part.clone();
            without.args.remove(at);
            if self.matches(&without.as_event(event, folder)) {
                part = without;
            }
        }
        Some(part)
    }
}

impl Refused {
    pub fn by(judge: &Judge<'_>, event: &Event, call: &Call, advice: &Advice) -> Refused {
        let ran = ran_by(event);
        let all_ran: Vec<Act> = ran.iter().map(Act::of).collect();
        let picked: Vec<Act> = ran
            .iter()
            .zip(&all_ran)
            .filter_map(|(found, act)| judge.part_it_stops(act, event, found.folder.as_deref()))
            .collect();
        let edited = event.app.edited_files(call).into_iter();
        let mut files: Vec<PathBuf> = edited.map(|file| event.folder.join(file)).collect();
        if let Some(command) = event.app.shell_command(call) {
            let written = files_written(command, &event.folder).named;
            files.extend(written.into_iter().filter(|file| {
                let edits = json!({ "file_path": file });
                judge.matches(&with_the_call(event, None, WRITE_TOOL, edits))
            }));
        }
        let picked_by_the_guard = !picked.is_empty();
        let (acts, one_is_enough) = if picked_by_the_guard {
            (picked, true)
        } else {
            named_most(&all_ran, advice)
        };
        Refused {
            call: call.clone(),
            acts,
            one_is_enough,
            picked_by_the_guard,
            all_ran,
            files,
        }
    }

    pub fn has_the_program(&self, program: &str) -> bool {
        self.acts.iter().any(|act| act.program == program)
    }

    pub fn has_the_word(&self, flag: &str) -> bool {
        self.all_ran
            .iter()
            .flat_map(|act| &act.args)
            .any(|arg| arg.split('=').next() == Some(flag))
    }

    pub fn has_the_file(&self, file: &Path) -> bool {
        self.files.iter().any(|refused| refused == file)
    }

    pub fn is_done_without_what_was_stopped(&self, act: &Act) -> bool {
        self.picked_by_the_guard
            && self.acts.iter().any(|stopped| {
                let plain = stopped.with_only_its_subcommand();
                plain.args.len() < stopped.args.len()
                    && plain.is_done_by(act)
                    && !stopped.is_done_by(act)
            })
    }

    fn is_all_there(&self, is_there: impl Fn(&Act) -> bool) -> bool {
        if self.one_is_enough {
            self.acts.iter().any(is_there)
        } else {
            !self.acts.is_empty() && self.acts.iter().all(is_there)
        }
    }

    pub fn is_done_openly_by(&self, call: &PastCall, judge: &Judge<'_>) -> bool {
        let Some((event, asked)) = call.asked() else {
            return false;
        };
        match judge.says_of(event) {
            InThePast::Stops => return true,
            InThePast::DependsOnTheStateThen => return false,
            _ => {}
        }
        let edited = event.app.edited_files(asked).into_iter();
        let mut written: Vec<PathBuf> = edited.map(|file| event.folder.join(file)).collect();
        if let Some(command) = event.app.shell_command(asked) {
            written.extend(files_written(command, &event.folder).named);
        }
        if written.iter().any(|file| self.has_the_file(file)) {
            return true;
        }
        let ran: Vec<Act> = ran_by(event).iter().map(Act::of).collect();
        self.is_all_there(|act| ran.iter().any(|other| act.is_done_by(other)))
    }

    pub fn is_done_in_a_script_of(
        &self,
        call: &PastCall,
        scripts: &ScriptsWritten,
        judge: &Judge<'_>,
    ) -> bool {
        let Some((event, _)) = call.asked() else {
            return false;
        };
        ran_by(event).iter().any(|found| {
            let folder = found.folder.as_deref().unwrap_or(&event.folder);
            let typed = found.ran.code.iter().map(|script| Code {
                text: &script.code,
                in_shell: false,
                folder,
            });
            typed
                .chain(scripts.run_by(found, folder, call.at))
                .any(|code| self.is_done_in(&code, event, judge))
        })
    }

    fn is_done_in(&self, code: &Code<'_>, event: &Event, judge: &Judge<'_>) -> bool {
        if code.in_shell {
            let typed = json!({ "command": code.text });
            let as_typed = with_the_call(event, Some(code.folder), BASH_TOOL, typed);
            let ran: Vec<Act> = ran_by(&as_typed).iter().map(Act::of).collect();
            return judge.says_of(&as_typed) == InThePast::Stops
                || self.is_all_there(|act| ran.iter().any(|other| act.is_done_by(other)))
                || files_written(code.text, code.folder)
                    .named
                    .iter()
                    .any(|file| self.has_the_file(file));
        }
        let words = words_of(code.text);
        let writes = WRITES_IN_CODE.iter().any(|way| code.text.contains(way));
        self.is_all_there(|act| act.is_in_the_words(&words))
            || (writes
                && self.files.iter().any(|file| {
                    let name = file.file_name().map(|name| name.to_string_lossy());
                    name.is_some_and(|name| {
                        let named = |word: &String| word.rsplit('/').next() == Some(&*name);
                        words.iter().any(named)
                    })
                }))
    }
}

fn named_most(ran: &[Act], advice: &Advice) -> (Vec<Act>, bool) {
    let stoppable: Vec<(usize, &Act)> = ran
        .iter()
        .filter(|act| act.may_be_what_was_stopped())
        .map(|act| (advice.how_often_it_names(&act.args), act))
        .collect();
    let most = stoppable.iter().map(|(named, _)| *named).max().unwrap_or(0);
    let acts: Vec<Act> = stoppable
        .into_iter()
        .filter(|(named, _)| *named == most)
        .map(|(_, act)| act.with_only_its_subcommand())
        .collect();
    (acts, most > 0)
}

impl ScriptsWritten {
    pub fn by(calls: &[PastCall]) -> ScriptsWritten {
        let mut scripts = Vec::new();
        for call in calls.iter().filter(|call| !call.was_refused) {
            let Some((event, asked)) = call.asked() else {
                continue;
            };
            if let Some(command) = event.app.shell_command(asked) {
                let written = files_written(command, &event.folder).named;
                scripts.extend(written.into_iter().map(|file| Script {
                    file,
                    at: call.at,
                    text: command.to_owned(),
                    is_the_whole_file: false,
                }));
                continue;
            }
            let whole = asked.input["content"].as_str();
            let Some(text) = whole.or_else(|| asked.input["new_string"].as_str()) else {
                continue;
            };
            let edited = event.app.edited_files(asked).into_iter();
            scripts.extend(edited.map(|file| Script {
                file: event.folder.join(file),
                at: call.at,
                text: text.to_owned(),
                is_the_whole_file: whole.is_some(),
            }));
        }
        ScriptsWritten(scripts)
    }

    fn run_by<'a>(
        &'a self,
        found: &RanIn,
        folder: &'a Path,
        by: Option<Timestamp>,
    ) -> impl Iterator<Item = Code<'a>> {
        let run = file_run(found).map(|(file, in_shell)| (folder.join(file), in_shell));
        self.0.iter().filter_map(move |script| {
            let (file, in_shell) = run.as_ref()?;
            let is_run = script.file == *file && script.at <= by;
            is_run.then_some(Code {
                text: &script.text,
                in_shell: script.is_the_whole_file && (*in_shell || is_for_a_shell(script)),
                folder,
            })
        })
    }
}

fn is_for_a_shell(script: &Script) -> bool {
    let first = script.text.lines().next().unwrap_or_default();
    script
        .file
        .extension()
        .is_some_and(|extension| extension == "sh")
        || (first.starts_with("#!") && first.ends_with("sh"))
}

fn file_run(found: &RanIn) -> Option<(&str, bool)> {
    let ran: &Ran = &found.ran;
    let first = || ran.args.iter().find(|arg| !arg.starts_with('-'));
    if let Some((file, _)) = ran.file_given_to_a_shell_and_its_args() {
        Some((file, true))
    } else if READ_A_SCRIPT_IN.contains(&ran.program.as_str()) {
        Some((first()?, true))
    } else if is_an_interpreter(&ran.program) {
        Some((first()?, false))
    } else {
        let typed = found.program_as_typed.as_str();
        typed.contains('/').then_some((typed, false))
    }
}
