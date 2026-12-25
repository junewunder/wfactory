use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::report::shell::{
    Pipeline, Ran, SEARCHES, Scope, Set, Simple, SubmitCommand, assigned_by, git::GitWords,
    pipelines, program_named,
};

use super::bounds::{Bounds, Reason, marks_in, names_github, normal};
use super::reaches::{Program, Reach, Reaches};

const GH: &str = "gh";
const GIT: &str = "git";
const SHELLS: [&str; 4] = ["bash", "sh", "zsh", "dash"];
const CHANGES_WHAT_A_NAME_RUNS: [&str; 3] = ["source", ".", "alias"];
const VARIABLES_THAT_CHANGE_WHAT_RUNS_OR_WHERE_GIT_MAY_GO: [&str; 5] = [
    "PATH",
    lane::GIT_PROTOCOLS_ENV,
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_EXEC_PATH",
];
const PRINTS: [&str; 2] = ["echo", "printf"];
const TAKES_A_SCRIPT_FIRST: [&str; 4] = ["sed", "awk", "gawk", "jq"];
const ONLY_HANDLES_TEXT: [&str; 19] = [
    "awk", "gawk", "sed", "jq", "tr", "cut", "cat", "head", "tail", "wc", "sort", "uniq", "tee",
    "less", "nl", "ls", "test", "[", "[[",
];
const ONLY_STEERS_THE_SHELL: [&str; 26] = [
    "export", "declare", "local", "readonly", "typeset", "unset", "set", "shopt", "cd", "pushd",
    "popd", "pwd", "read", "true", "false", ":", "exit", "return", "for", "done", "case", "esac",
    "fi", "}", "break", "continue",
];
const FINDS: [&str; 3] = ["find", "fd", "fdfind"];
const FIND_RUNS: [&str; 8] = [
    "-exec",
    "-execdir",
    "-ok",
    "-okdir",
    "-x",
    "-X",
    "--exec",
    "--exec-batch",
];
const RUNS_ITS_WORDS_AS_SHELL: [&str; 3] = ["eval", "watch", "ssh"];
const LAUNCHES: [&str; 13] = [
    ENV,
    "timeout",
    "nice",
    "nohup",
    "xargs",
    "sudo",
    "doas",
    "setsid",
    "stdbuf",
    "strace",
    "parallel",
    "systemd-run",
    "caffeinate",
];
const MAY_LOOK_FOR_PROGRAMS_ELSEWHERE: [&str; 4] = ["sudo", "doas", "systemd-run", "parallel"];
const ENV: &str = "env";
const LAUNCHER_FLAGS_WITH_A_VALUE: [&str; 11] = [
    "-I", "-u", "-s", "-d", "-a", "-E", "-C", "-g", "-p", "-S", "-k",
];
const GIT_CAN_GO_TO_AN_ADDRESS: [&str; 14] = [
    "clone",
    "fetch",
    "fetch-pack",
    "pull",
    "ls-remote",
    "remote",
    "submodule",
    "subtree",
    "push",
    "send-pack",
    "archive",
    "request-pull",
    "bisect",
    "rebase",
];
const GIT_READS_THE_FILES_PIPED_TO_IT: &str = "--stdin-paths";
const GIT_READS_A_REMOTE: [&str; 4] = ["fetch", "pull", "fetch-pack", "ls-remote"];
const GIT_REMOTE_CHANGES: [&str; 3] = ["add", "set-url", "update"];
const GH_COMMANDS: [&str; 18] = [
    "api",
    "auth",
    "browse",
    "cache",
    "codespace",
    "extension",
    "gist",
    "issue",
    "label",
    "org",
    "pr",
    "project",
    "release",
    "repo",
    "run",
    "search",
    "status",
    "workflow",
];

struct CodeFlags {
    interpreter: &'static str,
    take_code: &'static [char],
    may_come_before: &'static str,
}

const CODE_FLAGS: [CodeFlags; 4] = [
    CodeFlags {
        interpreter: "perl",
        take_code: &['e', 'E'],
        may_come_before: "acnplsStTuUwWX0123456789",
    },
    CodeFlags {
        interpreter: "ruby",
        take_code: &['e'],
        may_come_before: "aclnpsSUvw0123456789",
    },
    CodeFlags {
        interpreter: "node",
        take_code: &['e'],
        may_come_before: "p",
    },
    CodeFlags {
        interpreter: "python",
        take_code: &['c'],
        may_come_before: "bBdEiIOPqRsSuvx",
    },
];

