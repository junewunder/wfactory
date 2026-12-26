use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const START_LIMIT: Duration = Duration::from_secs(10);
const LOOKS_FOR_THE_RUNS_COPY: u32 = 50;
const BETWEEN_LOOKS: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartedBefore {
    pub run: String,
    pub job: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitedBefore {
    pub job: String,
    pub target: Option<String>,
    #[serde(default)]
    pub inside: Option<i64>,
    pub of_step: Option<i64>,
    pub since: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedOver {
    pub servers: Vec<String>,
    pub started: Vec<StartedBefore>,
    #[serde(default)]
    pub waited: Vec<WaitedBefore>,
    pub served_until: Timestamp,
    pub refusal_if_not_served: Value,
    #[serde(default)]
    pub instructions_unheard: bool,
    #[serde(default)]
    pub codex_thread: Option<String>,
    #[serde(skip)]
    pub input: Vec<u8>,
}

impl HandedOver {
    pub fn read(path: &Path) -> anyhow::Result<HandedOver> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("cannot read what was handed over in {}", path.display()))?;
        let mut parts = bytes.splitn(2, |byte| *byte == b'\n');
        let handed: HandedOver = serde_json::from_slice(parts.next().unwrap_or_default())
            .with_context(|| {
                format!(
                    "{} is not what this wf build is handed by the server it takes over from",
                    path.display()
                )
            })?;
        Ok(HandedOver {
            input: parts.next().unwrap_or_default().to_vec(),
            ..handed
        })
    }

    fn write(&self, state_dir: &Path) -> anyhow::Result<tempfile::TempPath> {
        let mut file = tempfile::Builder::new()
            .prefix(".mcp-handed-over-")
            .tempfile_in(state_dir)?;
        writeln!(file, "{}", serde_json::to_string(self)?)?;
        file.write_all(&self.input)?;
        file.flush()?;
        Ok(file.into_temp_path())
    }
}

fn takes_over(state_dir: &Path, handed: &Path) -> Vec<OsString> {
    vec![
        "--state-dir".into(),
        state_dir.into(),
        "mcp".into(),
        "--takes-over".into(),
        handed.into(),
    ]
}

fn starts(build: &Path, state_dir: &Path, handed: &Path, limit: Duration) -> Result<(), String> {
    let mut only_starts = takes_over(state_dir, handed);
    only_starts.push("--start-only".into());
    match os::run(build, &only_starts, limit) {
        Ok(ran) if ran.succeeded() => Ok(()),
        Ok(ran) => Err(ran.stderr.trim().to_owned()),
        Err(error) => Err(error.why()),
    }
}

pub fn answers(
    build: &Path,
    state_dir: &Path,
    limit: Duration,
    now: Timestamp,
) -> Result<(), String> {
    let nothing = HandedOver {
        servers: Vec::new(),
        started: Vec::new(),
        waited: Vec::new(),
        served_until: now,
        refusal_if_not_served: Value::Null,
        instructions_unheard: false,
        codex_thread: None,
        input: Vec::new(),
    };
    let handed = nothing
        .write(state_dir)
        .map_err(|error| format!("{error:#}"))?;
    starts(build, state_dir, &handed, limit)
}

pub struct NextServer {
    pub build: PathBuf,
    state_dir: PathBuf,
    handed: tempfile::TempPath,
}

impl NextServer {
    pub fn first_that_starts(
        builds: &[PathBuf],
        state_dir: &Path,
        handed: &HandedOver,
    ) -> anyhow::Result<Option<NextServer>> {
        if builds.is_empty() {
            return Ok(None);
        }
        let handed = handed.write(state_dir)?;
        for build in builds {
            let Err(why) = starts(build, state_dir, &handed, START_LIMIT) else {
                return Ok(Some(NextServer {
                    build: build.clone(),
                    state_dir: state_dir.to_path_buf(),
                    handed,
                }));
            };
            tracing::info!(
                name: "mcp.build_passed_over",
                build = %build.display(),
                why,
                "mcp.build_passed_over"
            );
        }
        Ok(None)
    }

    pub fn of_the_run(state_dir: &Path, handed: &HandedOver) -> anyhow::Result<Option<NextServer>> {
        let mut passed_over = BTreeSet::new();
        for look in 0..LOOKS_FOR_THE_RUNS_COPY {
            if look > 0 {
                std::thread::sleep(BETWEEN_LOOKS);
            }
            let mut copies = crate::run_image::copies_newest_first(state_dir);
            copies.retain(|copy| !passed_over.contains(copy));
            let next = NextServer::first_that_starts(&copies, state_dir, handed)?;
            if next.is_some() {
                return Ok(next);
            }
            passed_over.extend(copies);
        }
        Ok(None)
    }

    pub fn replace_this_process(self) -> std::io::Error {
        crate::logging::flush_the_log();
        Command::new(&self.build)
            .args(takes_over(&self.state_dir, &self.handed))
            .exec()
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use serde_json::json;

    use super::{HandedOver, StartedBefore, WaitedBefore};

    #[test]
    fn what_is_handed_over_is_read_back_whole_with_its_input_byte_for_byte() {
        let state = tempfile::tempdir().unwrap();
        let handed = HandedOver {
            servers: vec![String::from("0a"), String::from("0b")],
            started: vec![StartedBefore {
                run: String::from("build"),
                job: 7,
            }],
            waited: vec![WaitedBefore {
                job: String::from("test"),
                target: Some(String::from("-p small --lib")),
                inside: Some(5),
                of_step: Some(3),
                since: Timestamp::UNIX_EPOCH,
            }],
            served_until: Timestamp::UNIX_EPOCH,
            refusal_if_not_served: json!({"id": "x\ny"}),
            instructions_unheard: true,
            codex_thread: Some(String::from("a-thread")),
            input: b"one\ntwo\n\xe2\x82".to_vec(),
        };
        let path = handed.write(state.path()).unwrap();
        assert_eq!(HandedOver::read(&path).unwrap(), handed);
        std::fs::write(&path, "{}\n").unwrap();
        let refused = HandedOver::read(&path).unwrap_err().to_string();
        assert!(refused.contains("is not what this wf build is handed"));
    }
}
