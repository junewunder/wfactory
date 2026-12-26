use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde_json::{Value, json};
use wf::guard::{CheckoutsThen, Guard, InThePast};
use wf::hook::{Call, Event, Moment};
use wf::report::BASH_TOOL;
use wf::report::shell::git::{
    GitWords, configures_the_hooks_path, sets_the_hooks_path_for_one_command, skips_the_hooks,
};
use wf::report::shell::{
    Ran, RanIn, UV_TAKES_A_VALUE, everything_ran_in_the_past_through_scripts_the_call_wrote,
    everything_ran_in_the_past_with_folders_as_named, files_written, only_reads,
    texts_written_in_the_past,
};

use super::advice::{Advice, words_of};
use super::fired::Fired;
use crate::past::PastCall;

pub(super) const GIT: &str = "git";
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
const UV: &str = "uv";
const RUN: &str = "run";
const PYTHON: &str = "python";
const PYTHON_FILE: &str = "py";
const RUNS_A_MODULE: [&str; 2] = ["-m", "--module"];
const MERGE: &str = "merge";
const NO_VERIFY: &str = "--no-verify";
const DENO: &str = "deno";
const DENO_TAKES_A_VALUE: [&str; 9] = [
    "--cert",
    "--config",
    "--ext",
    "--import-map",
    "--location",
    "--log-level",
    "--seed",
    "-L",
    "-c",
];
const BUN: &str = "bun";
const BUN_TAKES_A_VALUE: [&str; 14] = [
    "--conditions",
    "--config",
    "--cwd",
    "--define",
    "--env-file",
    "--filter",
    "--import",
    "--loader",
    "--preload",
    "--require",
    "--tsconfig-override",
    "-F",
    "-d",
    "-r",
];
const ENDS_A_TEXT: &str = "__THE_TEXT_ENDS_HERE__";
const MOST_SCRIPTS_IN_A_CALL: usize = 16;
const WRITES_IN_CODE: [&str; 6] = ["write", "'w'", "\"w\"", "'a'", "\"a\"", "replace("];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Act {
    pub program: String,
    pub args: Vec<String>,
}

pub(super) struct Refused {
    pub call: Call,
    acts: Vec<Act>,
    subcommands_that_made_git_ask: Option<&'static [&'static str]>,
    one_is_enough: bool,
    picked_by_the_guard: bool,
    all_ran: Vec<Act>,
    files: Vec<PathBuf>,
}

#[derive(Clone, Default)]
struct Text {
    whole: Option<String>,
    parts: Vec<String>,
}

struct Script {
    file: PathBuf,
    at: Option<Timestamp>,
    text: Text,
}

#[derive(Default)]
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
        with_what_uv_ran(
            everything_ran_in_the_past_with_folders_as_named(line, &event.folder),
            &event.folder,
        )
    })
}

fn command_uv_runs(ran: &Ran) -> Option<Vec<String>> {
    if ran.program != UV {
        return None;
    }
    let mut left = ran.args.iter();
    let mut next_operand = || {
        while let Some(word) = left.next() {
            if UV_TAKES_A_VALUE.contains(&word.as_str()) {
                left.next();
            } else if RUNS_A_MODULE.contains(&word.as_str()) {
                return None;
            } else if !word.starts_with('-') {
                return Some(word);
            }
        }
        None
    };
    next_operand().filter(|word| *word == RUN)?;
    let program = next_operand()?;
    let is_python = Path::new(program)
        .extension()
        .is_some_and(|extension| extension == PYTHON_FILE);
    let python = is_python.then(|| PYTHON.to_owned());
    let command = python.into_iter().chain([program.clone()]);
    Some(command.chain(left.cloned()).collect())
}

fn typed_for_uv(found: &RanIn) -> Option<String> {
    let command = lane::shell_join(&command_uv_runs(&found.ran)?);
    Some(match &found.given_on_its_input {
        Some(text) => format!("{command} <<'{ENDS_A_TEXT}'\n{text}\n{ENDS_A_TEXT}"),
        None => command,
    })
}

