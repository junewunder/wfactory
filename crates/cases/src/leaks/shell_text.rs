use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::report::shell::{
    Pipeline, Ran, Simple, SubmitCommand, Variables, everything_ran, pipelines,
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
const SETS_EVERY_VARIABLE_IT_NAMES: [&str; 2] = ["read", "unset"];
const SETS_THE_FIRST_VARIABLE_IT_NAMES: &str = "for";
const PRINTS: [&str; 2] = ["echo", "printf"];
const SEARCHES: [&str; 6] = ["grep", "egrep", "fgrep", "zgrep", "rg", "ag"];
const TAKES_A_SCRIPT_FIRST: [&str; 4] = ["sed", "awk", "gawk", "jq"];
const ONLY_HANDLES_TEXT: [&str; 19] = [
    "awk", "gawk", "sed", "jq", "tr", "cut", "cat", "head", "tail", "wc", "sort", "uniq", "tee",
    "less", "nl", "ls", "test", "[", "[[",
];
const DECLARES: [&str; 5] = ["export", "declare", "local", "readonly", "typeset"];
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
const GIT_FLAGS_WITH_A_VALUE: [&str; 6] = [
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
];
const GIT_TAKES_A_MESSAGE: [&str; 5] = ["commit", "tag", "notes", "stash", "merge"];
const GIT_SEARCHES_HISTORY: [&str; 7] = [
    "log",
    "show",
    "diff",
    "shortlog",
    "rev-list",
    "reflog",
    "whatchanged",
];
const GIT_GREP: &str = "grep";
const GIT_GREP_FLAGS_WITH_A_VALUE: [&str; 7] = [
    "-A",
    "-B",
    "-C",
    "-m",
    "--max-count",
    "--max-depth",
    "--threads",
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
    assigned: Vec<Pipeline>,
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
            assigned: Vec::new(),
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
            for (name, value) in assigned_in(pipeline) {
                self.reaches.may_run_another_program |= changes_what_runs(&name);
                if value.is_empty() {
                    continue;
                }
                self.names(&value);
                self.names_landed(&value);
                if may_act_on_a_variable {
                    self.names_an_address(&value);
                }
            }
            for (at, simple) in pipeline.commands.iter().enumerate() {
                let feeds: Vec<String> = pipeline.commands[at + 1..]
                    .iter()
                    .filter(|simple| could_act_on_what_it_is_fed(simple))
                    .filter_map(program_of)
                    .collect();
                let here_string = here_string_of(pipeline, at, written).and_then(|echoed| {
                    self.walk_apart(&echoed.substitutions(), written);
                    self.ran(&echoed)?.args.into_iter().next()
                });
                let given = Given {
                    feeds: &feeds,
                    written,
                    here_string,
                };
                self.command(simple, &given);
            }
            if let [only] = pipeline.commands.as_slice() {
                self.move_on(only);
            }
        }
    }

    fn walk_apart(&mut self, pipelines: &[Pipeline], written: &str) {
        let directory = self.directory.clone();
        let assigned = self.assigned.clone();
        let exported = self.exported.clone();
        self.walk(pipelines, written);
        self.directory = directory;
        self.assigned = assigned;
        self.exported = exported;
    }

    fn walk_script(&mut self, script: &str) {
        self.shells_started += 1;
        let around = std::mem::replace(&mut self.shell, self.shells_started);
        self.walk_apart(&pipelines(script), script);
        self.shell = around;
    }

    fn move_on(&mut self, simple: &Simple) {
        if simple.changes_directory_to().is_some() {
            let target = self
                .ran(simple)
                .and_then(|ran| ran.args.into_iter().find(|arg| !arg.starts_with('-')))
                .unwrap_or_else(|| simple.changes_directory_to().unwrap_or_default());
            let target = self.with_directory(&self.bounds.with_home(&target));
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
        } else {
            self.exported.extend(names_exported(simple));
            if !variables_set(simple).is_empty() {
                self.assigned.push(alone(simple));
            }
        }
    }

    fn ran(&self, simple: &Simple) -> Option<Ran> {
        let before = everything_ran(&self.assigned, Variables::new()).len();
        let mut line = self.assigned.clone();
        line.push(alone(simple));
        everything_ran(&line, Variables::new())
            .into_iter()
            .nth(before)
    }

    fn command(&mut self, simple: &Simple, given: &Given<'_>) {
        let around = std::mem::take(&mut self.found);
        self.read_command(simple, given);
        let reasons = std::mem::replace(&mut self.found, around);
        let words = simple.program_and_arguments_after_keywords_and_assignments();
        let program = words.first().copied().unwrap_or_default();
        self.reaches.may_run_another_program |= CHANGES_WHAT_A_NAME_RUNS.contains(&program)
            || variables_changed_by(&words)
                .iter()
                .any(|name| changes_what_runs(name));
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
        let Some((as_written, rest)) = words.split_first() else {
            return;
        };
        if simple.changes_directory_to().is_none()
            && let Some(directory) = self.directory.clone()
        {
            self.crosses(&directory);
        }
        self.names(as_written);
        let launcher = base_name(as_written);
        if FINDS.contains(&launcher)
            || LAUNCHES.contains(&launcher)
            || RUNS_ITS_WORDS_AS_SHELL.contains(&launcher)
        {
            let launched = self.launches(launcher, rest);
            self.is_given_lines(simple, launched, given);
            return;
        }
        let Some(Ran {
            program,
            args,
            mut paths_named,
            read_from,
            ..
        }) = self.ran(simple)
        else {
            return;
        };
        paths_named.extend(read_from);
        let program = program.as_str();
        let script = args
            .iter()
            .position(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.ends_with('c'))
            .and_then(|flag| args.get(flag + 1))
            .filter(|_| is_shell(program));
        if let Some(script) = script {
            self.walk_script(script);
            return;
        }
        let git = (program == GIT).then(|| GitCommand::of(&args));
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
            self.found.extend(git.reaches_a_remote());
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

    fn launches<'w>(&mut self, launcher: &'w str, words: &[&'w str]) -> &'w str {
        if RUNS_ITS_WORDS_AS_SHELL.contains(&launcher) {
            self.walk_script(&words.join(" "));
            return launcher;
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
            .partition(|word| LAUNCHES.contains(&launcher) && is_assignment(word));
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
            Some(program) if launcher != "xargs" => base_name(program),
            _ => launcher,
        }
    }

    fn runs_within(&mut self, words: &[String]) {
        for (at, word) in words.iter().enumerate() {
            let rest = &words[at + 1..];
            match base_name(word) {
                GH if rest
                    .first()
                    .is_some_and(|next| GH_COMMANDS.contains(&next.as_str())) =>
                {
                    self.found.insert(Reason::RunsGh);
                }
                GIT => self.found.extend(GitCommand::of(rest).reaches_a_remote()),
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
        if names_github(text) || uses_any(text, &self.variables_holding_an_address()) {
            self.found.insert(Reason::NamesGithub);
        }
    }

    fn variables_holding_an_address(&self) -> Vec<String> {
        let mut holding = Vec::new();
        for simple in self.assigned.iter().flat_map(|line| &line.commands) {
            for (name, value) in variables_set(simple) {
                let holds = names_github(&value) || uses_any(&value, &holding);
                holding.retain(|held| *held != name);
                if holds {
                    holding.push(name);
                }
            }
        }
        holding
    }

    fn exports_an_address(&self) -> bool {
        self.variables_holding_an_address()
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

struct GitCommand<'a> {
    before: &'a [String],
    name: &'a str,
    args: &'a [String],
}

impl GitCommand<'_> {
    fn of(words: &[String]) -> GitCommand<'_> {
        let mut at = 0;
        while let Some(word) = words.get(at).filter(|word| word.starts_with('-')) {
            at += if GIT_FLAGS_WITH_A_VALUE.contains(&word.as_str()) {
                2
            } else {
                1
            };
        }
        let at = at.min(words.len());
        GitCommand {
            before: &words[..at],
            name: words.get(at).map_or("", String::as_str),
            args: words.get(at + 1..).unwrap_or_default(),
        }
    }

    fn could_act_on_what_it_is_fed(&self) -> bool {
        GIT_CAN_GO_TO_AN_ADDRESS.contains(&self.name)
            || self
                .args
                .iter()
                .any(|arg| arg == GIT_READS_THE_FILES_PIPED_TO_IT)
    }

    fn reaches_a_remote(&self) -> Option<Reason> {
        if GIT_READS_A_REMOTE.contains(&self.name) {
            return Some(Reason::ReachesARemote(self.name.to_owned()));
        }
        let change = self.args.iter().find(|arg| !arg.starts_with('-'))?;
        (self.name == "remote" && GIT_REMOTE_CHANGES.contains(&change.as_str()))
            .then(|| Reason::ReachesARemote(format!("remote {change}")))
    }

    fn flags_before_text(&self) -> Option<(&'static [char], &'static str)> {
        if GIT_TAKES_A_MESSAGE.contains(&self.name) {
            Some((&['m'], "--message"))
        } else if GIT_SEARCHES_HISTORY.contains(&self.name) {
            Some((&['S', 'G'], "--grep"))
        } else {
            (self.name == GIT_GREP).then_some((&['e'], "-e"))
        }
    }

    fn without_text_it_only_handles(&self) -> Vec<String> {
        let Some((letters, long)) = self.flags_before_text() else {
            return self.before.iter().chain(self.args).cloned().collect();
        };
        let mut pattern_is_due = self.name == GIT_GREP
            && !self.args.iter().any(|arg| {
                short_flags(arg)
                    .is_some_and(|flags| flags.starts_with('e') || flags.ends_with(['e', 'f']))
            });
        let mut kept = self.before.to_vec();
        let mut previous = "";
        for arg in self.args {
            let flag = std::mem::replace(&mut previous, arg);
            let follows_its_flag = flag == long
                || short_flags(flag).is_some_and(|flags| {
                    flags.ends_with(letters) && (flags.len() == 1 || !flags.starts_with(letters))
                });
            if follows_its_flag {
                previous = "";
                continue;
            }
            let holds_text = short_flags(arg)
                .is_some_and(|flags| flags.len() > 1 && flags.starts_with(letters))
                || arg
                    .strip_prefix(long)
                    .is_some_and(|rest| rest.starts_with('='));
            let is_the_pattern = pattern_is_due
                && !arg.starts_with('-')
                && !GIT_GREP_FLAGS_WITH_A_VALUE.contains(&flag);
            if is_the_pattern {
                pattern_is_due = false;
            } else if !holds_text {
                kept.push(arg.clone());
            }
        }
        kept
    }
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

fn uses_any(text: &str, variables: &[String]) -> bool {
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

fn alone(simple: &Simple) -> Pipeline {
    Pipeline {
        text: String::new(),
        commands: vec![simple.clone()],
    }
}

fn base_name(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

fn program_of(simple: &Simple) -> Option<String> {
    simple
        .program_and_arguments_after_keywords_and_assignments()
        .first()
        .map(|program| base_name(program).to_owned())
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
        Some((program, args)) if base_name(program) == GIT => {
            let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
            GitCommand::of(&args).could_act_on_what_it_is_fed()
        }
        Some((program, _)) => !only_handles_text(base_name(program)),
        None => false,
    }
}

fn could_act_on_a_variable(simple: &Simple) -> bool {
    could_act_on_what_it_is_fed(simple)
        && program_of(simple)
            .is_some_and(|program| !ONLY_STEERS_THE_SHELL.contains(&program.as_str()))
}

fn assignments_after_keywords(simple: &Simple) -> Vec<&str> {
    let words = simple.program_and_arguments();
    let command = simple.program_and_arguments_after_keywords_and_assignments();
    let before = words.len() - command.len();
    let declares = command
        .first()
        .is_some_and(|program| DECLARES.contains(program));
    let read = if declares { words.len() } else { before };
    words[..read]
        .iter()
        .copied()
        .filter(|word| is_assignment(word))
        .collect()
}

fn variables_set(simple: &Simple) -> Vec<(String, String)> {
    let mut set = match program_of(simple) {
        None => simple.shell_variables_set(),
        Some(program) if DECLARES.contains(&program.as_str()) => Vec::new(),
        Some(_) => return Vec::new(),
    };
    set.extend(
        assignments_after_keywords(simple)
            .into_iter()
            .filter_map(|word| word.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned())),
    );
    set
}

fn names_exported(simple: &Simple) -> Vec<String> {
    let words = simple.program_and_arguments_after_keywords_and_assignments();
    let Some((program, args)) = words.split_first() else {
        return Vec::new();
    };
    let exports = *program == "export"
        || DECLARES.contains(program)
            && args
                .iter()
                .any(|arg| short_flags(arg).is_some_and(|flags| flags.contains('x')));
    args.iter()
        .filter(|arg| exports && !arg.starts_with('-'))
        .map(|arg| {
            arg.split_once('=')
                .map_or(*arg, |(name, _)| name)
                .to_owned()
        })
        .collect()
}

fn changes_what_runs(variable: &str) -> bool {
    VARIABLES_THAT_CHANGE_WHAT_RUNS_OR_WHERE_GIT_MAY_GO.contains(&variable)
}

fn variables_changed_by<'w>(words: &[&'w str]) -> Vec<&'w str> {
    let Some((program, args)) = words.split_first() else {
        return Vec::new();
    };
    let appended_to = |word: &&'w str| word.split_once("+=").map(|(name, _)| name);
    if SETS_EVERY_VARIABLE_IT_NAMES.contains(program) {
        args.to_vec()
    } else if *program == SETS_THE_FIRST_VARIABLE_IT_NAMES {
        args.first().copied().into_iter().collect()
    } else if DECLARES.contains(program) {
        args.iter().filter_map(appended_to).collect()
    } else {
        appended_to(program).into_iter().collect()
    }
}

