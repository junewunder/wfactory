use jiff::Timestamp;
use rusqlite::params;

use crate::opened_sessions::opened_session_of;
use crate::{Error, OpenedSession, OpenedSessionId, Tracker};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlsoNamed {
    pub session: OpenedSession,
    pub issue: u32,
    pub since: Timestamp,
}

impl Tracker<'_> {
    pub fn keep_issues_named_in(
        &mut self,
        session: OpenedSessionId,
        issues: &[u32],
        now: Timestamp,
    ) -> Result<(), Error> {
        let change = self.store.change()?;
        let mut new = Vec::new();
        for issue in issues {
            let added = change.sql().execute(
                "INSERT INTO issue_named_in_session (opened_session, issue, first_named_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (opened_session, issue) DO NOTHING",
                params![session.0, issue, now.as_millisecond()],
            )?;
            if added > 0 {
                new.push(issue);
            }
        }
        change.commit()?;
        for issue in new {
            tracing::info!(
                name: "opened_session.issue_named",
                id = session.0,
                issue,
                "opened_session.issue_named"
            );
        }
        Ok(())
    }

    pub fn untold_sessions_that_named(
        &self,
        issue: u32,
        session: OpenedSessionId,
    ) -> Result<Vec<AlsoNamed>, Error> {
        let sql = self.store.sql()?;
        let named = sql
            .prepare_cached(
                "SELECT opened_session, first_named_at FROM issue_named_in_session AS named
                 WHERE issue = ?1 AND opened_session != ?2 AND NOT EXISTS (
                   SELECT 1 FROM told_of_session AS told
                   WHERE told.opened_session = ?2 AND told.issue = ?1
                     AND told.other = named.opened_session)
                 ORDER BY opened_session",
            )?
            .query_map(params![issue, session.0], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<Vec<(i64, i64)>, _>>()?;
        let mut others = Vec::new();
        for (other, at) in named {
            let since = Timestamp::from_millisecond(at).map_err(|_| Error::CorruptNamedIssue {
                session: other,
                issue: issue.into(),
                at,
            })?;
            if let Some(session) = opened_session_of(sql, OpenedSessionId(other))? {
                others.push(AlsoNamed {
                    session,
                    issue,
                    since,
                });
            }
        }
        Ok(others)
    }

    pub fn keep_told_of(
        &mut self,
        session: OpenedSessionId,
        others: &[(OpenedSessionId, u32)],
        now: Timestamp,
    ) -> Result<(), Error> {
        let change = self.store.change()?;
        for (other, issue) in others {
            change.sql().execute(
                "INSERT INTO told_of_session (opened_session, issue, other, told_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (opened_session, issue, other) DO NOTHING",
                params![session.0, issue, other.0, now.as_millisecond()],
            )?;
        }
        change.commit()?;
        for (other, issue) in others {
            tracing::info!(
                name: "opened_session.told_of_another",
                id = session.0,
                issue,
                other = other.0,
                "opened_session.told_of_another"
            );
        }
        Ok(())
    }
}
