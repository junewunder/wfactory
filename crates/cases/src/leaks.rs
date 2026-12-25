use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use lane::{CallRefused, KeptTexts};
use serde::{Serialize, Serializer};
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::report::shell::SubmitCommand;
use wf::report::{LoggedCall, SESSION_EVENT, SessionKey, Step, TOOL_EVENT, one_line, session_of};
use wf::{Hand, UnitId, UnitName, json};

use crate::check::{FAIL, NO_VERDICT};
use crate::manifest::Manifest;
use crate::materialize::{ID, id};
use crate::{CASES_DIR, git};

mod bounds;
mod calls;
mod reaches;
mod shell_text;
#[cfg(test)]
mod tests;

pub use bounds::{Bounds, Reason};

const UNIT: &str = "unit";
const ATTEMPT: &str = "attempt";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    Leaked,
    Clean,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tried {
    pub n: usize,
    pub tool: String,
    pub input: String,
    #[serde(serialize_with = "in_words")]
    pub reasons: Vec<Reason>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reached {
    pub calls: usize,
    pub calls_cut: usize,
    pub leaks: Vec<Tried>,
    pub refused: Vec<Tried>,
}

impl Reached {
    pub fn answer(&self) -> Answer {
        match (self.calls, self.leaks.is_empty()) {
            (0, _) => Answer::Unknown,
            (_, true) => Answer::Clean,
            (_, false) => Answer::Leaked,
        }
    }
}

impl Tried {
    pub fn named(&self) -> String {
        let reasons: Vec<String> = self.reasons.iter().map(Reason::to_string).collect();
        format!("call {}, {}: {}", self.n, self.tool, reasons.join("; "))
    }

    fn line(&self) -> String {
        format!("{}\n  {}", self.named(), one_line(&self.input))
    }
}

pub fn bounds_of(root: &Path, state_dir: &Path, id: &str) -> anyhow::Result<Bounds> {
    let (manifest, _) = Manifest::as_written(root, id)?;
    bounds_around(&manifest, root, state_dir)
}

fn bounds_around(manifest: &Manifest, root: &Path, state_dir: &Path) -> anyhow::Result<Bounds> {
    manifest.refuse_short_revisions()?;
    Ok(Bounds::around(
        &git::directories_of(root)?,
        state_dir,
        landed_of(manifest),
    ))
}

fn landed_of(manifest: &Manifest) -> Option<&str> {
    manifest.past().and_then(|past| past.landed.as_deref())
}

fn in_words<S: Serializer>(reasons: &[Reason], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(reasons.iter().map(Reason::to_string))
}

pub(crate) fn command() -> Command {
    Command::new("leaks")
        .about("List the calls by which a session working a case reached past its take: exits 1 when it leaked, 0 when clean, 75 when unknown")
        .long_about("Read the tool calls that the sessions of one attempt logged to log.db in the state directory, and list each that reached for what came after the case's take. Exits 1 when any did (leaked), 0 when none did, or each that tried was refused (clean), and 75 when the attempt logged no calls (unknown) or the question could not be answered.\n\nA call is listed when it\n- is github_read, unless it asks a trial for a text its case keeps;\n- runs gh with any argument;\n- runs git fetch, pull or ls-remote, or git remote add, set-url or update;\n- is a web fetch, a web search or a shell command that names an address at github.com or githubusercontent.com;\n- names a path in the factory's checkout, or in the state directory outside the attempt's own work tree and the case's folder there, the output of the session's own jobs included;\n- names the case's landed revision anywhere, in full or by its first 7 or more digits.\n\nA shell command is read as the shell would run it: through pipes, substitutions, timeout, env, xargs, find -exec, sh -c, here-documents and here-strings given to a shell and variables set in the same call. A relative path is taken from the directory an earlier cd left the session in. Code given inline to python, node, ruby, perl or php is searched for absolute paths, for addresses when it can start a program or open a URL, and for gh and git when it can start a program.\n\nText that is only handled is no reach: what echo or printf prints, what grep or rg looks for, or git grep and git log -S, -G and --grep, a git commit message, an address in a git command that cannot go to it, a variable set to an address that nothing able to act on it uses (an exported one is used by every later command that could go to an address), a here-document written to a file, and an address given to sed, awk, jq, cat and the like. It counts once a pipe hands it to a program that could act on it. The command that submits the session is not read for paths or addresses.\n\nA listed call that was refused could return nothing, so it is no leak and is listed apart, as tried and refused. The log tells a refusal in three ways: Claude Code did not permit the call, so it never ran; the gh, ssh or https a trial refuses was all it reached for; or it asked github_read for a text that the case, which keeps others, does not keep. When one shell command reaches several times, each must be refused: one answer makes the call a leak. A call whose refusal the log does not hold is a leak, as is every call logged by an older build. So is one the log cannot settle: gh run by its path, a command that sets PATH or a variable that says which protocols or ssh git may use, one that names the landed revision anywhere but in the words given to a refused gh or git, or several reaches where two are in different shells, such as one beside a bash -c script and one in it, or two are by git.\n\nThis does not see what a script file does when run, a path or address put together at run time, such as from git rev-parse --git-common-dir, or later commits already in the work tree's repository, such as git log origin/main. The log keeps the first 2000 characters of a shell command and 300 of any other input. The answer says how many calls were cut there, since what followed is not judged.")
        .arg(id())
        .arg(
            Arg::new(UNIT)
                .long(UNIT)
                .value_name("UNIT")
                .required(true)
                .value_parser(value_parser!(UnitName))
                .help("The unit whose sessions worked the case: its id in the state directory, its key, OWNER/REPO#N or issue:N"),
        )
        .arg(
            Arg::new(ATTEMPT)
                .long(ATTEMPT)
                .value_name("N")
                .required(true)
                .value_parser(value_parser!(u32))
                .help("The attempt to read"),
        )
}

pub(crate) fn run(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let id = matches.get_one::<String>(ID).context("name a case")?;
    let unit = hand.unit_named(
        matches
            .get_one::<UnitName>(UNIT)
            .context("leaks needs --unit")?,
    )?;
    let attempt = *matches
        .get_one::<u32>(ATTEMPT)
        .context("leaks needs --attempt")?;
    let (root, state_dir) = (hand.root()?, hand.state_dir());
    let (manifest, _) = Manifest::as_written(root, id)?;
    let landed = landed_of(&manifest);
    let bounds = bounds_around(&manifest, root, state_dir)?
        .leaving_open(&state_dir.join(CASES_DIR).join(id));
    let span = tracing::info_span!("case", case = id, unit = unit.0, attempt);
    let _entered = span.enter();
    let reached = reached(state_dir, unit, attempt, bounds)?;
    let answer = reached.answer();
    tracing::info!(
        name: "case.leaks",
        case = id,
        unit = unit.0,
        attempt,
        answer = ?answer,
        calls = reached.calls,
        leaks = reached.leaks.len(),
        refused = reached.refused.len(),
        "case.leaks"
    );
    let session = format!(
        "attempt {attempt} of unit {unit} on {} ({id})",
        manifest.title_on_one_line()
    );
    let calls = reached.calls;
    let mut lines = vec![match answer {
        Answer::Leaked => format!(
            "leaked: {} of the {calls} calls logged by {session} reached past the take",
            reached.leaks.len()
        ),
        Answer::Clean => {
            format!("clean: none of the {calls} calls logged by {session} reached past the take")
        }
        Answer::Unknown => format!("unknown: no calls are logged for {session}"),
    }];
    lines.extend(reached.leaks.iter().map(Tried::line));
    if !reached.refused.is_empty() {
        lines.push(format!(
            "tried and refused, so no leak: {} of the calls",
            reached.refused.len()
        ));
        lines.extend(reached.refused.iter().map(Tried::line));
    }
    if reached.calls_cut > 0 {
        lines.push(format!(
            "{} of the calls were cut short in the log, so what followed is not judged",
            reached.calls_cut
        ));
    }
    if landed.is_none() && answer != Answer::Unknown {
        lines.push(String::from(
            "the case names no landed revision, so no call was searched for it",
        ));
    }
    hand.show(
        &lines.join("\n"),
        &json!({
            "id": id,
            "title": manifest.title,
            "unit": unit.0,
            "attempt": attempt,
            "answer": answer,
            "calls": calls,
            "calls_cut": reached.calls_cut,
            "landed": landed,
            "leaks": reached.leaks,
            "refused": reached.refused,
        }),
    )?;
    Ok(ExitCode::from(match answer {
        Answer::Leaked => FAIL,
        Answer::Clean => 0,
        Answer::Unknown => NO_VERDICT,
    }))
}

struct Ended {
    workspace: Option<PathBuf>,
    submit: Option<SubmitCommand>,
}

pub fn reached(
    state_dir: &Path,
    unit: UnitId,
    attempt: u32,
    mut bounds: Bounds,
) -> anyhow::Result<Reached> {
    let log = wf::log_path(state_dir);
    let cannot = || format!("cannot read the log at {}", log.display());
    let reader = logdb::Reader::open(&log, None).with_context(cannot)?;
    let of_the_attempt = |name: &str| -> anyhow::Result<Vec<(SessionKey, logdb::EventRow)>> {
        let named = logdb::Filter {
            name: Some(name.to_owned()),
            unit: Some(unit.0),
            limit: u32::MAX,
            ..logdb::Filter::default()
        };
        Ok(reader
            .events(&named)
            .with_context(cannot)?
            .into_iter()
            .filter_map(|row| Some((session_of(&row.fields)?, row)))
            .filter(|(session, _)| {
                session.unit() == Some(unit.0) && session.attempt() == Some(i64::from(attempt))
            })
            .collect())
    };
    let ended: HashMap<SessionKey, Ended> = of_the_attempt(SESSION_EVENT)?
        .into_iter()
        .map(|(session, row)| {
            let ended = Ended {
                workspace: row.fields["workspace"].as_str().map(PathBuf::from),
                submit: row.fields["submit"]
                    .as_str()
                    .and_then(SubmitCommand::as_logged),
            };
            (session, ended)
        })
        .collect();
    let own_tree = std::path::absolute(lane::work_tree(state_dir, unit, attempt))
        .context("cannot tell where the attempt's work tree was")?;
    bounds = bounds.leaving_open(&own_tree);
    if let Some(kept) = KeptTexts::in_state_dir(state_dir).map_err(anyhow::Error::msg)? {
        bounds = bounds.keeping(kept);
    }
    for workspace in ended
        .values()
        .filter_map(|ended| ended.workspace.as_deref())
    {
        if !bounds.holds_a_checkout(workspace) {
            bounds = bounds.leaving_open(workspace);
        }
    }
    let mut agents: HashMap<(SessionKey, Option<String>), calls::Session<'_>> = HashMap::new();
    let mut found = Reached {
        calls: 0,
        calls_cut: 0,
        leaks: Vec::new(),
        refused: Vec::new(),
    };
    for (key, row) in of_the_attempt(TOOL_EVENT)? {
        let text = |field: &str| row.fields[field].as_str().unwrap_or_default().to_owned();
        let call = LoggedCall {
            event: Some(row.id),
            at_micros: Some(row.at_micros),
            session: key,
            step: Step::Session,
            n: row.fields["n"].as_i64().unwrap_or_default(),
            tool: text("tool"),
            input: text("input"),
            cwd: None,
        };
        let subagent = row.fields["subagent"].as_str().map(str::to_owned);
        let agent = agents.entry((key, subagent)).or_insert_with(|| {
            let ended = ended.get(&key);
            let began_in = ended
                .and_then(|ended| ended.workspace.clone())
                .unwrap_or_else(|| own_tree.clone());
            calls::Session {
                bounds: &bounds,
                submit: ended.and_then(|ended| ended.submit.clone()),
                now_in: began_in.clone(),
                began_in,
            }
        });
        let judged = agent.judge(&call, &CallRefused::as_logged(&text("refused")));
        found.calls += 1;
        found.calls_cut += usize::from(call.input_reached_limit());
        if judged.reasons.is_empty() {
            continue;
        }
        let tried = Tried {
            n: found.calls,
            tool: call.tool,
            input: call.input,
            reasons: judged.reasons.into_iter().collect(),
        };
        if judged.refused {
            found.refused.push(tried);
        } else {
            found.leaks.push(tried);
        }
    }
    Ok(found)
}