fn with_what_uv_ran(ran: Vec<RanIn>, folder: &Path) -> Vec<RanIn> {
    ran.into_iter()
        .flat_map(|found| {
            let run_by_uv = typed_for_uv(&found).map_or_else(Vec::new, |command| {
                let folder = found.folder.as_deref().unwrap_or(folder);
                everything_ran_in_the_past_with_folders_as_named(&command, folder)
            });
            std::iter::once(found).chain(run_by_uv)
        })
        .collect()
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

    pub fn changes_nothing(&self) -> bool {
        CHANGE_NOTHING.contains(&self.program.as_str())
    }

    fn may_be_what_was_stopped(&self) -> bool {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        !self.changes_nothing()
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

    fn leaves_gits_hooks_out(&self, subcommands: &[&str]) -> bool {
        if self.program != GIT {
            return false;
        }
        let words = GitWords::of(&self.args);
        let skips_them = || {
            skips_the_hooks(words.name, words.args)
                || (words.name == MERGE && words.args.iter().any(|arg| arg == NO_VERIFY))
                || sets_the_hooks_path_for_one_command(words.before)
        };
        configures_the_hooks_path(&words) || (subcommands.contains(&words.name) && skips_them())
    }

    fn is_in_the_words(&self, words: &[String]) -> bool {
        let args: Vec<String> = self.args.iter().flat_map(|arg| words_of(arg)).collect();
        after_each(&self.program, words).any(|near| come_in_order(&args, near))
    }
}

fn after_each<'a>(program: &str, words: &'a [String]) -> impl Iterator<Item = &'a [String]> {
    words
        .iter()
        .enumerate()
        .filter(move |(_, word)| word.rsplit('/').next() == Some(program))
        .map(|(at, _)| {
            let rest = words.get(at + 1..).unwrap_or_default();
            rest.get(..WORDS_A_CALL_IN_CODE_SPANS).unwrap_or(rest)
        })
}

