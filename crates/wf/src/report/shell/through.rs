use std::path::PathBuf;

use super::reading::Place;
use super::{Ran, SHELLS, Word};

pub(crate) const FILLED_IN_LATER: &str = "{}";
const ENDS_THE_FLAGS: &str = "--";
pub(super) const TIMEOUT: &str = "timeout";
pub(super) const SUDO: &str = "sudo";
const XARGS: &str = "xargs";
const FLOCK: &str = "flock";
const SYSTEMD_RUN: &str = "systemd-run";
const WATCH: &str = "watch";
const FIND: &str = "find";
const SSH: &str = "ssh";
const THIS_MACHINE: &str = ".host";
const FIND_RUNS: [&str; 4] = ["-exec", "-ok", FIND_RUNS_BESIDE[0], FIND_RUNS_BESIDE[1]];
const FIND_RUNS_BESIDE: [&str; 2] = ["-execdir", "-okdir"];
const RUNS_CONTAINERS: [&str; 2] = ["docker", "podman"];
const COMPOSES_CONTAINERS: [&str; 2] = ["docker-compose", "podman-compose"];

pub(super) const EVAL: &str = "eval";
const ITS_INPUT: &str = "/dev/stdin";
const NEVER_READS_ITS_INPUT: [&str; 48] = [
    "cd", "pushd", "popd", "pwd", "echo", "printf", "set", "unset", "shopt", "alias", "umask",
    "ulimit", "trap", "true", "false", ":", "test", "[", "[[", "for", "case", "esac", "fi", "done",
    "}", "break", "continue", "exit", "return", "wait", "ls", "mkdir", "rmdir", "rm", "cp", "mv",
    "ln", "touch", "chmod", "chown", "sleep", "date", "hostname", "whoami", "id", "uname", "which",
    "type",
];

pub(crate) struct Flags {
    short_with_a_value: &'static str,
    short_with_a_value_only_attached: &'static str,
    short_with_an_optional_number: &'static str,
    long: Long,
}

enum Long {
    WithAValue(&'static [&'static str]),
    WithAValueBut(&'static [&'static str]),
}

struct Wrapper {
    program: &'static str,
    flags: Flags,
    operands: usize,
    is_told_when_it_runs_nothing: bool,
}

pub(crate) const fn flags(
    short_with_a_value: &'static str,
    long: &'static [&'static str],
) -> Flags {
    Flags {
        short_with_a_value,
        short_with_a_value_only_attached: "",
        short_with_an_optional_number: "",
        long: Long::WithAValue(long),
    }
}

const fn hidden(program: &'static str, flags: Flags, operands: usize) -> Wrapper {
    Wrapper {
        program,
        flags,
        operands,
        is_told_when_it_runs_nothing: false,
    }
}

const fn told(program: &'static str, flags: Flags, operands: usize) -> Wrapper {
    Wrapper {
        program,
        flags,
        operands,
        is_told_when_it_runs_nothing: true,
    }
}