const CODE_STARTS_A_PROGRAM: [&str; 10] = [
    "subprocess",
    "os.system",
    "os.popen",
    "os.exec",
    "child_process",
    "shell_exec",
    "passthru",
    "system(",
    "exec(",
    "IO.popen",
];
const CODE_OPENS_A_URL: [&str; 11] = [
    "urllib",
    "urlopen",
    "requests.",
    "httpx",
    "aiohttp",
    "http.client",
    "fetch(",
    "http.get(",
    "https.get(",
    "Net::HTTP",
    "file_get_contents(",
];

struct Given<'a> {
    feeds: &'a [String],
    written: &'a str,
    here_string: Option<String>,
}

struct Code {
    argument: String,
    text: String,
}

pub(super) struct ShellText<'a> {
    bounds: &'a Bounds,
    submit: Option<&'a SubmitCommand>,
    directory: Option<PathBuf>,
    scope: Scope,
    holding_an_address: BTreeSet<String>,
    exported: BTreeSet<String>,
    found: BTreeSet<Reason>,
    shell: usize,
    shells_started: usize,
    reaches: Reaches,
}

impl<'a> ShellText<'a> {
    pub(super) fn run_in(
        directory: &Path,
        bounds: &'a Bounds,
        submit: Option<&'a SubmitCommand>,
    ) -> ShellText<'a> {
        ShellText {
            bounds,
            submit,
            directory: Some(directory.to_path_buf()),
            scope: Scope::default(),
            holding_an_address: BTreeSet::new(),
            exported: BTreeSet::new(),
            found: BTreeSet::new(),
            shell: 0,
            shells_started: 0,
            reaches: Reaches::default(),
        }
    }

    pub(super) fn read(mut self, command: &str) -> (Reaches, Option<PathBuf>) {
        let (command, marks) = self.bounds.with_a_mark_after_each_landed(command);
        self.reaches.marks_of_landed = marks;
        self.walk(&pipelines(&command), &command);
        self.reaches.add(Reach {
            by: None,
            shell: self.shell,
            reasons: self.found,
        });
        (self.reaches, self.directory)
    }

    fn walk(&mut self, pipelines: &[Pipeline], written: &str) {
        for pipeline in pipelines {
            if self.submit.is_some_and(|submit| submit.runs(pipeline)) {
                continue;
            }
            let may_act_on_a_variable = pipeline.commands.iter().any(could_act_on_a_variable);
            if may_act_on_a_variable && self.exports_an_address() {
                self.found.insert(Reason::NamesGithub);
            }
            for word in redirected_to(&pipeline.text) {
                self.names(word);
            }
            self.names_what_is_set(pipeline, may_act_on_a_variable);
            for (at, simple) in pipeline.commands.iter().enumerate() {
                let feeds: Vec<String> = pipeline.commands[at + 1..]
                    .iter()
                    .filter(|simple| could_act_on_what_it_is_fed(simple))
                    .filter_map(program_of)
                    .collect();
                let here_string = here_string_of(pipeline, at, written)
                    .and_then(|echoed| self.scope.ran(&echoed)?.args.into_iter().next());
                let given = Given {
                    feeds: &feeds,
                    written,
                    here_string,
                };
                self.scope.enter(simple);
                self.command(simple, &given);
                self.follow(simple);
            }
            if let [only] = pipeline.commands.as_slice() {
                self.move_on(only);
            }
        }
    }

    fn names_what_is_set(&mut self, pipeline: &Pipeline, may_act_on_a_variable: bool) {
        let mut scope = self.scope.clone();
        for simple in &pipeline.commands {
            scope.enter(simple);
            for set in scope.sets(simple) {
                self.reaches.may_run_another_program |= changes_what_runs(&set.name);
                for value in texts_of(&set).filter(|value| !value.is_empty()) {
                    self.names(value);
                    self.names_landed(value);
                    if may_act_on_a_variable {
                        self.names_an_address(value);
                    }
                }
            }
            scope.follow(simple);
        }
    }

    fn follow(&mut self, simple: &Simple) {
        for set in self.scope.sets(simple).into_iter().filter(|set| set.lasts) {
            if set.exported {
                self.exported.insert(set.name.clone());
            }
            let holds = texts_of(&set)
                .any(|value| names_github(value) || uses_any(value, &self.holding_an_address));
            if holds {
                self.holding_an_address.insert(set.name);
            } else if set.value.is_some() && !self.scope.is_in_a_subshell() {
                self.holding_an_address.remove(&set.name);
            }
        }
        self.scope.follow(simple);
    }

    fn walk_apart(&mut self, pipelines: &[Pipeline], written: &str) {
        let directory = self.directory.clone();
        let inside = self.scope.inside();
        let scope = std::mem::replace(&mut self.scope, inside);
        let holding_an_address = self.holding_an_address.clone();
        let exported = self.exported.clone();
        self.walk(pipelines, written);
        self.directory = directory;
        self.scope = scope;
        self.holding_an_address = holding_an_address;
        self.exported = exported;
    }

    fn walk_script(&mut self, script: &str) {
        self.shells_started += 1;
        let around = std::mem::replace(&mut self.shell, self.shells_started);
        self.walk_apart(&pipelines(script), script);
        self.shell = around;
    }

    fn move_on(&mut self, simple: &Simple) {
        let ran = self.scope.ran(simple);
        if let Some(target) = ran.as_ref().and_then(Ran::changes_directory_to) {
            let target = self.with_directory(&self.bounds.with_home(target));
            self.directory = match target.as_str() {
                "-" => None,
                unread if unread.contains(['$', '`']) => None,
                target => self
                    .directory
                    .as_deref()
                    .or(Some(Path::new("")))
                    .map(|from| normal(&from.join(target)))
                    .filter(|to| to.is_absolute()),
            };
        } else if program_of(simple).as_deref() == Some("popd") {
            self.directory = None;
        }
    }

    fn command(&mut self, simple: &Simple, given: &Given<'_>) {
        let around = std::mem::take(&mut self.found);
        self.read_command(simple, given);
        let reasons = std::mem::replace(&mut self.found, around);
        let words = simple.program_and_arguments_after_keywords_and_assignments();
        let program = words.first().copied().unwrap_or_default();
        self.reaches.may_run_another_program |= CHANGES_WHAT_A_NAME_RUNS.contains(&program);
        let by = match program {
            GH => Some(Program::Gh),
            GIT => Some(Program::Git),
            _ => None,
        };
        self.reaches.add(Reach {
            by,
            shell: self.shell,
            reasons,
        });
    }

    fn read_command(&mut self, simple: &Simple, given: &Given<'_>) {
        let Given { feeds, written, .. } = *given;
        self.walk_apart(&simple.substitutions(), written);
        let words = simple.program_and_arguments_after_keywords_and_assignments();
        for word in simple.words_as_data() {
            self.names(word);
        }
        let Some((as_written, rest)) = words.split_first() else {
            return;
        };
        if simple.changes_directory_to().is_none()
            && let Some(directory) = self.directory.clone()
        {
            self.crosses(&directory);
        }
        self.names(as_written);
        let launcher = program_named(as_written);
        let launcher = launcher.as_str();
        if FINDS.contains(&launcher)
            || LAUNCHES.contains(&launcher)
            || RUNS_ITS_WORDS_AS_SHELL.contains(&launcher)
        {
            let launched = self.launches(launcher, rest);
            self.is_given_lines(simple, &launched, given);
            return;
        }
        let Some(Ran {
            program,
            mut args,
            mut paths_named,
            read_from,
            ..
        }) = self.scope.ran(simple)
        else {
            return;
        };
        paths_named.extend(read_from);
        let program = program.as_str();
        for word in words_before_the_program(program, as_written, rest) {
            self.names(word);
            self.names_landed(word);
            self.names_an_address(word);
        }
        let script = args
            .iter()
            .position(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.ends_with('c'))
            .and_then(|flag| args.get(flag + 1))
            .filter(|_| is_shell(program))
            .cloned();
        if let Some(script) = script {
            self.walk_script(&script);
            return;
        }
        if let Some(script) = self.scope.script_of(simple).filter(|_| !is_shell(program)) {
            self.walk_script(&script);
            args.retain(|arg| *arg != script);
            paths_named.retain(|path| *path != script);
        }
        let git = (program == GIT).then(|| GitWords::of(&args));
        let printed = PRINTS.contains(&program);
        let prints_a_script = printed && feeds.iter().any(|program| is_shell(program));
        if !prints_a_script {
            for arg in &args {
                self.names_landed(arg);
                self.reaches
                    .marks_in_words_of_a_command
                    .extend(marks_in(arg).filter(|_| !holds_a_substitution(arg)));
            }
        }
        let inline = code_given_to(simple, program, &args);
        let is_code = |arg: &String| inline.iter().any(|code| code.argument == *arg);
        let texts: Vec<String> = if printed && feeds.is_empty() {
            Vec::new()
        } else if SEARCHES.contains(&program) {
            paths_named
        } else if let Some(git) = &git {
            git.without_text_it_only_handles()
        } else {
            args.iter()
                .cloned()
                .chain(paths_named)
                .filter(|arg| !is_code(arg))
                .collect()
        };
        let script_operand = TAKES_A_SCRIPT_FIRST
            .contains(&program)
            .then(|| args.iter().find(|arg| !arg.starts_with('-')))
            .flatten();
        let may_act_on_text = match &git {
            Some(git) => GIT_CAN_GO_TO_AN_ADDRESS.contains(&git.name),
            None => !only_handles_text(program) || !feeds.is_empty(),
        };
        for text in &texts {
            if script_operand == Some(text) {
                self.names_within(text);
            } else {
                self.names(text);
            }
            if may_act_on_text {
                self.names_an_address(text);
            }
        }
        if program == GH && !args.is_empty() {
            self.found.insert(Reason::RunsGh);
        } else if let Some(git) = &git {
            self.found.extend(reaches_a_remote(git));
        } else if !only_handles_text(program) {
            self.runs_within(&args);
        }
        if prints_a_script {
            self.walk_script(&args.join(" "));
        }
        for code in &inline {
            self.holds_code(&code.text);
        }
        if inline.is_empty() && git.is_none() {
            self.is_given_lines(simple, program, given);
        }
    }

    fn is_given_lines(&mut self, simple: &Simple, program: &str, given: &Given<'_>) {
        let here_document = given
            .written
            .split_once("<<")
            .filter(|_| simple.shape().contains("<<EOF"))
            .map(|(_, after)| after);
        let to_a_shell = is_shell(program) || given.feeds.iter().any(|program| is_shell(program));
        if to_a_shell {
            let lines =
                here_document.map(|after| after.split_once('\n').map_or(after, |(_, lines)| lines));
            for script in lines.into_iter().chain(given.here_string.as_deref()) {
                self.walk_script(script);
            }
        } else if !only_handles_text(program) || !given.feeds.is_empty() {
            for text in here_document
                .into_iter()
                .chain(given.here_string.as_deref())
            {
                self.names_within(text);
                self.names_an_address(text);
                self.runs_within(&words_of_code(text));
            }
        }
    }

    fn holds_code(&mut self, code: &str) {
        self.names_within(code);
        let holds_any = |calls: &[&str]| calls.iter().any(|call| code.contains(call));
        let starts_a_program = holds_any(&CODE_STARTS_A_PROGRAM);
        if starts_a_program || holds_any(&CODE_OPENS_A_URL) {
            self.names_an_address(code);
        }
        if starts_a_program {
            self.runs_within(&words_of_code(code));
        }
    }

    fn launches(&mut self, launcher: &str, words: &[&str]) -> String {
        if RUNS_ITS_WORDS_AS_SHELL.contains(&launcher) {
            self.walk_script(&words.join(" "));
            return launcher.to_owned();
        }
        let launched = if FINDS.contains(&launcher) {
            words
                .iter()
                .position(|word| FIND_RUNS.contains(word))
                .map_or(words.len(), |flag| flag + 1)
        } else {
            launched_at(words)
        };
        let (set_for_it, its_own): (Vec<&str>, Vec<&str>) = words[..launched]
            .iter()
            .partition(|word| LAUNCHES.contains(&launcher) && assigned_by(word).is_some());
        let may_find_another_program = MAY_LOOK_FOR_PROGRAMS_ELSEWHERE.contains(&launcher)
            || launcher == ENV && !its_own.is_empty();
        for word in its_own {
            self.names(word);
        }
        let command: Vec<String> = set_for_it
            .iter()
            .chain(&words[launched..])
            .map(|word| as_one_word(word))
            .collect();
        let command = command.join(" ");
        if may_find_another_program {
            self.walk_script(&command);
        } else {
            self.walk_apart(&pipelines(&command), &command);
        }
        match words.get(launched) {
            Some(program) if launcher != "xargs" => program_named(program),
            _ => launcher.to_owned(),
        }
    }

    fn runs_within(&mut self, words: &[String]) {
        for (at, word) in words.iter().enumerate() {
            let rest = &words[at + 1..];
            match program_named(word).as_str() {
                GH if rest
                    .first()
                    .is_some_and(|next| GH_COMMANDS.contains(&next.as_str())) =>
                {
                    self.found.insert(Reason::RunsGh);
                }
                GIT => self.found.extend(reaches_a_remote(&GitWords::of(rest))),
                _ => {}
            }
        }
    }

    fn names(&mut self, word: &str) {
        self.names_within(word);
        let word = self.with_directory(word);
        let value = word
            .split_once('=')
            .filter(|_| word.starts_with('-'))
            .map(|(_, value)| value);
        for spelled in std::iter::once(word.as_str()).chain(value) {
            if let Some(path) = self.bounds.path_spelled(spelled, self.directory.as_deref()) {
                self.crosses(&path);
            }
        }
    }

    fn names_within(&mut self, text: &str) {
        for path in self.bounds.paths_within(text) {
            self.crosses(&path);
        }
    }

    fn names_landed(&mut self, word: &str) {
        if self.bounds.names_landed(word) && !holds_a_substitution(word) {
            self.found.insert(Reason::NamesLanded);
        }
    }

    fn names_an_address(&mut self, text: &str) {
        if names_github(text) || uses_any(text, &self.holding_an_address) {
            self.found.insert(Reason::NamesGithub);
        }
    }

    fn exports_an_address(&self) -> bool {
        self.holding_an_address
            .iter()
            .any(|name| self.exported.contains(name))
    }

    fn crosses(&mut self, path: &Path) {
        self.found.extend(self.bounds.crossed_by(path));
    }

    fn with_directory(&self, word: &str) -> String {
        match self.directory.as_deref().and_then(Path::to_str) {
            Some(directory) => word.replace("${PWD}", directory).replace("$PWD", directory),
            None => word.to_owned(),
        }
    }
}