fn with_the_call(event: &Event, folder: Option<&Path>, tool: &str, input: Value) -> Event {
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
    pub fn by(
        judge: &Judge<'_>,
        fired: &Fired,
        refused: &PastCall,
        scripts: &ScriptsWritten,
        advice: &Advice,
    ) -> Option<Refused> {
        let (event, call) = refused.asked()?;
        let typed = ran_by(event);
        let ran = if fired.through_a_script {
            scripts.ran_through_them_by(refused)
        } else {
            typed.clone()
        };
        let all_ran: Vec<Act> = ran.iter().map(Act::of).collect();
        let picked: Vec<Act> = ran
            .iter()
            .zip(&all_ran)
            .filter_map(|(found, act)| judge.part_it_stops(act, event, found.folder.as_deref()))
            .collect();
        let edited = event.app.edited_files(call).into_iter();
        let mut files: Vec<PathBuf> = edited.map(|file| event.folder.join(file)).collect();
        if let Some(command) = event.app.shell_command(call) {
            let mut written = files_written(command, &event.folder).named;
            if fired.through_a_script {
                written.extend(typed.iter().flat_map(|found| {
                    let folder = found.folder.as_deref().unwrap_or(&event.folder);
                    let run = scripts.run_by(found, folder, refused.at);
                    run.filter(|code| code.in_shell)
                        .flat_map(|code| files_written(code.text, code.folder).named)
                }));
            }
            files.extend(written.into_iter().filter(|file| {
                let edits = json!({ "file_path": file });
                judge.matches(&with_the_call(event, None, WRITE_TOOL, edits))
            }));
        }
        let picked_by_the_guard = !picked.is_empty();
        let subcommands_that_made_git_ask = fired.subcommands_that_made_git_ask();
        let (acts, one_is_enough) =
            if picked_by_the_guard || subcommands_that_made_git_ask.is_some() {
                (picked, true)
            } else {
                let may_be_it = ran.iter().filter(|found| {
                    let is_typed = typed.iter().any(|typed| Act::of(typed) == Act::of(found));
                    !(fired.through_a_script && is_typed) && !only_starts_another(found)
                });
                named_most(&may_be_it.map(Act::of).collect::<Vec<_>>(), advice)
            };
        Some(Refused {
            call: call.clone(),
            acts,
            subcommands_that_made_git_ask,
            one_is_enough,
            picked_by_the_guard,
            all_ran,
            files,
        })
    }

    pub fn has_the_program(&self, program: &str) -> bool {
        (self.subcommands_that_made_git_ask.is_some() && program == GIT)
            || self.acts.iter().any(|act| act.program == program)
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

    fn is_done_among(&self, ran: &[Act]) -> bool {
        match self.subcommands_that_made_git_ask {
            Some(subcommands) => ran.iter().any(|act| act.leaves_gits_hooks_out(subcommands)),
            None => self.is_all_there(|act| ran.iter().any(|other| act.is_done_by(other))),
        }
    }

    fn is_done_in_the_words(&self, words: &[String]) -> bool {
        match self.subcommands_that_made_git_ask {
            Some(subcommands) => after_each(GIT, words).any(|near| {
                let act = Act {
                    program: GIT.to_owned(),
                    args: near.to_vec(),
                };
                act.leaves_gits_hooks_out(subcommands)
            }),
            None => self.is_all_there(|act| act.is_in_the_words(words)),
        }
    }

    pub fn is_done_without_gits_hooks_by(&self, call: &PastCall) -> bool {
        self.subcommands_that_made_git_ask.is_some()
            && call.asked().is_some_and(|(event, _)| {
                let ran: Vec<Act> = ran_by(event).iter().map(Act::of).collect();
                self.is_done_among(&ran)
            })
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
        self.is_done_among(&ran)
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
                || self.is_done_among(&ran)
                || files_written(code.text, code.folder)
                    .named
                    .iter()
                    .any(|file| self.has_the_file(file));
        }
        let words = words_of(code.text);
        let writes = WRITES_IN_CODE.iter().any(|way| code.text.contains(way));
        self.is_done_in_the_words(&words)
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

fn only_starts_another(found: &RanIn) -> bool {
    command_uv_runs(&found.ran).is_some() || file_run(found).is_some_and(|(_, in_shell)| in_shell)
}

impl Text {
    fn holds(&mut self, whole: &str) {
        *self = Text {
            whole: Some(whole.to_owned()),
            parts: Vec::new(),
        };
    }

    fn gains(&mut self, more: &str) {
        match &mut self.whole {
            Some(whole) if self.parts.is_empty() => {
                if !whole.ends_with('\n') {
                    whole.push('\n');
                }
                whole.push_str(more);
            }
            _ => self.parts.push(more.to_owned()),
        }
    }

    fn is_edited(&mut self, edit: &Value) {
        let (Some(old), Some(new)) = (edit["old_string"].as_str(), edit["new_string"].as_str())
        else {
            return;
        };
        if old.is_empty() {
            return self.holds(new);
        }
        let everywhere = edit["replace_all"] == true;
        let holds_it = |text: &&mut String| text.contains(old);
        let mut texts = self.whole.iter_mut().chain(&mut self.parts);
        match texts.find(holds_it) {
            Some(text) if everywhere => *text = text.replace(old, new),
            Some(text) => *text = text.replacen(old, new, 1),
            None => self.parts.push(new.to_owned()),
        }
    }

    fn all(&self) -> impl Iterator<Item = &String> {
        self.whole.iter().chain(&self.parts)
    }
}

impl ScriptsWritten {
    pub fn by(calls: &[PastCall]) -> ScriptsWritten {
        let mut in_order: Vec<&PastCall> = calls.iter().filter(|call| !call.was_refused).collect();
        in_order.sort_by_key(|call| call.at);
        let mut scripts = ScriptsWritten(Vec::new());
        for call in in_order {
            let Some((event, asked)) = call.asked() else {
                continue;
            };
            if let Some(command) = event.app.shell_command(asked) {
                scripts.written_by_the_shell(command, &event.folder, call.at);
                continue;
            }
            let input = &asked.input;
            for file in event.app.edited_files(asked) {
                let file = event.folder.join(file);
                let mut text = scripts.text_of(&file);
                if let Some(whole) = input["content"].as_str() {
                    text.holds(whole);
                } else {
                    let several = input["edits"].as_array().into_iter().flatten();
                    std::iter::once(input)
                        .chain(several)
                        .for_each(|edit| text.is_edited(edit));
                }
                scripts.keep(file, call.at, text);
            }
        }
        scripts
    }

    fn written_by_the_shell(&mut self, command: &str, folder: &Path, at: Option<Timestamp>) {
        let named = files_written(command, folder).named;
        if named.is_empty() {
            return;
        }
        let known: BTreeMap<PathBuf, _> = texts_written_in_the_past(command, folder)
            .into_iter()
            .map(|written| (written.file.clone(), written))
            .collect();
        for file in named {
            let written = known.get(&file);
            let mut text = match written {
                Some(written) if written.replaces_what_was_there => Text::default(),
                _ => self.text_of(&file),
            };
            match written.and_then(|written| Some((written, written.text.as_ref()?))) {
                Some((written, whole)) if written.replaces_what_was_there => text.holds(whole),
                Some((_, more)) => text.gains(more),
                None => text.parts.push(command.to_owned()),
            }
            self.keep(file, at, text);
        }
    }

    fn keep(&mut self, file: PathBuf, at: Option<Timestamp>, text: Text) {
        self.0.push(Script { file, at, text });
    }

    fn text_of(&self, file: &Path) -> Text {
        let last = self.0.iter().rfind(|script| script.file == file);
        last.map_or_else(Text::default, |script| script.text.clone())
    }

    fn as_they_stood(&self, by: Option<Timestamp>) -> BTreeMap<&Path, &Script> {
        let written = self.0.iter().take_while(|script| script.at <= by);
        written
            .map(|script| (script.file.as_path(), script))
            .collect()
    }

    pub fn ran_through_them_by(&self, call: &PastCall) -> Vec<RanIn> {
        let Some((event, asked)) = call.asked() else {
            return Vec::new();
        };
        let Some(command) = event.app.shell_command(asked) else {
            return Vec::new();
        };
        let mut left = self.as_they_stood(call.at);
        let mut named_in = vec![command.to_owned()];
        named_in.extend(ran_by(event).iter().filter_map(typed_for_uv));
        let mut through = named_in.join("\n");
        let mut taken = 0;
        while let Some(text) = named_in.pop() {
            let words = words_of(&text);
            let is_named = |file: &Path| {
                let name = file.file_name().map(|name| name.to_string_lossy());
                name.is_some_and(|name| {
                    words
                        .iter()
                        .any(|word| word.rsplit('/').next() == Some(&*name))
                })
            };
            let named: Vec<&Path> = left.keys().copied().filter(|file| is_named(file)).collect();
            for file in named {
                let whole = left
                    .remove(file)
                    .and_then(|script| script.text.whole.as_ref());
                if let Some(whole) = whole
                    && taken < MOST_SCRIPTS_IN_A_CALL
                {
                    taken += 1;
                    let into = lane::shell_join(&[file.display().to_string()]);
                    through = format!(
                        "cat > {into} <<'{ENDS_A_TEXT}'\n{}\n{ENDS_A_TEXT}\n{through}",
                        whole.trim_end_matches('\n')
                    );
                    named_in.push(whole.clone());
                }
            }
        }
        with_what_uv_ran(
            everything_ran_in_the_past_through_scripts_the_call_wrote(&through, &event.folder),
            &event.folder,
        )
    }

    fn run_by<'a>(
        &'a self,
        found: &RanIn,
        folder: &'a Path,
        by: Option<Timestamp>,
    ) -> impl Iterator<Item = Code<'a>> {
        let run = file_run(found).and_then(|(file, in_shell)| {
            let file = folder.join(file);
            let is_last = |script: &&Script| script.at <= by && script.file == file;
            let last = self.0.iter().rfind(is_last)?;
            Some((last, in_shell || is_for_a_shell(last)))
        });
        run.into_iter().flat_map(move |(script, in_shell)| {
            let whole = script.text.whole.as_ref();
            script.text.all().map(move |text| Code {
                text,
                in_shell: in_shell && whole.is_some_and(|whole| std::ptr::eq(whole, text)),
                folder,
            })
        })
    }
}

