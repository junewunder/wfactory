use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Seek};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::program::needed_by;
use super::{Finding, Here, Stands};
use crate::install::{MCP_JSON, MCP_SERVER, session_entry};
use crate::mcp::{PROTOCOL_VERSIONS, Served, Server, send};

pub(super) const ABOUT: &str = "session";
const DEFAULT_LIMIT: Duration = Duration::from_secs(30);
const BARE_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";
const MAX_REPLY: u64 = 8 * 1024 * 1024;
const CHECK_PROGRAMS: &str = "wf/checkPrograms";
const FIX_LAUNCHER: &str =
    "check the wf command and arguments in .mcp.json and send launcher messages to stderr";

pub(super) struct Session;

#[derive(Deserialize)]
struct Entry {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Checks {
    names: Vec<String>,
    broken: Vec<(String, String)>,
    unknown: Vec<String>,
}

impl Checks {
    fn look_up(
        checks: &[lane::OwnerCheck],
        top: &Path,
        runner: Option<&dyn os::Os>,
        env: &BTreeMap<String, String>,
    ) -> Checks {
        let path = runner
            .and_then(|os| os.path_for_a_job(env).path)
            .or_else(|| env.get(os::PATH).cloned());
        let mut found = Checks::default();
        for check in checks {
            found.names.push(check.run.name.clone());
            let who = format!("the check {}", check.run.name);
            let programs = needed_by(&check.run.command, path.as_deref());
            for why in programs.not_told {
                found.unknown.push(format!("{who}: {why}"));
            }
            for needed in programs.needed {
                match needed.why_it_does_not_run(runner, None, top, &who) {
                    Some(Stands::Broken { evidence, .. }) => {
                        found.broken.push((needed.program, evidence))
                    }
                    Some(Stands::Unknown { evidence }) => found.unknown.push(evidence),
                    _ => {}
                }
            }
        }
        found
    }

    fn report(self, here: &Here<'_>, answer: String) -> Stands {
        let mut faults = Vec::new();
        for (program, why) in self.broken {
            let folder = here.path.as_ref().and_then(|path| {
                std::env::split_paths(path).find(|dir| {
                    !program.contains('/')
                        && os::find_program(&here.folder.join(dir).join(&program), None)
                            == os::FoundProgram::Runnable
                })
            });
            faults.push(match folder {
                Some(folder) => {
                    format!("{why}, though this shell finds it in {}", folder.display())
                }
                None => why,
            });
        }
        for check in &here.factory.owner_checks {
            if !self.names.contains(&check.run.name) {
                faults.push(format!(
                    "the server did not offer the check {}",
                    check.run.name
                ));
            }
        }
        let broken = !faults.is_empty();
        faults.extend(self.unknown);
        let evidence = format!("{answer}. {}", faults.join(". "));
        if broken {
            Stands::mended_by_hand(
                evidence,
                "check which harness the launcher starts and put each check's executable on the app's PATH",
            )
        } else if !faults.is_empty() {
            Stands::unknown(evidence)
        } else {
            Stands::working(answer)
        }
    }
}

impl Server<'_> {
    pub(crate) fn answer_doctor(&self, params: &Value, result: &mut Value) {
        if params["_meta"][CHECK_PROGRAMS] == true
            && std::env::var_os(os::DOCTOR_STATE_DIR).is_some()
            && let Served::Owner(owner) = &self.session
        {
            result["_meta"][CHECK_PROGRAMS] = json!(Checks::look_up(
                &owner.scope.may_run,
                &owner.scope.checkout,
                Some(self.os),
                &self.passed_env,
            ));
        }
    }
}

impl Finding for Session {
    fn about(&self) -> &'static str {
        ABOUT
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        let Some(top) = &here.top else {
            return vec![Stands::unknown(
                "there is no checkout to start a session in",
            )];
        };
        if here.factory.held_back().is_some() || here.factory.refused_file().is_err() {
            return vec![Stands::unknown(
                "the harness file cannot be used, so its server was not started",
            )];
        }
        let entry = match session_entry(top) {
            Ok(Some(entry)) => entry,
            Ok(None) => {
                return vec![Stands::unknown(format!(
                    "{MCP_JSON} names no {MCP_SERVER} server"
                ))];
            }
            Err(error) => {
                return vec![Stands::unknown(format!(
                    "cannot read the {MCP_SERVER} entry of {MCP_JSON}: {error}"
                ))];
            }
        };
        if entry.get("type").is_some_and(|kind| kind != "stdio") || entry.get("url").is_some() {
            return vec![Stands::unknown("the wf server does not use stdio")];
        }
        let entry: Entry = match serde_json::from_value(entry) {
            Ok(entry) => entry,
            Err(error) => {
                return vec![Stands::mended_by_hand(
                    format!("cannot start the wf entry of {MCP_JSON}: {error}"),
                    FIX_LAUNCHER,
                )];
            }
        };
        vec![probe(here, top, entry)]
    }
}

