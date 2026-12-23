use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use wf::UnitId;

const HOLDS: &str = "
WITH events AS (
  SELECT id, name, at,
         json_extract(fields, '$.unit') AS unit,
         json_extract(fields, '$.attempt') AS attempt,
         json_extract(fields, '$.effect') AS effect,
         json_extract(fields, '$.holder') AS holder,
         json_extract(fields, '$.session') AS session
  FROM event WHERE name IN ('session.handed', 'session.ended')
), paired AS (
  SELECT *, lag(CASE WHEN name = 'session.handed' THEN at END)
            OVER (PARTITION BY unit, attempt, effect, holder ORDER BY at, id) AS handed
  FROM events WHERE holder IS NOT NULL
)
SELECT session, paired.holder, handed, at, u.id, u.title, u.key, paired.attempt
FROM paired JOIN state.unit u ON u.id = paired.unit
WHERE paired.name = 'session.ended' AND handed IS NOT NULL";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct HeldUnit {
    pub id: UnitId,
    pub title: String,
    pub key: Option<String>,
    pub attempt: u32,
}

struct Hold {
    micros: Range<i64>,
    unit: HeldUnit,
}

#[derive(Default)]
pub struct Holds {
    by_session: HashMap<String, Vec<Hold>>,
}

impl Holds {
    pub fn read(state_dir: &Path) -> anyhow::Result<Holds> {
        let mut holds = Holds::default();
        let log = wf::log_path(state_dir);
        let state = state_dir.join(wf::DATABASE_FILE);
        if !log.try_exists()? || !state.try_exists()? {
            return Ok(holds);
        }
        let reader = logdb::Reader::open(&log, Some(&state))
            .with_context(|| format!("cannot read the session log at {}", log.display()))?;
        for row in reader.query(HOLDS)?.rows {
            let [session, holder, from, to, id, title, key, attempt] = row.as_slice() else {
                anyhow::bail!("expected eight columns for a unit held by a session");
            };
            let Some(session) = session
                .as_str()
                .or_else(|| holder.as_str()?.strip_prefix(lane::CLAUDE_HOLDER_PREFIX))
            else {
                continue;
            };
            let from = from.as_i64().context("missing handoff time")?;
            let to = to.as_i64().context("missing submission time")?;
            let hold = Hold {
                micros: from..to,
                unit: HeldUnit {
                    id: UnitId(id.as_i64().context("missing unit id")?),
                    title: title.as_str().context("missing unit title")?.to_owned(),
                    key: key.as_str().map(str::to_owned),
                    attempt: serde_json::from_value(attempt.clone())?,
                },
            };
            holds
                .by_session
                .entry(session.to_owned())
                .or_default()
                .push(hold);
        }
        Ok(holds)
    }

    pub fn at(&self, session: &str, at: Timestamp) -> Option<&HeldUnit> {
        self.by_session
            .get(session)?
            .iter()
            .find(|hold| hold.micros.contains(&at.as_microsecond()))
            .map(|hold| &hold.unit)
    }
}
