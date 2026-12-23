use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::report::shell::{
    Pipeline, Ran, Simple, SubmitCommand, Variables, everything_ran, pipelines,
};

use super::bounds::{Bounds, Reason, names_github, normal};

const GH: &str = "gh";
const GIT: &str = "git";
const SHELLS: [&str; 4] = ["bash", "sh", "zsh", "dash"];
const PRINTS: [&str; 2] = ["echo", "printf"];
const SEARCHES: [&str; 6] = ["grep", "egrep", "fgrep", "zgrep", "rg", "ag"];
const TAKES_A_SCRIPT_FIRST: [&str; 5] = ["sed", "awk", "gawk", "jq", "perl"];
const ONLY_HANDLES_TEXT: [&str; 19] = [
    "awk", "gawk", "sed", "jq", "tr", "cut", "cat", "head", "tail", "wc", "sort", "uniq", "tee",
    "less", "nl", "ls", "test", "[", "[[",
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
    "env",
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

pub(super) struct ShellText<'a> {
    bounds: &'a Bounds,
    submit: Option<&'a SubmitCommand>,
    directory: Option<PathBuf>,
    assigned: Vec<Pipeline>,
    found: BTreeSet<Reason>,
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
            found: BTreeSet::new(),
        }
    }

    pub(super) fn read(mut self, command: &str) -> (BTreeSet<Reason>, Option<PathBuf>) {
        self.walk(&pipelines(command), command);
        (self.found, self.directory)
    }

    fn walk(&mut self, pipelines: &[Pipeline], written: &str) {
        for pipeline in pipelines {
            if self.submit.is_some_and(|submit| submit.runs(pipeline)) {
                continue;
            }
            for word in redirected_to_and_assigned(&pipeline.text) {
                self.names(word);
                self.names_an_address(word);
            }
            for (at, simple) in pipeline.commands.iter().enumerate() {
                let feeds: Vec<String> = pipeline.commands[at + 1..]
                    .iter()
                    .filter_map(program_of)
                    .filter(|program| !only_handles_text(program))
                    .collect();
                self.command(simple, &feeds, written);
            }
            if let [only] = pipeline.commands.as_slice() {
                self.move_on(only);
            }
        }
    }

    fn walk_apart(&mut self, pipelines: &[Pipeline], written: &str) {
        let (directory, assigned) = (self.directory.clone(), self.assigned.clone());
        self.walk(pipelines, written);
        (self.directory, self.assigned) = (directory, assigned);
    }

    fn walk_script(&mut self, script: &str) {
        self.walk_apart(&pipelines(script), script);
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
        } else if !simple.shell_variables_set().is_empty() {
            self.assigned.push(alone(simple));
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

    fn command(&mut self, simple: &Simple, feeds: &[String], written: &str) {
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
            self.is_given_lines(simple, launched, feeds, written);
            return;
        }
        let Some(Ran {
            program,
            args,
            mut paths_named,
            read_from,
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
        let inline = simple.inline_script();
        let is_code = |arg: &String| inline.as_ref().is_some_and(|script| script.code == *arg);
        let texts: Vec<String> = if printed && feeds.is_empty() {
            Vec::new()
        } else if SEARCHES.contains(&program) {
            paths_named
        } else if let Some(git) = &git {
            git.without_its_message()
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
        let may_act_on_text = !only_handles_text(program) || !feeds.is_empty();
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
        if printed && feeds.iter().any(|program| is_shell(program)) {
            self.walk_script(&args.join(" "));
        }
        if let Some(script) = &inline {
            self.holds_code(&script.code);
        } else if git.is_none() {
            self.is_given_lines(simple, program, feeds, written);
        }
    }

    fn is_given_lines(&mut self, simple: &Simple, program: &str, feeds: &[String], written: &str) {
        let Some((_, given)) = written
            .split_once("<<")
            .filter(|_| simple.shape().contains("<<"))
        else {
            return;
        };
        if is_shell(program) || feeds.iter().any(|program| is_shell(program)) {
            self.walk_script(given.split_once('\n').map_or(given, |(_, lines)| lines));
        } else if !only_handles_text(program) || !feeds.is_empty() {
            self.names_within(given);
            self.names_an_address(given);
            self.runs_within(&words_of_code(given));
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
        for word in &words[..launched] {
            self.names(word);
        }
        let command: Vec<String> = words[launched..]
            .iter()
            .map(|word| as_one_word(word))
            .collect();
        let command = command.join(" ");
        self.walk_script(&command);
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

    fn names_an_address(&mut self, text: &str) {
        if names_github(text) {
            self.found.insert(Reason::NamesGithub);
        }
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

    fn reaches_a_remote(&self) -> Option<Reason> {
        if GIT_READS_A_REMOTE.contains(&self.name) {
            return Some(Reason::ReachesARemote(self.name.to_owned()));
        }
        let change = self.args.iter().find(|arg| !arg.starts_with('-'))?;
        (self.name == "remote" && GIT_REMOTE_CHANGES.contains(&change.as_str()))
            .then(|| Reason::ReachesARemote(format!("remote {change}")))
    }

    fn without_its_message(&self) -> Vec<String> {
        let takes_a_message = GIT_TAKES_A_MESSAGE.contains(&self.name);
        let mut is_message = false;
        let args = self.args.iter().filter(|arg| {
            let follows_its_flag = std::mem::replace(
                &mut is_message,
                *arg == "--message"
                    || (arg.starts_with('-') && !arg.starts_with("--") && arg.ends_with('m')),
            );
            !(takes_a_message && (follows_its_flag || arg.starts_with("--message=")))
        });
        self.before.iter().chain(args).cloned().collect()
    }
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

fn redirected_to_and_assigned(pipeline: &str) -> Vec<&str> {
    let mut named = Vec::new();
    let mut begins_a_command = true;
    for word in pipeline.split_whitespace() {
        let after_fd = word.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&');
        if let Some(target) = after_fd.strip_prefix('>') {
            named.push(
                target
                    .trim_start_matches(['>', '|', '&'])
                    .trim_matches(['\'', '"']),
            );
        } else if begins_a_command && is_assignment(word) {
            named.extend(
                word.split_once('=')
                    .map(|(_, value)| value.trim_matches(['\'', '"'])),
            );
            continue;
        }
        begins_a_command = word == "|";
    }
    named.retain(|word| !word.is_empty());
    named
}