fn is_for_a_shell(script: &Script) -> bool {
    let whole = script.text.whole.as_deref().unwrap_or_default();
    let first = whole.lines().next().unwrap_or_default();
    script
        .file
        .extension()
        .is_some_and(|extension| extension == "sh")
        || (first.starts_with("#!") && first.ends_with("sh"))
}

fn file_given_to_an_interpreter(ran: &Ran) -> Option<&str> {
    let mut left = ran.args.iter().map(String::as_str);
    let take_a_value: &[&str] = match ran.program.as_str() {
        DENO => &DENO_TAKES_A_VALUE,
        BUN => &BUN_TAKES_A_VALUE,
        _ => return left.find(|arg| !arg.starts_with('-')),
    };
    let mut next_operand = || {
        while let Some(word) = left.next() {
            if take_a_value.contains(&word) {
                left.next();
            } else if !word.starts_with('-') {
                return Some(word);
            }
        }
        None
    };
    match next_operand()? {
        RUN => next_operand(),
        file => Some(file),
    }
}

fn file_run(found: &RanIn) -> Option<(&str, bool)> {
    let ran: &Ran = &found.ran;
    let first = || ran.args.iter().find(|arg| !arg.starts_with('-'));
    if let Some((file, _)) = ran.file_given_to_a_shell_and_its_args() {
        Some((file, true))
    } else if READ_A_SCRIPT_IN.contains(&ran.program.as_str()) {
        Some((first()?, true))
    } else if is_an_interpreter(&ran.program) {
        Some((file_given_to_an_interpreter(ran)?, false))
    } else {
        let typed = found.program_as_typed.as_str();
        typed.contains('/').then_some((typed, false))
    }
}