const WRAPPERS: [Wrapper; 13] = [
    hidden(TIMEOUT, flags("ks", &["kill-after", "signal"]), 1),
    hidden("nohup", flags("", &[]), 0),
    hidden("env", flags("uC", &["unset", "chdir"]), 0),
    hidden("command", flags("", &[]), 0),
    hidden("exec", flags("a", &[]), 0),
    hidden("nice", flags("n", &["adjustment"]), 0),
    told(
        SUDO,
        flags(
            "ughpCDRrtTU",
            &[
                "user",
                "group",
                "host",
                "prompt",
                "close-from",
                "chdir",
                "chroot",
                "role",
                "type",
                "command-timeout",
                "other-user",
            ],
        ),
        0,
    ),
    told(
        XARGS,
        Flags {
            short_with_a_value: "adEILnPs",
            short_with_a_value_only_attached: "eil",
            short_with_an_optional_number: "",
            long: Long::WithAValue(&[
                "arg-file",
                "delimiter",
                "max-args",
                "max-procs",
                "max-chars",
                "process-slot-var",
            ]),
        },
        0,
    ),
    told(
        FLOCK,
        flags(
            "wE",
            &["wait", "timeout", "conflict-exit-code", "start", "length"],
        ),
        1,
    ),
    told(
        SYSTEMD_RUN,
        flags(
            "upHMEC",
            &[
                "unit",
                "property",
                "host",
                "machine",
                "setenv",
                "capsule",
                "description",
                "slice",
                "service-type",
                "uid",
                "gid",
                "nice",
                "working-directory",
                "background",
                "json",
                "job-mode",
                "on-active",
                "on-boot",
                "on-startup",
                "on-unit-active",
                "on-unit-inactive",
                "on-calendar",
                "path-property",
                "socket-property",
                "timer-property",
            ],
        ),
        0,
    ),
    told("setsid", flags("", &[]), 0),
    told(
        "ionice",
        flags("cnpPu", &["class", "classdata", "pid", "pgid", "uid"]),
        0,
    ),
    told("stdbuf", flags("ioe", &["input", "output", "error"]), 0),
];
pub const UV_TAKES_A_VALUE: &[&str] = &[
    "--allow-insecure-host",
    "--cache-dir",
    "--color",
    "--config-file",
    "--config-setting",
    "--default-index",
    "--directory",
    "--env-file",
    "--exclude-newer",
    "--extra",
    "--extra-index-url",
    "--find-links",
    "--from",
    "--group",
    "--index",
    "--index-strategy",
    "--index-url",
    "--link-mode",
    "--no-extra",
    "--no-group",
    "--only-group",
    "--package",
    "--prerelease",
    "--project",
    "--python",
    "--refresh-package",
    "--reinstall-package",
    "--resolution",
    "--upgrade-package",
    "--with",
    "--with-editable",
    "--with-requirements",
    "-C",
    "-P",
    "-f",
    "-i",
    "-p",
    "-w",
];
const SHELL_FLAGS: Flags = flags("oO", &["rcfile", "init-file"]);
const PYTHON_FLAGS: Flags = flags("WXcm", &["check-hash-based-pycs"]);
const WATCH_FLAGS: Flags = flags("nqs", &["interval", "equexit", "shotsdir"]);
const SSH_FLAGS: Flags = flags("BbcDEeFIiJLlmOoPpQRSWw", &[]);
const CONTAINER_PROGRAM_FLAGS: Flags = Flags {
    short_with_a_value: "cHlfp",
    short_with_a_value_only_attached: "",
    short_with_an_optional_number: "",
    long: Long::WithAValueBut(&[
        "debug",
        "tls",
        "tlsverify",
        "remote",
        "syslog",
        "compatibility",
        "dry-run",
        "all-resources",
        "verbose",
        "help",
        "version",
    ]),
};
const CONTAINER_FLAGS: Flags = Flags {
    short_with_a_value: "acehlmpuvw",
    short_with_a_value_only_attached: "",
    short_with_an_optional_number: "",
    long: Long::WithAValueBut(&[
        "detach",
        "interactive",
        "tty",
        "rm",
        "rmi",
        "init",
        "privileged",
        "read-only",
        "publish-all",
        "no-healthcheck",
        "oom-kill-disable",
        "sig-proxy",
        "disable-content-trust",
        "use-api-socket",
        "help",
        "quiet",
        "no-tty",
        "no-TTY",
        "no-deps",
        "build",
        "quiet-build",
        "quiet-pull",
        "service-ports",
        "use-aliases",
        "remove-orphans",
        "replace",
        "latest",
        "env-host",
        "no-hosts",
        "no-hostname",
    ]),
};

pub(crate) struct Flag<'a> {
    name: &'a str,
    value: Option<&'a str>,
}

pub(crate) struct Given<'a> {
    flags: Vec<Flag<'a>>,
    taken: usize,
}

impl<'a> Given<'a> {
    pub(crate) fn has(&self, names: &[&str]) -> bool {
        self.flags.iter().any(|flag| names.contains(&flag.name))
    }

    pub(crate) fn value(&self, names: &[&str]) -> Option<&'a str> {
        self.flags
            .iter()
            .rev()
            .find(|flag| names.contains(&flag.name))?
            .value
    }

    pub(crate) fn values(&self, names: &[&str]) -> impl Iterator<Item = &'a str> {
        self.flags
            .iter()
            .filter_map(move |flag| flag.value.filter(|_| names.contains(&flag.name)))
    }
}

