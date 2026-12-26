use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;
use logdb::EventRow;
use wf::Hand;

use super::{OFFERED, guide_of, guides_offered};
use crate::given::{DELIVERED, HELD_BACK};

const THE_LOG_IS_WRITTEN_WITHIN: Duration = Duration::from_secs(5);
const FIRST_NOT_LOGGED_BY_A_COMMAND_OF_THE_FACTORY: &str = "SELECT at FROM event
  WHERE NOT EXISTS (
    SELECT 1 FROM span
    WHERE span.invocation = event.invocation AND span.name = 'cmd'
      AND json_extract(span.fields, '$.command') = 'factory')
  ORDER BY at LIMIT 1";

pub struct Log {
    reader: logdb::Reader,
    pub began: Timestamp,
}

pub struct Uses {
    pub sessions: usize,
    pub last: Option<Timestamp>,
}

impl Log {
    pub fn of_sessions(hand: &Hand<'_>) -> anyhow::Result<Option<Log>> {
        wf::wait_until_logged(THE_LOG_IS_WRITTEN_WITHIN);
        let path = wf::log_path(hand.state_dir());
        if !path.exists() {
            return Ok(None);
        }
        let cannot = || format!("cannot read {}", path.display());
        let reader = logdb::Reader::open(&path, None).with_context(cannot)?;
        let first = reader
            .query(FIRST_NOT_LOGGED_BY_A_COMMAND_OF_THE_FACTORY)
            .with_context(cannot)?;
        let first = first.rows.first().and_then(|row| row.first()?.as_i64());
        first
            .map(|at| {
                Ok(Log {
                    reader,
                    began: Timestamp::from_microsecond(at).with_context(cannot)?,
                })
            })
            .transpose()
    }

    pub fn uses_of(&self, guide: &str) -> anyhow::Result<Uses> {
        let mut rows = self.of_the_repos_guides(DELIVERED, None)?;
        rows.retain(|row| guide_of(row) == Some(guide));
        let sessions: BTreeSet<&str> = rows
            .iter()
            .filter_map(|row| row.fields["session"].as_str())
            .collect();
        let last = rows.iter().map(|row| row.at_micros).max();
        Ok(Uses {
            sessions: sessions.len(),
            last: last.map(Timestamp::from_microsecond).transpose()?,
        })
    }

    pub fn got_or_offered_since(&self, since_micros: i64) -> anyhow::Result<BTreeSet<String>> {
        let mut names = BTreeSet::new();
        for event in [DELIVERED, HELD_BACK] {
            let rows = self.of_the_repos_guides(event, Some(since_micros))?;
            names.extend(rows.iter().filter_map(guide_of).map(str::to_owned));
        }
        for row in self.events(OFFERED, Some(since_micros))? {
            names.extend(guides_offered(&row).map(str::to_owned));
        }
        Ok(names)
    }

    fn of_the_repos_guides(
        &self,
        name: &str,
        since_micros: Option<i64>,
    ) -> anyhow::Result<Vec<EventRow>> {
        let mut rows = self.events(name, since_micros)?;
        rows.retain(|row| row.fields["personal"].is_null());
        Ok(rows)
    }

    fn events(&self, name: &str, since_micros: Option<i64>) -> anyhow::Result<Vec<EventRow>> {
        Ok(self.reader.events(&logdb::Filter {
            name: Some(name.to_owned()),
            since_micros,
            limit: u32::MAX,
            ..logdb::Filter::default()
        })?)
    }
}
