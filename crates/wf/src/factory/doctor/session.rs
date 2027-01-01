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

use super::fix::Fix;
use super::program::{is_variable_name, needed_by};
use super::{Finding, Here, Stands};
use crate::install::{BUILD_AGAIN_TOOL, MCP_JSON, MCP_SERVER, PinnedServer, session_entry};
use crate::mcp::{PROTOCOL_VERSIONS, Served, Server, send};

pub(super) const ABOUT: &str = "session";
const DEFAULT_LIMIT: Duration = Duration::from_secs(30);
const BARE_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";
const MAX_REPLY: u64 = 8 * 1024 * 1024;
const CHECK_PROGRAMS: &str = "wf/checkPrograms";
const FIX_LAUNCHER: &str =
    "check the wf command and arguments in .mcp.json and send launcher messages to stderr";

pub(super) struct Session;

pub(super) enum Remedy {
    Shared,
    Private(Fix),
}

impl Remedy {
    fn breaks(&self, evidence: String, of_a_shared_one: &str) -> Stands {
        match self {
            Remedy::Shared => Stands::mended_by_hand(evidence, of_a_shared_one),
            Remedy::Private(fix) => Stands::Broken {
                evidence,
                fix: fix.clone(),
            },
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Entry {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

impl Entry {
    fn expand(&mut self, env: &BTreeMap<String, String>) -> Result<(), String> {
        for text in std::iter::once(&mut self.command)
            .chain(&mut self.args)
            .chain(self.env.values_mut())
        {
            *text = expanded(text, env)?;
        }
        Ok(())
    }
}

fn expanded(mut rest: &str, env: &BTreeMap<String, String>) -> Result<String, String> {
    let mut expanded = String::new();
    while let Some((before, after)) = rest.split_once("${")
        && let Some((expression, following)) = after.split_once('}')
    {
        expanded.push_str(before);
        let (name, default) = expression
            .split_once(":-")
            .map_or((expression, None), |(name, value)| (name, Some(value)));
        if !is_variable_name(name) {
            expanded.push_str("${");
            rest = after;
            continue;
        }
        let value = env
            .get(name)
            .map(String::as_str)
            .filter(|value| default.is_none() || !value.is_empty())
            .or(default)
            .ok_or_else(|| {
                format!("the app's value of {name} in {MCP_JSON} is unknown, so the wf server was not started")
            })?;
        expanded.push_str(value);
        rest = following;
    }
    expanded.push_str(rest);
    Ok(expanded)
}

#[derive(Default, Serialize, Deserialize)]
struct Checks {
    names: Vec<String>,
    broken: Vec<(String, String)>,
    unknown: Vec<String>,
    #[serde(default)]
    serves: Option<String>,
}

impl Checks {
    fn look_up(
        checks: &[lane::OperatorCheck],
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
            let found = Checks::look_up(
                &owner.scope.may_run,
                &owner.scope.checkout,
                Some(self.os),
                &self.passed_env,
            );
            result["_meta"][CHECK_PROGRAMS] = json!(Checks {
                serves: owner.scope.checkout.to_str().map(str::to_owned),
                ..found
            });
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
        if super::private::is_all_that_was_asked_for(here, top) {
            return Vec::new();
        }
        if PinnedServer::in_checkout(top) == PinnedServer::NoEntry {
            return vec![Stands::unknown(format!(
                "{MCP_JSON} names no {MCP_SERVER} server, so none was started"
            ))];
        }
        if !here.apps.is_empty() {
            return vec![Stands::unknown(format!(
                "the server of {MCP_JSON} was not started, since --app starts the private one alone: doctor without --app starts it"
            ))];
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
        vec![probe(here, top, entry, &Remedy::Shared)]
    }
}

fn path_an_app_needs(here: &Here<'_>) -> Option<String> {
    let install = here.factory.entries().ok()?;
    install.is_on_the_path().then(|| here.path.clone())?
}

pub(super) fn is_found_without_a_shell(program: &Path) -> bool {
    os::find_program(program, Some(BARE_PATH)) == os::FoundProgram::Runnable
}

fn is_the_checkout(serves: &str, top: &Path) -> bool {
    os::where_it_is_or_would_be(Path::new(serves)) == os::where_it_is_or_would_be(top)
}

pub(super) fn probe(here: &Here<'_>, top: &Path, mut entry: Entry, remedy: &Remedy) -> Stands {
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
    let path = path_an_app_needs(here).unwrap_or_else(|| BARE_PATH.to_owned());
    env.insert(os::PATH.to_owned(), path);
    if matches!(remedy, Remedy::Shared)
        && let Err(why) = entry.expand(&env)
    {
        return Stands::unknown(why);
    }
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
            return remedy.breaks(
                format!(
                    "{} from {} after {time}: {error:#}",
                    entry.command,
                    here.folder.display()
                ),
                FIX_LAUNCHER,
            );
        }
        Ok((_, None)) => {
            return remedy.breaks(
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
    if answer.names.is_empty()
        && answer
            .stand_in
            .as_deref()
            .is_some_and(|text| text.contains("is being built"))
    {
        let build = here
            .factory
            .install()
            .map(|install| lane::shell_join(&install.build_words()))
            .unwrap_or_else(|_| String::from("cargo build --release"));
        return Stands::mended_by_hand(
            format!(
                "{evidence}. A session would have no tools until the harness finishes building. doctor ended any build it started"
            ),
            format!("run `{build}` in {} before starting the app", top.display()),
        );
    }
    if answer.names.is_empty() || answer.stand_in.is_some() {
        return match answer.stand_in.filter(|text| !text.is_empty()) {
            Some(text) => Stands::mended_by_hand(evidence, text),
            None => remedy.breaks(evidence, "start a harness that offers tools here"),
        };
    }
    let serves = answer
        .checks
        .as_ref()
        .and_then(|checks| checks.serves.clone());
    let is_private = matches!(remedy, Remedy::Private(_));
    if let Remedy::Private(fix) = remedy
        && let Some(serves) = &serves
        && !is_the_checkout(serves, top)
    {
        return Stands::Broken {
            evidence: format!(
                "{evidence}. The launcher serves {serves}, and this checkout is {}",
                top.display()
            ),
            fix: fix.clone(),
        };
    }
    let checks = answer.checks.unwrap_or_else(|| {
        env.extend(here.factory.env.iter().cloned());
        env.extend(here.factory.planned_env.clone());
        Checks::look_up(&here.factory.owner_checks, top, here.os(), &env)
    });
    match checks.report(here, evidence) {
        Stands::Working { evidence } if is_private && serves.is_none() => Stands::unknown(format!(
            "{evidence}. The wf it starts is older than this one and does not say which checkout it serves"
        )),
        Stands::Working { evidence } if is_private => {
            Stands::working(format!("{evidence}, for {}", top.display()))
        }
        stands => stands,
    }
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
    let stand_in = if initialized["serverInfo"]["version"] == "stand-in" {
        match tools.as_slice() {
            [] => initialized["instructions"].as_str(),
            [retry] if retry["name"] == BUILD_AGAIN_TOOL => retry["description"].as_str(),
            _ => None,
        }
    } else {
        None
    };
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
        stand_in: stand_in.map(str::to_owned),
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