impl Flags {
    pub(crate) const fn with_optional_numbers(mut self, short: &'static str) -> Self {
        self.short_with_an_optional_number = short;
        self
    }

    fn read<'a>(&self, words: &[&'a str]) -> Given<'a> {
        self.read_flags(words, false)
    }

    fn read_flags<'a>(&self, words: &[&'a str], lone_dash_is_operand: bool) -> Given<'a> {
        let mut flags = Vec::new();
        let mut taken = 0;
        while let Some(word) = words.get(taken).copied()
            && word.starts_with('-')
            && !(lone_dash_is_operand && word == "-")
        {
            taken += 1;
            if word == ENDS_THE_FLAGS {
                break;
            }
            let next = words.get(taken).copied();
            let takes_the_next = match word.strip_prefix("--") {
                Some(long) => self.read_long(long, next, &mut flags),
                None => self.read_short(&word[1..], next, &mut flags),
            };
            taken += usize::from(takes_the_next && next.is_some());
        }
        Given { flags, taken }
    }

    pub(crate) fn read_among_operands<'a>(&self, words: &[&'a str]) -> (Given<'a>, Vec<&'a str>) {
        let mut flags = Vec::new();
        let mut operands = Vec::new();
        let mut rest = words;
        loop {
            let given = self.read_flags(rest, true);
            let (read, after) = rest.split_at(given.taken);
            flags.extend(given.flags);
            if read.last() == Some(&ENDS_THE_FLAGS) {
                operands.extend(after);
                break;
            }
            let Some((operand, after)) = after.split_first() else {
                break;
            };
            operands.push(*operand);
            rest = after;
        }
        let taken = words.len();
        (Given { flags, taken }, operands)
    }

    fn read_long<'a>(
        &self,
        long: &'a str,
        next: Option<&'a str>,
        found: &mut Vec<Flag<'a>>,
    ) -> bool {
        if let Some((name, value)) = long.split_once('=') {
            found.push(Flag {
                name,
                value: Some(value),
            });
            return false;
        }
        let takes_the_next = match self.long {
            Long::WithAValue(names) => names.contains(&long),
            Long::WithAValueBut(names) => !names.contains(&long),
        };
        found.push(Flag {
            name: long,
            value: next.filter(|_| takes_the_next),
        });
        takes_the_next
    }

    fn read_short<'a>(
        &self,
        letters: &'a str,
        next: Option<&'a str>,
        found: &mut Vec<Flag<'a>>,
    ) -> bool {
        for (at, letter) in letters.char_indices() {
            let end = at + letter.len_utf8();
            let name = &letters[at..end];
            let attached = Some(&letters[end..]).filter(|rest| !rest.is_empty());
            let takes_a_number = self.short_with_an_optional_number.contains(letter);
            let takes_a_value = self.short_with_a_value.contains(letter)
                || (takes_a_number && next.is_some_and(|word| word.parse::<usize>().is_ok()));
            if takes_a_value
                || takes_a_number
                || self.short_with_a_value_only_attached.contains(letter)
            {
                let takes_the_next = takes_a_value && attached.is_none();
                found.push(Flag {
                    name,
                    value: attached.or(next.filter(|_| takes_the_next)),
                });
                return takes_the_next;
            }
            found.push(Flag { name, value: None });
        }
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ExitOfTheWrapper {
    IsItsOwn,
    IsItsOwnWhenZero,
    SaysNothingOfIt,
}

pub(super) struct Through {
    pub(super) taken_by_the_wrapper: Vec<Word>,
    pub(super) command: Vec<Word>,
    pub(super) runs_in_another_folder: bool,
    pub(super) takes_the_input: bool,
    pub(super) filled_in_later: Option<String>,
    pub(super) exit: ExitOfTheWrapper,
}

pub(super) enum Wrapped {
    NoWrapper,
    Nothing,
    Through(Through),
}

fn texts(words: &[Word]) -> Vec<&str> {
    words.iter().map(|word| word.text.as_str()).collect()
}

pub(super) fn wrapped_by(program: &str, words: &[Word]) -> Wrapped {
    let Some(wrapper) = WRAPPERS.iter().find(|wrapper| wrapper.program == program) else {
        return Wrapped::NoWrapper;
    };
    let given_words = texts(words);
    let given = wrapper.flags.read(&given_words);
    let its_own = words.len().min(given.taken + wrapper.operands);
    let (taken_by_the_wrapper, command) = words.split_at(its_own);
    if command.is_empty() || runs_no_argument(program, &given, command) {
        return if wrapper.is_told_when_it_runs_nothing {
            Wrapped::NoWrapper
        } else {
            Wrapped::Nothing
        };
    }
    let command = if program == XARGS {
        with_the_arguments_left_open(&given, command)
    } else {
        command.to_vec()
    };
    Wrapped::Through(Through {
        taken_by_the_wrapper: taken_by_the_wrapper.to_vec(),
        command,
        runs_in_another_folder: runs_in_another_folder(program, &given),
        takes_the_input: program == XARGS,
        filled_in_later: (program == XARGS).then(|| {
            given
                .value(&["I", "i", "replace"])
                .unwrap_or(FILLED_IN_LATER)
                .to_owned()
        }),
        exit: exit_of(program, &given),
    })
}

fn runs_no_argument(program: &str, given: &Given<'_>, command: &[Word]) -> bool {
    match program {
        SUDO => given.has(&["e", "edit", "l", "list"]),
        "ionice" => given.has(&["p", "pid", "P", "pgid", "u", "uid"]),
        FLOCK => is_a_script_flag(&command[0].text),
        SYSTEMD_RUN => runs_elsewhere(given).is_some(),
        _ => false,
    }
}

fn is_a_script_flag(word: &str) -> bool {
    matches!(word, "-c" | "--command")
}

fn with_the_arguments_left_open(given: &Given<'_>, command: &[Word]) -> Vec<Word> {
    let mut command = command.to_vec();
    if !given.has(&["I", "i", "replace"]) {
        command.push(Word {
            text: FILLED_IN_LATER.to_owned(),
            ..Word::default()
        });
    }
    command
}

fn runs_in_another_folder(program: &str, given: &Given<'_>) -> bool {
    match program {
        "env" => given.has(&["C", "chdir"]),
        SUDO => given.has(&["D", "chdir", "R", "chroot", "i", "login"]),
        SYSTEMD_RUN => given.has(&["working-directory"]) || !given.has(&["scope", "d", "same-dir"]),
        _ => false,
    }
}

fn exit_of(program: &str, given: &Given<'_>) -> ExitOfTheWrapper {
    match program {
        FLOCK if given.has(&["n", "nb", "nonblock", "w", "wait", "timeout"]) => {
            ExitOfTheWrapper::IsItsOwnWhenZero
        }
        XARGS => ExitOfTheWrapper::SaysNothingOfIt,
        SUDO if given.has(&["b", "background"]) => ExitOfTheWrapper::SaysNothingOfIt,
        "setsid" if given.has(&["f", "fork"]) && !given.has(&["w", "wait"]) => {
            ExitOfTheWrapper::SaysNothingOfIt
        }
        SYSTEMD_RUN if !given.has(&["scope", "wait", "t", "pty", "P", "pipe"]) => {
            ExitOfTheWrapper::SaysNothingOfIt
        }
        _ => ExitOfTheWrapper::IsItsOwn,
    }
}

pub(super) struct HeldScript {
    pub(super) script: String,
    pub(super) runs_in_another_folder: bool,
}

impl HeldScript {
    fn here(script: String) -> HeldScript {
        HeldScript {
            script,
            runs_in_another_folder: false,
        }
    }
}

fn split_words(ran: &Ran) -> Vec<&str> {
    ran.args_as_sh_splits_them
        .iter()
        .map(String::as_str)
        .collect()
}

pub(super) fn script_held_by(ran: &Ran, input: Option<&str>) -> Option<HeldScript> {
    let program = ran.program.as_str();
    let held = match program {
        _ if is_a_shell(ran) => {
            let given_on_its_input = || input.filter(|_| is_a_shell_that_runs_its_input(ran));
            let given = given_as_an_argument(ran).map(String::as_str);
            HeldScript::here(given.or_else(given_on_its_input)?.to_owned())
        }
        EVAL => {
            let words = split_words(ran);
            let after = usize::from(words.first() == Some(&ENDS_THE_FLAGS));
            HeldScript::here(words[after..].join(" "))
        }
        FLOCK => {
            let words: Vec<&str> = ran.args.iter().map(String::as_str).collect();
            let wrapper = WRAPPERS.iter().find(|wrapper| wrapper.program == FLOCK)?;
            let after = wrapper.flags.read(&words).taken + wrapper.operands;
            let [flag, script, ..] = words.get(after..)? else {
                return None;
            };
            HeldScript::here(is_a_script_flag(flag).then(|| (*script).to_owned())?)
        }
        WATCH => {
            let words = split_words(ran);
            let given = WATCH_FLAGS.read(&words);
            let command = &words[given.taken..];
            HeldScript::here(if given.has(&["x", "exec"]) {
                typed(command)
            } else {
                command.join(" ")
            })
        }
        FIND => run_by_find(&split_words(ran)),
        _ => return None,
    };
    (!held.script.trim().is_empty()).then_some(held)
}

fn is_a_shell(ran: &Ran) -> bool {
    SHELLS.contains(&ran.program.as_str())
}

fn given_as_an_argument(ran: &Ran) -> Option<&String> {
    let takes_script =
        |arg: &String| arg.starts_with('-') && !arg.starts_with("--") && arg.ends_with('c');
    let flag = ran.args.iter().position(takes_script)?;
    ran.args.get(flag + 1)
}

pub(super) fn is_a_shell_that_runs_its_input(ran: &Ran) -> bool {
    if !is_a_shell(ran) || given_as_an_argument(ran).is_some() {
        return false;
    }
    let words = split_words(ran);
    let given = SHELL_FLAGS.read(&words);
    let names_a_file = words
        .get(given.taken)
        .is_some_and(|operand| *operand != ITS_INPUT && !operand.starts_with(['+', '$']));
    given.has(&["s"]) || !names_a_file
}

pub(super) fn file_given_to_a_shell<'a>(ran: &Ran, words: &[&'a str]) -> Option<&'a str> {
    words
        .get(place_of_the_file_given_to_a_shell(ran, words)?)
        .copied()
}