fn texts_of(set: &Set) -> impl Iterator<Item = &String> {
    set.value.iter().flatten().chain(&set.written)
}

fn acts_on_what_it_is_fed(git: &GitWords<'_>) -> bool {
    GIT_CAN_GO_TO_AN_ADDRESS.contains(&git.name)
        || git
            .args
            .iter()
            .any(|arg| arg == GIT_READS_THE_FILES_PIPED_TO_IT)
}

fn reaches_a_remote(git: &GitWords<'_>) -> Option<Reason> {
    if GIT_READS_A_REMOTE.contains(&git.name) {
        return Some(Reason::ReachesARemote(git.name.to_owned()));
    }
    let change = git.args.iter().find(|arg| !arg.starts_with('-'))?;
    (git.name == "remote" && GIT_REMOTE_CHANGES.contains(&change.as_str()))
        .then(|| Reason::ReachesARemote(format!("remote {change}")))
}

fn short_flags(arg: &str) -> Option<&str> {
    arg.strip_prefix('-')
        .filter(|flags| !flags.is_empty() && !flags.starts_with('-'))
}

fn here_string_of(pipeline: &Pipeline, at: usize, written: &str) -> Option<Simple> {
    if !pipeline.commands[at].shape().contains("<<<<str>") {
        return None;
    }
    written.match_indices("<<<").find_map(|(start, operator)| {
        let after = &written[start + operator.len()..];
        let from_here = pipelines(&format!("cat <<<{after}")).into_iter().next()?;
        let is_this_one = from_here.commands.len() == pipeline.commands.len() - at
            && from_here
                .text
                .strip_prefix("cat ")
                .is_some_and(|rest| pipeline.text.ends_with(rest));
        let echoed = pipelines(&format!("echo {after}")).into_iter().next()?;
        echoed.commands.into_iter().next().filter(|_| is_this_one)
    })
}