fn probe(here: &Here<'_>, top: &Path, entry: Entry) -> Stands {
    let limit = std::env::var("MCP_TIMEOUT")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_LIMIT);
    let mut env: BTreeMap<String, String> = os::FROM_THE_CALLER
        .into_iter()
        .chain([os::ADMISSION_DIR_ENV])
        .filter_map(|name| Some((name.to_owned(), std::env::var(name).ok()?)))
        .collect();
    env.insert(os::PATH.to_owned(), BARE_PATH.to_owned());
    env.extend(entry.env);
    let mut command = Command::new(&entry.command);
    command
        .args(&entry.args)
        .current_dir(&here.folder)
        .env_clear()
        .envs(&env);
    let started = os::call_began();
    let answer = exchange(command, limit, started);
    let took = answer
        .as_ref()
        .map_or_else(|_| started.elapsed(), |(took, _)| *took);
    let time = format!("{} ms (client limit {limit:?})", took.as_millis());
    let answer = match answer {
        Err(error) => {
            return Stands::mended_by_hand(
                format!(
                    "{} from {} after {time}: {error:#}",
                    entry.command,
                    here.folder.display()
                ),
                FIX_LAUNCHER,
            );
        }
        Ok((_, None)) => {
            return Stands::mended_by_hand(
                format!("{} was too slow for the client after {time}", entry.command),
                "build the harness before starting the app, or raise its startup timeout",
            );
        }
        Ok((_, Some(answer))) => answer,
    };
    let tools = if answer.names.is_empty() {
        String::from("none")
    } else {
        answer.names.join(", ")
    };
    let evidence = format!("tools/list in {time}, tools: {tools}");
    if answer.names.is_empty() || answer.stand_in.is_some() {
        return Stands::mended_by_hand(
            evidence,
            answer
                .stand_in
                .unwrap_or_else(|| String::from("start a harness that offers tools here")),
        );
    }
    let checks = answer.checks.unwrap_or_else(|| {
        env.extend(here.factory.env.iter().cloned());
        env.extend(here.factory.planned_env.clone());
        Checks::look_up(&here.factory.owner_checks, top, here.os(), &env)
    });
    checks.report(here, evidence)
}

struct Answer {
    names: Vec<String>,
    stand_in: Option<String>,
    checks: Option<Checks>,
}

fn exchange(
    mut command: Command,
    limit: Duration,
    started: std::time::Instant,
) -> anyhow::Result<(Duration, Option<Answer>)> {
    let state = tempfile::tempdir()?;
    let errors = tempfile::tempfile()?;
    let mut child = command
        .env(lane::WF_STATE_DIR, state.path())
        .env(os::DOCTOR_STATE_DIR, state.path())
        .env(os::OTHER_FACTORIES_ENV, os::OTHER_FACTORIES_UNNAMED)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(errors.try_clone()?)
        .spawn()
        .context("cannot start the server")?;
    let span = tracing::info_span!("doctor.session", pid = child.id());
    let _entered = span.enter();
    let input = child.stdin.take();
    let output = child.stdout.take();
    let reply = crate::status::within(limit.saturating_sub(started.elapsed()), move || {
        let input = input.context("cannot write to the server")?;
        let output = output.context("cannot read from the server")?;
        ask(input, BufReader::new(output.take(MAX_REPLY)))
    });
    let took = started.elapsed();
    let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
    child.wait()?;
    let Some(reply) = reply.filter(|_| took <= limit) else {
        return Ok((took, None));
    };
    let answer = reply.with_context(|| {
        let mut errors = errors;
        let mut text = String::new();
        let _ = errors.rewind();
        let _ = errors.take(2048).read_to_string(&mut text);
        format!("the server did not answer correctly. {}", text.trim())
    })?;
    Ok((took, Some(answer)))
}

fn ask(mut input: impl std::io::Write, mut output: impl BufRead) -> anyhow::Result<Answer> {
    send(
        &mut input,
        &json!({
            "jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":PROTOCOL_VERSIONS[0],"capabilities":{},
                "clientInfo":{"name":"doctor","version":env!("CARGO_PKG_VERSION")}
            }
        }),
    )?;
    let initialized = reply(&mut output, 1, "initialize")?;
    let stand_in = (initialized["serverInfo"]["version"] == "stand-in").then(|| {
        initialized["instructions"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    });
    send(
        &mut input,
        &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )?;
    send(
        &mut input,
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":{(CHECK_PROGRAMS):true}}
        }),
    )?;
    let list = reply(&mut output, 2, "tools/list")?;
    let tools = list["tools"]
        .as_array()
        .context("tools/list gave no list of tools")?;
    let names = tools
        .iter()
        .map(|tool| {
            tool["name"]
                .as_str()
                .map(str::to_owned)
                .context("tools/list gave a tool without a name")
        })
        .collect::<anyhow::Result<_>>()?;
    let checks = list["_meta"]
        .get(CHECK_PROGRAMS)
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()?;
    Ok(Answer {
        names,
        stand_in,
        checks,
    })
}

fn reply(output: &mut impl BufRead, id: u32, method: &str) -> anyhow::Result<Value> {
    loop {
        let mut line = String::new();
        ensure!(
            output.read_line(&mut line)? > 0,
            "stdout ended before the {method} reply"
        );
        let message: Value = serde_json::from_str(&line).with_context(|| {
            format!(
                "unexpected stdout before the {method} reply: {:?}",
                line.trim_end()
            )
        })?;
        ensure!(
            message["jsonrpc"] == "2.0",
            "expected JSON-RPC for {method}, got {message}"
        );
        if message.get("id").is_none() && message["method"].is_string() {
            continue;
        }
        ensure!(
            message["id"] == id,
            "expected reply {id} to {method}, got {message}"
        );
        if let Some(error) = message.get("error") {
            bail!("{method} failed: {error}");
        }
        ensure!(message["result"].is_object(), "{method} returned no result");
        return Ok(message["result"].clone());
    }
}