fn place_of_the_file_given_to_a_shell(ran: &Ran, words: &[&str]) -> Option<usize> {
    if !is_a_shell(ran) {
        return None;
    }
    let given = SHELL_FLAGS.read(words);
    let file = words.get(given.taken)?;
    let runs_no_file = given.has(&["c", "n", "s"]) || *file == ITS_INPUT;
    (!runs_no_file).then_some(given.taken)
}

impl Ran {
    pub fn file_given_to_a_shell_and_its_args(&self) -> Option<(&str, &[String])> {
        let words: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let at = place_of_the_file_given_to_a_shell(self, &words)?;
        let (file, args) = self.args.get(at..)?.split_first()?;
        Some((file, args))
    }
}

pub(super) fn file_given_to_python<'a>(words: &[&'a str]) -> Option<&'a str> {
    let given = PYTHON_FLAGS.read(words);
    let runs_no_file = given.has(&["c", "m"]) || words[..given.taken].contains(&"-");
    words.get(given.taken).copied().filter(|_| !runs_no_file)
}

pub(super) fn only_passes_its_input_on(ran: &Ran) -> bool {
    ran.program == "cat" && ran.args.iter().all(|arg| arg == "-")
}

pub(super) fn never_reads_its_input(program: &str) -> bool {
    NEVER_READS_ITS_INPUT.contains(&program)
}