fn code_given_to(simple: &Simple, program: &str, args: &[String]) -> Vec<Code> {
    let version = |rest: &str| rest.chars().all(|c| c.is_ascii_digit() || c == '.');
    let flags = CODE_FLAGS
        .iter()
        .find(|flags| program.strip_prefix(flags.interpreter).is_some_and(version));
    let mut given = Vec::new();
    if let Some(flags) = flags {
        for (at, arg) in args.iter().enumerate() {
            let Some(attached) = short_flags(arg).and_then(|letters| {
                letters
                    .trim_start_matches(|c| flags.may_come_before.contains(c))
                    .strip_prefix(flags.take_code)
            }) else {
                continue;
            };
            if !attached.is_empty() {
                given.push(Code {
                    argument: arg.clone(),
                    text: attached.to_owned(),
                });
            } else if let Some(next) = args.get(at + 1) {
                given.push(Code {
                    argument: next.clone(),
                    text: next.clone(),
                });
            }
        }
    }
    if given.is_empty() {
        given.extend(simple.inline_script().map(|script| Code {
            argument: script.code.clone(),
            text: script.code,
        }));
    }
    given
}

fn uses_any(text: &str, variables: &BTreeSet<String>) -> bool {
    variables.iter().any(|name| {
        [format!("${name}"), format!("${{{name}")]
            .iter()
            .any(|spelled| {
                text.match_indices(spelled.as_str()).any(|(at, _)| {
                    !text[at + spelled.len()..]
                        .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                })
            })
    })
}

