use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{PipeReader, Read, Result, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::{ASK_FOR_THE_REAL_ONE, Refused, c};

const EXIT_CHDIR: i32 = 200;
const EXIT_EXEC: i32 = 203;
const EXIT_STDOUT: i32 = 209;
const TAKEN_BUT_NOT_KEPT: [&str; 4] = ["CPUWeight", "MemoryMax", "MemorySwapMax", "WatchdogSignal"];

pub struct Job {
    pub name: String,
    pub command: Vec<String>,
    pub environment: Vec<String>,
    pub stop_timeout: Duration,
    pub time_limit: Option<Duration>,
    dir: String,
    output: String,
    oom_score_adjust: Option<String>,
}

impl Job {
    pub fn asked(arguments: &[String]) -> std::result::Result<Job, Refused> {
        let at = arguments.iter().position(|word| word == "--");
        let command = at.map_or(&[][..], |at| &arguments[at + 1..]);
        if command.is_empty() {
            return Err(Refused::because(format!(
                "the stand-in for systemd-run found no command after -- in {arguments:?}"
            )));
        }
        let mut job = Job {
            name: String::new(),
            command: command.to_vec(),
            environment: Vec::new(),
            stop_timeout: Duration::from_secs(90),
            time_limit: None,
            dir: String::new(),
            output: String::new(),
            oom_score_adjust: None,
        };
        let mut words = arguments.iter().take_while(|word| *word != "--");
        while let Some(word) = words.next() {
            let mut value = || {
                words
                    .next()
                    .ok_or_else(|| Refused::because(format!("{word} is followed by nothing")))
            };
            match word.as_str() {
                "--user" | "--quiet" | "--collect" | "--expand-environment=no" => {}
                "--unit" => job.name.clone_from(value()?),
                "-E" => job.environment.push(with_its_value(value()?)),
                "-p" => {
                    let (key, value) = pair(value()?)?;
                    job.keeps(key, value)?;
                }
                _ if word.starts_with("--slice=") => {}
                _ => match word.strip_prefix("--working-directory=") {
                    Some(dir) => job.dir = dir.into(),
                    None => {
                        return Err(Refused::because(format!(
                            "the stand-in for systemd-run does not know {word}: {ASK_FOR_THE_REAL_ONE}"
                        )));
                    }
                },
            }
        }
        for (kept, asked_by) in [
            (&job.name, "--unit"),
            (&job.dir, "--working-directory"),
            (&job.output, "-p StandardOutput=append:"),
        ] {
            if kept.is_empty() {
                return Err(Refused::because(format!(
                    "the stand-in for systemd-run runs no job without {asked_by}: {ASK_FOR_THE_REAL_ONE}"
                )));
            }
        }
        Ok(job)
    }

    fn keeps(&mut self, key: &str, value: &str) -> std::result::Result<(), Refused> {
        match (key, value) {
            ("StandardOutput" | "StandardError", _) if value.starts_with("append:") => {
                self.output = value["append:".len()..].into();
            }
            ("TimeoutStopSec", _) => self.stop_timeout = milliseconds(value)?,
            ("RuntimeMaxSec", _) => self.time_limit = Some(milliseconds(value)?),
            ("OOMScoreAdjust", _) => self.oom_score_adjust = Some(value.into()),
            ("RemainAfterExit", "yes") => {}
            _ if TAKEN_BUT_NOT_KEPT.contains(&key) => {}
            _ => {
                return Err(Refused::because(format!(
                    "the stand-in for systemd-run cannot keep {key}={value}: {ASK_FOR_THE_REAL_ONE}"
                )));
            }
        }
        Ok(())
    }

    pub fn program(&self) -> std::result::Result<PathBuf, Refused> {
        let named = &self.command[0];
        let candidates: Vec<PathBuf> = if named.contains('/') {
            vec![named.into()]
        } else {
            let path = std::env::var_os("PATH").unwrap_or_default();
            std::env::split_paths(&path)
                .filter(|dir| !dir.as_os_str().is_empty())
                .map(|dir| dir.join(named))
                .collect()
        };
        let mut why = "No such file or directory";
        for candidate in candidates.into_iter().filter(|path| path.is_file()) {
            if c::can_run(&candidate) {
                return Ok(candidate);
            }
            why = "Permission denied";
        }
        Err(Refused::because(format!(
            "Failed to find executable {named}: {why}"
        )))
    }

    pub fn becomes(&self, program: &Path, managers: &[String], starter_ended: PipeReader) -> ! {
        let mut code = EXIT_STDOUT;
        let _ = self.tries_to_become(program, managers, starter_ended, &mut code);
        c::exit_at_once(code)
    }

    fn tries_to_become(
        &self,
        program: &Path,
        managers: &[String],
        mut starter_ended: PipeReader,
        code: &mut i32,
    ) -> Result<()> {
        starter_ended.read_to_end(&mut Vec::new())?;
        c::setsid()?;
        c::files_are_made_writable_by_their_owner_only();
        c::put_at(File::open("/dev/null")?.as_raw_fd(), 0)?;
        let output = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&self.output)?;
        c::put_at(output.as_raw_fd(), 1)?;
        c::put_at(output.as_raw_fd(), 2)?;
        if let Some(adjust) = &self.oom_score_adjust {
            OpenOptions::new()
                .write(true)
                .open("/proc/self/oom_score_adj")?
                .write_all(adjust.as_bytes())?;
        }
        *code = EXIT_CHDIR;
        std::env::set_current_dir(&self.dir)?;
        *code = EXIT_EXEC;
        let mut arguments = self.command.clone();
        arguments[0] = program.to_string_lossy().into_owned();
        let mut environment: BTreeMap<&str, &str> = BTreeMap::new();
        for entry in managers.iter().chain(&self.environment) {
            environment.extend(entry.split_once('='));
        }
        let environment: Vec<String> = environment
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        c::let_every_signal_through()?;
        c::become_program(program, &arguments, &environment)
    }
}

fn with_its_value(entry: &str) -> String {
    if entry.contains('=') {
        return entry.to_owned();
    }
    let own = std::env::var_os(entry).unwrap_or_default();
    format!("{entry}={}", own.to_string_lossy())
}

fn pair(entry: &str) -> std::result::Result<(&str, &str), Refused> {
    entry
        .split_once('=')
        .ok_or_else(|| Refused::because(format!("{entry} is no KEY=VALUE")))
}

fn milliseconds(value: &str) -> std::result::Result<Duration, Refused> {
    value
        .strip_suffix("ms")
        .and_then(|number| number.parse().ok())
        .map(Duration::from_millis)
        .ok_or_else(|| {
            Refused::because(format!(
                "the stand-in for systemd-run reads a time in ms only, not {value}"
            ))
        })
}
