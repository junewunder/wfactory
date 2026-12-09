use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::check::RunCheck;
use crate::gather::{Gathered, read_first_section};
use crate::submit::Submitted;
use crate::tools::{READ_INPUTS_TOOL, RUN_CHECK_TOOL, SUBMIT_TOOL, served_name};
use crate::wait::{Launch, Watch, ended_in_words};
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub prompt: String,
    pub time_limit: SignedDuration,
    pub memory_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_needed: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<String>,
    pub may_run: Vec<RunCheck>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_first: Vec<Gathered>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silent_after: Option<SignedDuration>,
}

impl Ask {
    pub fn silence_limit(&self) -> SignedDuration {
        self.silent_after.unwrap_or(DEFAULT_SILENT_AFTER)
    }
}

pub const DEFAULT_SILENT_AFTER: SignedDuration = SignedDuration::from_mins(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    commit: String,
}

impl Candidate {
    pub fn commit(&self) -> &str {
        &self.commit
    }

    pub(crate) fn of(commit: String) -> Candidate {
        Candidate { commit }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Done {
        candidate: Candidate,
        report: String,
    },
    Cant {
        why: String,
    },
    Needs {
        question: String,
    },
    HandsBack {
        why: String,
    },
    Silent,
    Lost {
        how: String,
    },
}

impl Said {
    pub fn name(&self) -> &'static str {
        match self {
            Said::Done { .. } => "done",
            Said::Cant { .. } => "cant",
            Said::Needs { .. } => "needs",
            Said::HandsBack { .. } => "hands_back",
            Said::Silent => "silent",
            Said::Lost { .. } => "lost",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "said", rename_all = "snake_case")]
enum SaidRecord {
    Done { commit: String, report: String },
    Cant { why: String },
    Needs { question: String },
    HandsBack { why: String },
    Silent,
    Lost { how: String },
}

impl From<SaidRecord> for Said {
    fn from(record: SaidRecord) -> Said {
        match record {
            SaidRecord::Done { commit, report } => Said::Done {
                candidate: Candidate::of(commit),
                report,
            },
            SaidRecord::Cant { why } => Said::Cant { why },
            SaidRecord::Needs { question } => Said::Needs { question },
            SaidRecord::HandsBack { why } => Said::HandsBack { why },
            SaidRecord::Silent => Said::Silent,
            SaidRecord::Lost { how } => Said::Lost { how },
        }
    }
}

impl SaidRecord {
    fn name(&self) -> &'static str {
        match self {
            SaidRecord::Done { .. } => "done",
            SaidRecord::Cant { .. } => "cant",
            SaidRecord::Needs { .. } => "needs",
            SaidRecord::HandsBack { .. } => "hands_back",
            SaidRecord::Silent => "silent",
            SaidRecord::Lost { .. } => "lost",
        }
    }

    fn text(&self) -> &str {
        match self {
            SaidRecord::Done { report: text, .. }
            | SaidRecord::Cant { why: text }
            | SaidRecord::Needs { question: text }
            | SaidRecord::HandsBack { why: text }
            | SaidRecord::Lost { how: text } => text,
            SaidRecord::Silent => "",
        }
    }

    fn ended_in_words(&self) -> String {
        match self.text() {
            "" => String::from(self.name()),
            text => format!("{}: {text}", self.name()),
        }
    }
}

