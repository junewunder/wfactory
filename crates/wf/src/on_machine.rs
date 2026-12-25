use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, ExitCode, Output, Stdio};
use std::time::Duration;

use anyhow::Context;

use crate::hosts::{Hosts, Place, Reached, hosts_file, is_this_machine};

pub const MACHINE: &str = "machine";
pub const SENT_TO: &str = "sent-to-machine";
const FLAG: &str = "--machine";
const FLAG_WITH_VALUE: &[u8] = b"--machine=";
const SSH: &str = "ssh";
const STATUS: &str = "status";
pub const SSH_FAILED: i32 = 255;
const SSH_OPTIONS: [&str; 9] = [
    "-T",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=15",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=4",
];

pub enum Runs {
    Here(Vec<OsString>),
    There(ExitCode),
}

pub fn run(
    factory: &str,
    command: impl FnOnce() -> clap::Command,
    words: Vec<OsString>,
) -> anyhow::Result<Runs> {
    if !words
        .iter()
        .any(|word| word == FLAG || word.as_bytes().starts_with(FLAG_WITH_VALUE))
    {
        return Ok(Runs::Here(words));
    }
    let (name, words) = without_machine(words, &flags_taking_a_dash(&command()));
    let Some(name) = name else {
        return Ok(Runs::Here(words));
    };
    let name = name.to_string_lossy();
    let this_machine = os::machine_name();
    if is_this_machine(&name, &this_machine) {
        return Ok(Runs::Here(words));
    }
    let hosts = Hosts::read(&hosts_file())?;
    let reached = hosts.reach(&name, factory, &this_machine)?;
    let arguments = words.get(1..).unwrap_or_default();
    let ended = over_ssh(&reached, arguments)
        .status()
        .with_context(|| format!("cannot start ssh to reach {name}"))?;
    if ended.code() == Some(SSH_FAILED) {
        crate::output::error(&anyhow::anyhow!(
            "{name} did not answer: ssh {} ended with {SSH_FAILED}, as it does when it cannot connect, sign in or stay connected. A command that had begun may still run there, and one that ends with {SSH_FAILED} itself looks the same from here",
            reached.ssh
        ));
    }
    let code = ended
        .code()
        .or_else(|| ended.signal().map(|signal| 128 + signal))
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from);
    Ok(Runs::There(code))
}

fn over_ssh(reached: &Reached<'_>, arguments: &[OsString]) -> Command {
    let mut ssh = Command::new(SSH);
    ssh.args(ssh_arguments(reached, arguments));
    ssh
}

fn ssh_arguments(reached: &Reached<'_>, arguments: &[OsString]) -> Vec<OsString> {
    SSH_OPTIONS
        .iter()
        .chain(&["--", reached.ssh])
        .map(OsString::from)
        .chain([shell_line(reached, arguments)])
        .collect()
}

pub fn ask_within(
    ssh: &str,
    place: &Place,
    arguments: &[OsString],
    limit: Duration,
) -> Result<os::Ran, os::RunError> {
    let arguments = ssh_arguments(&Reached { ssh, place }, arguments);
    os::run(Path::new(SSH), &arguments, limit)
}

pub enum Heard {
    Said(Vec<u8>),
    NoAnswer { why: String },
}

pub fn hear(factory: &str, name: &str, arguments: &[String]) -> anyhow::Result<Heard> {
    let hosts = Hosts::read(&hosts_file())?;
    let reached = hosts.reach(name, factory, &os::machine_name())?;
    let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
    let ended = over_ssh(&reached, &arguments)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot start ssh to reach {name}"))?;
    heard(name, ended)
}

fn heard(name: &str, ended: Output) -> anyhow::Result<Heard> {
    let said = String::from_utf8_lossy(&ended.stderr).trim().to_owned();
    if ended.status.success() {
        return Ok(Heard::Said(ended.stdout));
    }
    if ended.status.code() == Some(SSH_FAILED) {
        return Ok(Heard::NoAnswer { why: said });
    }
    anyhow::bail!("{name} answered with an error ({}): {said}", ended.status)
}

pub fn refuse_a_name_left_over(matches: &clap::ArgMatches) -> anyhow::Result<()> {
    let shows_status = matches.subcommand_name() == Some(STATUS);
    let mut at = Some(matches);
    while let Some(matches) = at {
        let name = matches.try_get_one::<String>(SENT_TO).ok().flatten();
        if name.is_some_and(String::is_empty) {
            anyhow::ensure!(
                shows_status,
                "a value is required for {FLAG}: only status takes it without a machine's name, to show every factory on this machine"
            );
        } else if name.is_some() {
            anyhow::bail!("give {FLAG} once, with one machine's name: nothing ran");
        }
        at = matches.subcommand().map(|(_, below)| below);
    }
    Ok(())
}