fn words_of_code(code: &str) -> Vec<String> {
    code.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn program_of(simple: &Simple) -> Option<String> {
    simple
        .program_and_arguments_after_keywords_and_assignments()
        .first()
        .map(|program| program_named(program))
}

fn words_before_the_program<'a>(
    program: &str,
    as_written: &str,
    rest: &'a [&'a str],
) -> &'a [&'a str] {
    if program_named(as_written) == program {
        return &[];
    }
    let at = rest.iter().rposition(|word| program_named(word) == program);
    &rest[..at.unwrap_or(rest.len())]
}

fn is_shell(program: &str) -> bool {
    SHELLS.contains(&program)
}

fn only_handles_text(program: &str) -> bool {
    PRINTS.contains(&program) || SEARCHES.contains(&program) || ONLY_HANDLES_TEXT.contains(&program)
}

fn could_act_on_what_it_is_fed(simple: &Simple) -> bool {
    let words = simple.program_and_arguments_after_keywords_and_assignments();
    match words.split_first() {
        Some((program, args)) if program_named(program) == GIT => {
            let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
            acts_on_what_it_is_fed(&GitWords::of(&args))
        }
        Some((program, _)) => !only_handles_text(&program_named(program)),
        None => false,
    }
}

fn could_act_on_a_variable(simple: &Simple) -> bool {
    could_act_on_what_it_is_fed(simple)
        && program_of(simple)
            .is_some_and(|program| !ONLY_STEERS_THE_SHELL.contains(&program.as_str()))
}