pub(crate) struct RunByFind<'a> {
    pub(crate) words: Vec<&'a str>,
    pub(crate) runs_beside_what_it_finds: bool,
}

pub(crate) fn commands_find_runs<'a>(words: &[&'a str]) -> Vec<RunByFind<'a>> {
    let mut commands = Vec::new();
    let mut rest = words;
    while let Some(flag) = rest.iter().position(|word| FIND_RUNS.contains(word)) {
        let runs_beside_what_it_finds = FIND_RUNS_BESIDE.contains(&rest[flag]);
        rest = &rest[flag + 1..];
        let end = (0..rest.len())
            .find(|at| {
                rest[*at] == ";"
                    || (rest[*at] == "+" && *at > 0 && rest[*at - 1] == FILLED_IN_LATER)
            })
            .unwrap_or(rest.len());
        commands.push(RunByFind {
            words: rest[..end].to_vec(),
            runs_beside_what_it_finds,
        });
        rest = &rest[end..];
    }
    commands
}

fn run_by_find(words: &[&str]) -> HeldScript {
    let commands = commands_find_runs(words);
    let scripts: Vec<String> = commands.iter().map(|run| typed(&run.words)).collect();
    HeldScript {
        script: scripts.join("\n"),
        runs_in_another_folder: commands.iter().any(|run| run.runs_beside_what_it_finds),
    }
}