fn flags_taking_a_dash(command: &clap::Command) -> BTreeSet<OsString> {
    let own = command
        .get_arguments()
        .filter(|arg| arg.is_allow_hyphen_values_set() && arg.get_action().takes_values())
        .flat_map(|arg| arg.get_long_and_visible_aliases().unwrap_or_default())
        .map(|long| OsString::from(format!("--{long}")));
    own.chain(command.get_subcommands().flat_map(flags_taking_a_dash))
        .collect()
}

fn without_machine(
    words: Vec<OsString>,
    taking_a_dash: &BTreeSet<OsString>,
) -> (Option<OsString>, Vec<OsString>) {
    let mut names = Vec::new();
    let mut kept = Vec::new();
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        if word == "--" {
            kept.push(word.clone());
            kept.extend(rest.by_ref().cloned());
        } else if word == FLAG {
            names.push(rest.next().cloned().unwrap_or_default());
        } else if let Some(name) = word.as_bytes().strip_prefix(FLAG_WITH_VALUE) {
            names.push(OsStr::from_bytes(name).to_owned());
        } else {
            kept.push(word.clone());
            if taking_a_dash.contains(word) {
                kept.extend(rest.next().cloned());
            }
        }
    }
    match names.as_slice() {
        [name] if !name.is_empty() && !name.as_bytes().starts_with(b"-") => {
            (Some(name.clone()), kept)
        }
        _ => (None, words),
    }
}

fn shell_line(reached: &Reached<'_>, arguments: &[OsString]) -> OsString {
    let mut line = b"cd ".to_vec();
    line.extend(quoted_path(&reached.place.checkout));
    line.extend(b" && exec ");
    line.extend(quoted_path(&reached.place.program));
    for argument in arguments {
        line.push(b' ');
        line.extend(quoted(argument.as_bytes()));
    }
    OsString::from_vec(line)
}

fn quoted_path(path: &str) -> Vec<u8> {
    match path.strip_prefix("~/") {
        Some(below) => [br#""$HOME"/"#.as_slice(), &quoted(below.as_bytes())].concat(),
        None => quoted(path.as_bytes()),
    }
}

fn quoted(word: &[u8]) -> Vec<u8> {
    let mut quoted = vec![b'\''];
    for byte in word {
        match byte {
            b'\'' => quoted.extend(br#"'"'"'"#),
            byte => quoted.push(*byte),
        }
    }
    quoted.push(b'\'');
    quoted
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    use clap::{Arg, Command};

    use super::{Heard, flags_taking_a_dash, heard, without_machine};

    #[test]
    fn only_ssh_that_failed_itself_is_no_answer_and_another_failure_keeps_its_words() {
        let ended = |code: i32| Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: b"{}".to_vec(),
            stderr: b"no such command\n".to_vec(),
        };
        assert!(matches!(heard("den", ended(0)), Ok(Heard::Said(said)) if said == b"{}"));
        assert!(
            matches!(heard("den", ended(255)), Ok(Heard::NoAnswer { why }) if why == "no such command")
        );
        let refused = heard("den", ended(2)).err().unwrap().to_string();
        assert!(
            refused.contains("den answered") && refused.contains("no such command"),
            "{refused}"
        );
    }

    fn read(words: &[&str]) -> (Option<String>, Vec<String>) {
        let command = Command::new("toy").subcommand(
            Command::new("sub").arg(Arg::new("text").long("text").allow_hyphen_values(true)),
        );
        let (name, kept) = without_machine(
            words.iter().map(OsString::from).collect(),
            &flags_taking_a_dash(&command),
        );
        let shown = |word: OsString| word.into_string().unwrap();
        (name.map(shown), kept.into_iter().map(shown).collect())
    }

    #[test]
    fn the_machine_is_taken_out_wherever_it_stands_before_a_double_dash() {
        for words in [
            &["toy", "--machine", "den", "sub", "--new"][..],
            &["toy", "sub", "--machine=den", "--new"],
            &["toy", "sub", "--new", "--machine", "den"],
        ] {
            let (name, kept) = read(words);
            assert_eq!(name.as_deref(), Some("den"), "{words:?}");
            assert_eq!(kept, ["toy", "sub", "--new"], "{words:?}");
        }
        let (name, kept) = read(&[
            "toy",
            "--machine",
            "den",
            "run",
            "--",
            "make",
            "--machine",
            "x",
        ]);
        assert_eq!(name.as_deref(), Some("den"));
        assert_eq!(kept, ["toy", "run", "--", "make", "--machine", "x"]);
    }

    #[test]
    fn what_is_not_one_machine_named_once_stays_for_the_command_line_to_refuse_or_read() {
        for words in [
            &["toy", "sub"][..],
            &["toy", "sub", "--machine"],
            &["toy", "--machine=", "sub"],
            &["toy", "--machine", "--json", "sub"],
            &["toy", "--machine", "den", "sub", "--machine", "attic"],
            &["toy", "sub", "--", "--machine", "den"],
            &["toy", "sub", "--text", "--machine=den"],
        ] {
            let (name, kept) = read(words);
            assert_eq!(name, None, "{words:?}");
            assert_eq!(kept, words, "{words:?}");
        }
    }
}