pub fn left_work_message(
    task: tracker::TaskId,
    title: &str,
    attempt: u32,
    how_it_ended: &str,
) -> String {
    format!("task {task}: {title}\n\nWork left by attempt {attempt}, {how_it_ended}.")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SessionRecord {
    #[serde(flatten)]
    said: SaidRecord,
    job: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kept: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousAttempt {
    pub attempt: u32,
    pub said: &'static str,
    pub text: String,
    pub kept: Option<String>,
}

impl PreviousAttempt {
    fn of(attempt: u32, record: SessionRecord) -> PreviousAttempt {
        let kept = match &record.said {
            SaidRecord::Done { commit, .. } => Some(commit.clone()),
            _ => record.kept,
        };
        PreviousAttempt {
            attempt,
            said: record.said.name(),
            text: record.said.text().to_owned(),
            kept,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEnv {
    pub submit_command: Vec<String>,
    pub may_run: Vec<RunCheck>,
    pub workspace: PathBuf,
    pub tools_command: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolCall {
    pub name: String,
    pub input: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Transcript {
    pub cost_micro_usd: Option<u64>,
    pub turns: Option<u32>,
    pub duration_ms: Option<u64>,
    pub tools: Vec<ToolCall>,
}

#[derive(Debug, Clone, Copy)]
pub struct SessionEnded<'a> {
    pub task: tracker::TaskId,
    pub attempt: u32,
    pub job: jobs::JobId,
    pub workspace: &'a Path,
    pub submit_command: &'a [String],
    pub said: &'a Said,
    pub transcript: &'a Transcript,
}

pub fn log_session_ended(ended: &SessionEnded<'_>) {
    let transcript = ended.transcript;
    tracing::info!(
        name: "session.ended",
        task = ended.task.0,
        attempt = ended.attempt,
        said = ended.said.name(),
        job = ended.job.0,
        workspace = %ended.workspace.display(),
        submit = shell_join(ended.submit_command),
        cost_micro_usd = transcript.cost_micro_usd,
        turns = transcript.turns,
        duration_ms = transcript.duration_ms,
        tool_calls = transcript.tools.len(),
        "session.ended"
    );
    for (n, tool) in transcript.tools.iter().enumerate() {
        tracing::debug!(
            name: "session.tool",
            task = ended.task.0,
            attempt = ended.attempt,
            job = ended.job.0,
            n,
            tool = tool.name,
            input = tool.input,
            "session.tool"
        );
    }
}

pub trait Worker {
    fn command(&self, prompt: &str, env: &SessionEnv) -> Vec<String>;
    fn read(&self, output: &Path) -> Transcript;
    fn hear(&self, _line: &str, _open_calls: &mut BTreeSet<String>) {}
    fn follows_tool_calls(&self) -> bool {
        false
    }
    fn speaks_mcp(&self) -> bool {
        false
    }
}

pub const FOOTER: &str = "

---
When you are finished, end the session by running exactly one of these commands, then stop:
- `{submit} --outcome done --report \"<what you did>\"` when the work is done.
- `{submit} --outcome cant --report \"<why it cannot be done>\"` if it cannot be done.
- `{submit} --outcome needs --report \"<the question>\"` if the owner must decide something first.
- `{submit} --outcome hands-back --report \"<why>\"` if it should be tried again later.
Submitting ends the session: once you have submitted, do nothing more and stop. A session still running after it submitted is stopped.
Do not commit: the harness commits the work tree.";

pub const TOOLS_FOOTER: &str = "

---
When you are finished, end the session by calling the `submit` tool ({submit_tool}) once, then stop. Its `outcome` is one of:
- `done` when the work is done; `report` says what you did.
- `cant` if it cannot be done; `report` says why.
- `needs` if the owner must decide something first; `report` is the question.
- `hands_back` if it should be tried again later; `report` says why.
Submitting ends the session: once you have submitted, do nothing more and stop. A session still running after it submitted is stopped.
{checks}{inputs}Do not commit: the harness commits the work tree.";

pub fn shell_join(words: &[String]) -> String {
    words
        .iter()
        .map(|word| {
            let plain = !word.is_empty()
                && word.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '+' | ',' | '@')
                });
            if plain {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn prompt_with_tools_footer(prompt: &str, ask: &Ask) -> String {
    let checks = if ask.may_run.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = ask
            .may_run
            .iter()
            .map(|check| format!("`{}`", check.name))
            .collect();
        format!(
            "Before you submit, run the checks with the `run_check` tool ({}): it runs the exact command the harness checks the work with, as a job of its own under its time limit. A check may take long: `run_check` waits a while and may answer that the check is still running, and then you call `run_check` again with the same check to keep waiting for that same run. Do not run a check in the background in Bash or poll it with sleep. Checks: {}.\n",
            served_name(RUN_CHECK_TOOL),
            names.join(", ")
        )
    };
    let inputs = if ask.read_first.is_empty() {
        String::new()
    } else {
        format!(
            "The `read_inputs` tool ({}) returns every gathered input in one call.\n",
            served_name(READ_INPUTS_TOOL)
        )
    };
    format!(
        "{prompt}{}",
        TOOLS_FOOTER
            .replace("{submit_tool}", &served_name(SUBMIT_TOOL))
            .replace("{checks}", &checks)
            .replace("{inputs}", &inputs)
    )
}

pub fn prompt_with_footer(prompt: &str, submit_command: &[String]) -> String {
    format!(
        "{prompt}{}",
        FOOTER.replace("{submit}", &shell_join(submit_command))
    )
}

pub const WF_STATE_DIR: &str = "WF_STATE_DIR";
pub const WF_TASK: &str = "WF_TASK";
pub const WF_ATTEMPT: &str = "WF_ATTEMPT";
pub const WF_EFFECT: &str = "WF_EFFECT";
pub const WF_PROMPT_FILE: &str = "WF_PROMPT_FILE";
pub const WF_SUBMIT: &str = "WF_SUBMIT";
pub const PROMPTS_DIR: &str = "prompts";

impl Cx<'_> {
    pub fn session(&mut self, workspace: &Workspace, ask: &Ask) -> Result<Said, Stop> {
        let record: SessionRecord = self.step("session", ask, |cx, in_flight| {
            cx.run_session(workspace, ask, in_flight)
        })?;
        Ok(record.said.into())
    }

    pub fn previous_attempt(&self) -> Result<Option<PreviousAttempt>, Stop> {
        let latest: Option<(i64, u32, String)> = self
            .store
            .sql()
            .query_row(
                "SELECT id, attempt, result FROM effect
                 WHERE task = ?1 AND attempt < ?2 AND kind = 'session' AND result IS NOT NULL
                 ORDER BY attempt DESC, seq DESC LIMIT 1",
                params![self.task.id.0, self.attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(Error::from)?;
        let Some((effect, attempt, result)) = latest else {
            return Ok(None);
        };
        let record: SessionRecord = serde_json::from_str(&result).map_err(|_| Error::Corrupt {
            effect,
            column: "result",
            value: result.clone(),
        })?;
        Ok(Some(PreviousAttempt::of(attempt, record)))
    }

    fn run_session(
        &mut self,
        workspace: &Workspace,
        ask: &Ask,
        in_flight: crate::journal::InFlight,
    ) -> Result<SessionRecord, Stop> {
        let job = match self.found_by_tag(in_flight.seq)? {
            Some(job) => job,
            None => {
                let tools_command = self
                    .settings
                    .tools_command
                    .clone()
                    .filter(|_| self.worker.speaks_mcp());
                let asked = format!("{}{}", ask.prompt, read_first_section(&ask.read_first));
                let prompt = match tools_command {
                    Some(_) => prompt_with_tools_footer(&asked, ask),
                    None => prompt_with_footer(&asked, &self.settings.submit_command),
                };
                let env = SessionEnv {
                    submit_command: self.settings.submit_command.clone(),
                    may_run: ask.may_run.clone(),
                    workspace: workspace.path.clone(),
                    tools_command,
                };
                let command = self.worker.command(&prompt, &env);
                let prompt_file = self.write_prompt(in_flight.seq, &prompt)?;
                let vars = BTreeMap::from([
                    (
                        String::from(WF_STATE_DIR),
                        self.state_dir.to_string_lossy().into_owned(),
                    ),
                    (String::from(WF_TASK), self.task.id.to_string()),
                    (String::from(WF_ATTEMPT), self.attempt.to_string()),
                    (String::from(WF_EFFECT), in_flight.effect.to_string()),
                    (
                        String::from(WF_PROMPT_FILE),
                        prompt_file.to_string_lossy().into_owned(),
                    ),
                    (
                        String::from(WF_SUBMIT),
                        shell_join(&self.settings.submit_command),
                    ),
                ]);
                self.launch(
                    in_flight.seq,
                    Launch {
                        command,
                        dir: &workspace.path,
                        env: vars,
                        memory_max: ask.memory_max,
                        memory_needed: ask.memory_needed,
                        slots: ask.slots.clone(),
                    },
                )?
            }
        };
        let waited = self.wait(
            job.id,
            ask.time_limit,
            Some(Watch {
                effect: in_flight.effect,
                checks: &ask.may_run,
                silent_after: ask.silence_limit(),
            }),
        )?;
        let submitted = self.submission(in_flight.effect)?;
        let said = match submitted {
            Some((Submitted::Done, report)) => {
                let git = self.git();
                let message = format!("{}\n\n{report}", self.commit_subject());
                git.commit_all(&workspace.path, &message)
                    .map_err(Error::from)?;
                SaidRecord::Done {
                    commit: git.head(&workspace.path).map_err(Error::from)?,
                    report,
                }
            }
            Some((Submitted::Cant, why)) => SaidRecord::Cant { why },
            Some((Submitted::Needs, question)) => SaidRecord::Needs { question },
            Some((Submitted::HandsBack, why)) => SaidRecord::HandsBack { why },
            None if waited.silent => SaidRecord::Silent,
            None if !waited.timed_out
                && waited
                    .job
                    .ending
                    .as_ref()
                    .is_some_and(jobs::Ending::succeeded) =>
            {
                SaidRecord::Silent
            }
            None => SaidRecord::Lost {
                how: ended_in_words(&waited, ask.time_limit),
            },
        };
        let kept = match &said {
            SaidRecord::Done { .. } => None,
            left => self.keep_left_work(workspace, &left.ended_in_words())?,
        };
        let record = SessionRecord {
            said,
            job: waited.job.id.0,
            kept,
        };
        self.log_session(&record, &waited.job);
        Ok(record)
    }

    pub(crate) fn commit_subject(&self) -> String {
        format!("task {}: {}", self.task.id, self.task.title)
    }

    fn keep_left_work(&self, workspace: &Workspace, ended: &str) -> Result<Option<String>, Error> {
        let git = self.git();
        let message = left_work_message(
            self.task.id,
            &self.task.title,
            self.attempt,
            &format!("whose session ended {ended}"),
        );
        git.commit_all(&workspace.path, &message)?;
        let head = git.head(&workspace.path)?;
        Ok((head != workspace.head).then_some(head))
    }

    fn write_prompt(&self, seq: u32, prompt: &str) -> Result<PathBuf, Error> {
        let dir = self.state_dir.join(PROMPTS_DIR);
        std::fs::create_dir_all(&dir).map_err(|source| Error::Io {
            what: "create",
            path: dir.clone(),
            source,
        })?;
        let path = dir.join(format!("{}.txt", self.tag(seq)));
        std::fs::write(&path, prompt).map_err(|source| Error::Io {
            what: "write",
            path: path.clone(),
            source,
        })?;
        Ok(path)
    }

    fn submission(&self, effect: i64) -> Result<Option<(Submitted, String)>, Error> {
        let row: Option<(String, String)> = self
            .store
            .sql()
            .query_row(
                "SELECT outcome, report FROM submission WHERE effect = ?1",
                params![effect],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        row.map(|(outcome, report)| {
            Submitted::from_stored(&outcome)
                .map(|outcome| (outcome, report))
                .ok_or(Error::Corrupt {
                    effect,
                    column: "submission.outcome",
                    value: outcome,
                })
        })
        .transpose()
    }

    fn log_session(&self, record: &SessionRecord, job: &jobs::Job) {
        let transcript = self.worker.read(&job.spec.output);
        log_session_ended(&SessionEnded {
            task: self.task.id,
            attempt: self.attempt,
            job: job.id,
            workspace: &job.spec.dir,
            submit_command: &self.settings.submit_command,
            said: &record.said.clone().into(),
            transcript: &transcript,
        });
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::{Ask, prompt_with_footer, prompt_with_tools_footer, shell_join};
    use crate::check::RunCheck;

    #[test]
    fn the_tools_footer_names_the_submit_tool_each_outcome_and_the_checks_by_name() {
        let mut ask = Ask {
            prompt: String::from("Fix it."),
            time_limit: SignedDuration::from_mins(10),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: vec![RunCheck {
                name: String::from("tests"),
                command: vec![String::from("cargo"), String::from("test")],
                time_limit: SignedDuration::from_mins(5),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
            }],
            read_first: Vec::new(),
            silent_after: None,
        };
        let prompt = prompt_with_tools_footer("Fix it.", &ask);
        assert!(prompt.starts_with("Fix it.\n\n---\n"), "{prompt}");
        assert!(prompt.contains("calling the `submit` tool (mcp__wf__submit) once"));
        for outcome in ["`done`", "`cant`", "`needs`", "`hands_back`"] {
            assert!(prompt.contains(outcome), "{outcome}: {prompt}");
        }
        assert!(prompt.contains("`run_check` tool (mcp__wf__run_check)"));
        assert!(prompt.contains("Checks: `tests`."));
        assert!(
            prompt.contains("may answer that the check is still running"),
            "{prompt}"
        );
        assert!(
            prompt.contains("call `run_check` again with the same check to keep waiting"),
            "{prompt}"
        );
        assert!(prompt.contains("poll it with sleep"), "{prompt}");
        assert!(prompt.contains("Submitting ends the session"), "{prompt}");
        assert!(!prompt.contains("--outcome"));
        assert!(!prompt.contains('{'), "{prompt}");
        ask.may_run.clear();
        let bare = prompt_with_tools_footer("Fix it.", &ask);
        assert!(!bare.contains("run_check"), "{bare}");
        assert!(!bare.contains("read_inputs"), "{bare}");
        assert!(bare.ends_with("Do not commit: the harness commits the work tree."));
    }

    #[test]
    fn the_footer_names_the_submit_command_as_a_shell_would_read_it() {
        let words = vec![String::from("/opt/my tools/wf"), String::from("submit")];
        assert_eq!(shell_join(&words), "'/opt/my tools/wf' submit");
        let prompt = prompt_with_footer("Fix it.", &words);
        assert!(prompt.starts_with("Fix it.\n\n---\n"), "{prompt}");
        assert!(
            prompt
                .contains("`'/opt/my tools/wf' submit --outcome done --report \"<what you did>\"`")
        );
        assert!(prompt.contains("--outcome hands-back"));
        assert!(prompt.contains("Submitting ends the session"), "{prompt}");
        assert!(prompt.contains("Do not commit: the harness commits the work tree."));
        assert!(!prompt.contains("{submit}"));
    }

    #[test]
    fn a_quote_inside_a_word_survives() {
        assert_eq!(shell_join(&[String::from("it's")]), "'it'\\''s'");
        assert_eq!(shell_join(&[String::new()]), "''");
    }
}
