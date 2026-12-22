use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Serialize;

use crate::JobName;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub name: JobName,
    pub description: String,
    pub command: Vec<String>,
    pub dir: PathBuf,
    pub env: BTreeMap<String, String>,
    pub output: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    New,
    Unchanged,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Lingering {
    On,
    Off,
    Unknown { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InstallError {
    #[error("a service needs a command to run, and {0} has none")]
    EmptyCommand(JobName),
    #[error("cannot {what} {}: {why}", path.display())]
    File {
        what: &'static str,
        path: PathBuf,
        why: String,
    },
    #[error(transparent)]
    Unreachable(#[from] crate::Unreachable),
}

pub const RESTART_AFTER_SECS: u32 = 5;
pub const LOOK_AGAIN_EXIT: u8 = 75;
pub const WAIT_FOR_OWNER_EXIT: u8 = 78;

pub fn systemd_unit_text(service: &Service) -> String {
    let mut text = format!(
        "[Unit]\nDescription={}\n\n[Service]\nType=simple\nWorkingDirectory={}\n",
        one_line(&service.description),
        one_line(&service.dir.to_string_lossy()),
    );
    for (key, value) in &service.env {
        text.push_str(&format!(
            "Environment={}\n",
            quoted(&format!("{key}={value}"), Dollars::Kept)
        ));
    }
    let command: Vec<String> = service
        .command
        .iter()
        .map(|word| quoted(word, Dollars::Doubled))
        .collect();
    text.push_str(&format!("ExecStart={}\n", command.join(" ")));
    text.push_str(&format!(
        "Restart=on-failure\nRestartSec={RESTART_AFTER_SECS}\nRestartForceExitStatus={LOOK_AGAIN_EXIT}\nSuccessExitStatus={LOOK_AGAIN_EXIT}\nRestartPreventExitStatus={WAIT_FOR_OWNER_EXIT}\n"
    ));
    let output = one_line(&service.output.to_string_lossy());
    text.push_str(&format!(
        "StandardOutput=append:{output}\nStandardError=append:{output}\n"
    ));
    text.push_str("\n[Install]\nWantedBy=default.target\n");
    text
}

pub(crate) fn starts_with_program(text: &str, program: &str) -> bool {
    let program = quoted(program, Dollars::Doubled);
    text.lines().any(|line| {
        line.strip_prefix("ExecStart=")
            .and_then(|command| command.strip_prefix(&program))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    })
}

pub fn systemd_unit_env(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("Environment="))
        .filter_map(|word| {
            let word = unquoted(word);
            let (key, value) = word.split_once('=')?;
            Some((key.to_owned(), value.to_owned()))
        })
        .collect()
}

fn unquoted(word: &str) -> String {
    let inner = word
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(word);
    let mut out = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some(escaped) => out.push(escaped),
                None => out.push(ch),
            },
            '%' => {
                chars.next_if_eq(&'%');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ").replace('%', "%%")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dollars {
    Kept,
    Doubled,
}

fn quoted(word: &str, dollars: Dollars) -> String {
    let mut out = String::from("\"");
    for ch in word.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("%%"),
            '$' if dollars == Dollars::Doubled => out.push_str("$$"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::{Service, systemd_unit_env, systemd_unit_text};
    use crate::JobName;

    #[test]
    fn a_units_environment_reads_back_as_it_was_given() {
        let env: BTreeMap<String, String> = [
            ("PLAIN", "v"),
            ("EMPTY", ""),
            ("HARD", "a=\"b\" \\n \\\\ %h 100%% $c\nnext\\"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
        let text = systemd_unit_text(&Service {
            name: JobName::new("wf-keeper-1").unwrap(),
            description: String::from("keeper"),
            command: vec![String::from("/bin/toy")],
            dir: PathBuf::from("/work"),
            env: env.clone(),
            output: PathBuf::from("/out/keeper.out"),
        });
        assert_eq!(systemd_unit_env(&text), env, "{text}");
    }

    #[test]
    fn a_unit_quotes_every_word_and_passes_dollars_and_percents_through() {
        let service = Service {
            name: JobName::new("wf-keeper-1").unwrap(),
            description: String::from("keeper of toy at 100%"),
            command: vec![String::from("/bin/toy"), String::from("a \"b\" $c")],
            dir: PathBuf::from("/work dir"),
            env: BTreeMap::from([(String::from("K"), String::from("v $w"))]),
            output: PathBuf::from("/out/keeper.out"),
        };
        assert_eq!(
            systemd_unit_text(&service),
            "[Unit]\nDescription=keeper of toy at 100%%\n\n[Service]\nType=simple\nWorkingDirectory=/work dir\nEnvironment=\"K=v $w\"\nExecStart=\"/bin/toy\" \"a \\\"b\\\" $$c\"\nRestart=on-failure\nRestartSec=5\nRestartForceExitStatus=75\nSuccessExitStatus=75\nRestartPreventExitStatus=78\nStandardOutput=append:/out/keeper.out\nStandardError=append:/out/keeper.out\n\n[Install]\nWantedBy=default.target\n"
        );
    }
}