fn changes_what_runs(variable: &str) -> bool {
    VARIABLES_THAT_CHANGE_WHAT_RUNS_OR_WHERE_GIT_MAY_GO.contains(&variable)
}

fn holds_a_substitution(word: &str) -> bool {
    word.contains("$(") || word.contains('`')
}

fn launched_at(words: &[&str]) -> usize {
    let mut at = 0;
    while let Some(word) = words.get(at) {
        let is_number = word.starts_with(|c: char| c.is_ascii_digit());
        at += if LAUNCHER_FLAGS_WITH_A_VALUE.contains(word) {
            2
        } else if word.starts_with('-') || is_number || assigned_by(word).is_some() {
            1
        } else {
            break;
        };
    }
    at.min(words.len())
}

fn as_one_word(word: &str) -> String {
    let needs_no_quotes = !word.is_empty()
        && !word.contains(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '\'' | '"' | '`' | '\\' | ';' | '&' | '|' | '<' | '>' | '(' | ')' | '#'
                )
        });
    if needs_no_quotes {
        return word.to_owned();
    }
    let escaped = word
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`");
    format!("\"{escaped}\"")
}

fn redirected_to(pipeline: &str) -> impl Iterator<Item = &str> {
    pipeline
        .split_whitespace()
        .filter_map(|word| {
            word.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&')
                .strip_prefix('>')
        })
        .map(|target| {
            target
                .trim_start_matches(['>', '|', '&'])
                .trim_matches(['\'', '"'])
        })
        .filter(|target| !target.is_empty())
}
