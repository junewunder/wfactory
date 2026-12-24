use anyhow::Context;
use serde::Serialize;

use crate::calls::StateLog;

const MAX_LISTED: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LookedWith {
    Job,
    RunCheck,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LookedInOn {
    pub job: i64,
    pub with: LookedWith,
    pub unit: Option<i64>,
    pub attempt: Option<i64>,
    pub times: usize,
}

impl LookedWith {
    fn tool(self) -> &'static str {
        match self {
            LookedWith::Job => lane::JOB_TOOL,
            LookedWith::RunCheck => lane::RUN_CHECK_TOOL,
        }
    }

    fn of_tool(tool: &str) -> anyhow::Result<Self> {
        [LookedWith::Job, LookedWith::RunCheck]
            .into_iter()
            .find(|with| with.tool() == tool)
            .with_context(|| format!("no tool that looks at a job is named {tool:?}"))
    }
}

impl StateLog {
    pub(crate) fn looked_in_on_while_running(
        &self,
        since_micros: Option<i64>,
    ) -> anyhow::Result<Vec<LookedInOn>> {
        let since = since_micros.unwrap_or(0);
        let job_tool = LookedWith::Job.tool();
        let check_tool = LookedWith::RunCheck.tool();
        let rows = self
            .reader
            .query(&format!(
                "SELECT json_extract(fields, '$.job') AS job,
                   CASE name
                     WHEN 'job.looked_in_on' THEN '{job_tool}'
                     WHEN 'check.tried' THEN '{check_tool}'
                     WHEN 'check.tried_by_owner_session' THEN '{check_tool}'
                   END AS tool,
                   MAX(json_extract(fields, '$.unit')), MAX(json_extract(fields, '$.attempt')),
                   COUNT(*) AS times
                 FROM event
                 WHERE at >= {since} AND json_extract(fields, '$.job') IS NOT NULL
                   AND ((name = 'job.looked_in_on' AND json_extract(fields, '$.state') = 'running')
                     OR (name IN ('check.tried', 'check.tried_by_owner_session')
                       AND json_extract(fields, '$.verdict') IN ('running', 'building')))
                 GROUP BY job, tool ORDER BY times DESC, job, tool"
            ))?
            .rows;
        rows.iter()
            .map(|row| {
                let [job, tool, unit, attempt, times] = row.as_slice() else {
                    anyhow::bail!("a look at a job has {} columns, not 5", row.len());
                };
                Ok(LookedInOn {
                    job: job.as_i64().context("the id of a job is no integer")?,
                    with: LookedWith::of_tool(
                        tool.as_str()
                            .context("a look at a job came from an event with no tool")?,
                    )?,
                    unit: unit.as_i64(),
                    attempt: attempt.as_i64(),
                    times: times
                        .as_i64()
                        .and_then(|times| usize::try_from(times).ok())
                        .context("the number of looks is no count")?,
                })
            })
            .collect()
    }
}

pub(crate) fn looks_in_words(looks: &[LookedInOn]) -> Option<String> {
    if looks.is_empty() {
        return None;
    }
    let mut rows = vec![["TIMES", "JOB", "TOOL", "UNIT", "ATTEMPT"].map(String::from)];
    let or_none = |id: Option<i64>| id.map_or_else(|| String::from("-"), |id| id.to_string());
    rows.extend(looks.iter().take(MAX_LISTED).map(|look| {
        [
            look.times.to_string(),
            look.job.to_string(),
            look.with.tool().to_owned(),
            or_none(look.unit),
            or_none(look.attempt),
        ]
    }));
    let mut lines = vec![
        String::from("jobs looked in on while still running, which is no detour by itself:"),
        wf::table(&rows),
    ];
    let left = looks.len().saturating_sub(MAX_LISTED);
    if left > 0 {
        lines.push(format!("and {left} more, which --json lists"));
    }
    Some(lines.join("\n"))
}