fn holds_a_substitution(word: &str) -> bool {
    word.contains("$(") || word.contains('`')
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn launched_at(words: &[&str]) -> usize {
    let mut at = 0;
    while let Some(word) = words.get(at) {
        let is_number = word.starts_with(|c: char| c.is_ascii_digit());
        at += if LAUNCHER_FLAGS_WITH_A_VALUE.contains(word) {
            2
        } else if word.starts_with('-') || is_number || is_assignment(word) {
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

fn assigned_in(pipeline: &Pipeline) -> Vec<(String, String)> {
    let after_keywords = pipeline
        .commands
        .iter()
        .flat_map(assignments_after_keywords)
        .map(str::to_owned);
    assigned_first(&pipeline.text)
        .into_iter()
        .chain(after_keywords)
        .filter_map(|word| {
            word.split_once('=')
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
        })
        .collect()
}

fn assigned_first(pipeline: &str) -> Vec<String> {
    let mut assigned = Vec::new();
    let mut begins_a_command = true;
    let mut rest = pipeline.trim_start();
    while !rest.is_empty() {
        let (shown, after) = rest.split_at(end_of_shown_word(rest));
        let word = unquoted(shown);
        if begins_a_command && is_assignment(&word) {
            assigned.push(word);
        } else {
            begins_a_command = shown == "|";
        }
        rest = after.trim_start();
    }
    assigned
}

fn end_of_shown_word(text: &str) -> usize {
    let Some(quote) = text.chars().next().filter(|c| matches!(c, '\'' | '"')) else {
        return text.find(char::is_whitespace).unwrap_or(text.len());
    };
    let mut escaped = false;
    text.char_indices()
        .skip(1)
        .find(|(_, c)| {
            let closes = *c == quote && !escaped;
            escaped = quote == '"' && *c == '\\' && !escaped;
            closes
        })
        .map_or(text.len(), |(at, c)| at + c.len_utf8())
}

fn unquoted(shown: &str) -> String {
    let within = |quote: char| shown.strip_prefix(quote)?.strip_suffix(quote);
    if let Some(text) = within('\'') {
        return text.to_owned();
    }
    let Some(escaped) = within('"') else {
        return shown.to_owned();
    };
    let mut text = String::new();
    let mut chars = escaped.chars();
    while let Some(c) = chars.next() {
        text.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some(other) => other,
                None => c,
            },
            c => c,
        });
    }
    text
}