pub(crate) fn typed(words: &[&str]) -> String {
    let typed: Vec<String> = words.iter().map(|word| as_one_word(word)).collect();
    typed.join(" ")
}

pub(super) fn as_one_word(word: &str) -> String {
    let needs_no_quotes = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./+,:=@%{}".contains(c));
    if needs_no_quotes {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

pub(super) struct Elsewhere {
    pub(super) place: Place,
    pub(super) script: String,
    pub(super) folder: Option<PathBuf>,
    pub(super) is_given_the_input: bool,
}

pub(super) fn run_elsewhere_by(ran: &Ran) -> Option<Elsewhere> {
    let words = split_words(ran);
    match ran.program.as_str() {
        SSH => run_by_ssh(&words),
        SYSTEMD_RUN => {
            let wrapper = WRAPPERS
                .iter()
                .find(|wrapper| wrapper.program == SYSTEMD_RUN)?;
            let given = wrapper.flags.read(&words);
            Some(Elsewhere {
                place: runs_elsewhere(&given)?,
                script: typed(&words[given.taken..]),
                folder: given.value(&["working-directory"]).map(PathBuf::from),
                is_given_the_input: given.has(&["P", "pipe", "t", "pty"]),
            })
        }
        program if RUNS_CONTAINERS.contains(&program) => {
            let taken = CONTAINER_PROGRAM_FLAGS.read(&words).taken;
            match words.get(taken..)?.split_first()? {
                (&"container", after) => run_in_a_container(after),
                (&"compose", after) => run_by_compose(after),
                _ => run_in_a_container(&words[taken..]),
            }
        }
        program if COMPOSES_CONTAINERS.contains(&program) => run_by_compose(&words),
        _ => None,
    }
}

fn runs_elsewhere(given: &Given<'_>) -> Option<Place> {
    if let Some(host) = given.value(&["H", "host"]) {
        return Some(Place::OtherMachine(host.to_owned()));
    }
    let machine = given.value(&["M", "machine"])?;
    let name = machine
        .rsplit_once('@')
        .map_or(machine, |(_, machine)| machine);
    (!name.is_empty() && name != THIS_MACHINE).then(|| Place::Container(name.to_owned()))
}

fn run_by_ssh(words: &[&str]) -> Option<Elsewhere> {
    let before = SSH_FLAGS.read(words).taken;
    let (host, after) = words.get(before..)?.split_first()?;
    let command = &after[SSH_FLAGS.read(after).taken..];
    Some(Elsewhere {
        place: Place::OtherMachine((*host).to_owned()),
        script: command.join(" "),
        folder: Some(PathBuf::new()),
        is_given_the_input: true,
    })
}

fn run_by_compose(words: &[&str]) -> Option<Elsewhere> {
    run_in_a_container(&words[CONTAINER_PROGRAM_FLAGS.read(words).taken..])
}

fn run_in_a_container(words: &[&str]) -> Option<Elsewhere> {
    let (subcommand, after) = words.split_first()?;
    if !matches!(*subcommand, "run" | "exec") {
        return None;
    }
    let given = CONTAINER_FLAGS.read(after);
    let (container, command) = after[given.taken..].split_first()?;
    let command: Vec<&str> = given
        .value(&["entrypoint"])
        .into_iter()
        .chain(command.iter().copied())
        .collect();
    Some(Elsewhere {
        place: Place::Container((*container).to_owned()),
        script: typed(&command),
        folder: Some(PathBuf::from(
            given.value(&["w", "workdir"]).unwrap_or_default(),
        )),
        is_given_the_input: true,
    })
}
