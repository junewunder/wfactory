use std::fmt::{self, Display};

use jiff::SignedDuration;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use tracker::{UnitId, UnitUsed};

use crate::review::REVIEW_STEP;
use crate::session::SESSION_STEP;
use crate::{Error, Settings, Stop};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CachedInput {
    Counts,
    LeftOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaxTokens {
    pub tokens: u64,
    pub cached_input: CachedInput,
}

impl MaxTokens {
    fn used_of(self, used: &UnitUsed) -> u64 {
        match self.cached_input {
            CachedInput::Counts => used
                .input_and_output_tokens
                .saturating_add(used.cached_input_tokens),
            CachedInput::LeftOut => used.input_and_output_tokens,
        }
    }
}

impl Display for CachedInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CachedInput::Counts => "cached input counted",
            CachedInput::LeftOut => "cached input left out",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "the unit has used {started} sessions and reviews since it was added or last requeued, and its factory allows {ceiling}: split the issue into smaller ones, or requeue the unit to allow {ceiling} more"
)]
pub struct SessionsUsedUp {
    pub started: u32,
    pub ceiling: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AllowanceUsedUp {
    #[error(
        "the unit has used {}{used} tokens, {}, since it was added or last requeued, and its factory allows {}{}: split the issue into smaller ones, or requeue the unit to allow {} more",
        if *unknown > 0 { "at least " } else { "" },
        ceiling.cached_input,
        ceiling.tokens,
        unknown_in_words(*unknown),
        ceiling.tokens
    )]
    Tokens {
        used: u64,
        ceiling: MaxTokens,
        unknown: u32,
    },
    #[error(
        "the unit's sessions and reviews have run for {:#} since it was added or last requeued, and its factory allows {ceiling:#}{}: split the issue into smaller ones, or requeue the unit to allow {ceiling:#} more",
        SignedDuration::from_secs(used.as_secs()),
        unknown_in_words(*unknown)
    )]
    SessionTime {
        used: SignedDuration,
        ceiling: SignedDuration,
        unknown: u32,
    },
}

fn unknown_in_words(sessions: u32) -> String {
    match sessions {
        0 => String::new(),
        n => format!(
            " ({n} of its sessions and reviews reported no tokens or only a part of them, so what else it used is unknown)"
        ),
    }
}

impl AllowanceUsedUp {
    pub fn outcome_name(&self) -> &'static str {
        match self {
            AllowanceUsedUp::Tokens { .. } => "tokens_used_up",
            AllowanceUsedUp::SessionTime { .. } => "session_time_used_up",
        }
    }

    fn of(used: &UnitUsed, settings: &Settings) -> Option<AllowanceUsedUp> {
        let unknown = used.sessions_with_tokens_unknown;
        let tokens = settings.max_tokens.and_then(|ceiling| {
            let used = ceiling.used_of(used);
            (used >= ceiling.tokens).then_some(AllowanceUsedUp::Tokens {
                used,
                ceiling,
                unknown,
            })
        });
        let time = settings.max_session_time.and_then(|ceiling| {
            (used.ran >= ceiling).then_some(AllowanceUsedUp::SessionTime {
                used: used.ran,
                ceiling,
                unknown,
            })
        });
        tokens.or(time)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum UsedUp {
    Sessions(SessionsUsedUp),
    Allowance(AllowanceUsedUp),
}

impl UsedUp {
    pub(crate) fn stop(self) -> Stop {
        match self {
            UsedUp::Sessions(used_up) => Stop::SessionsUsedUp(used_up),
            UsedUp::Allowance(used_up) => Stop::AllowanceUsedUp(used_up),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct NextStep<'a> {
    pub(crate) unit: UnitId,
    pub(crate) attempt: u32,
    pub(crate) seq: u32,
    pub(crate) kind: &'a str,
    pub(crate) input: &'a Value,
}

const CONTINUES: &str = "continues";

impl NextStep<'_> {
    pub(crate) fn used_up(
        &self,
        conn: &Connection,
        settings: &Settings,
    ) -> Result<Option<UsedUp>, Error> {
        let counts = match self.kind {
            SESSION_STEP => true,
            REVIEW_STEP => self.input.get(CONTINUES).is_none(),
            _ => false,
        };
        if !counts {
            return Ok(None);
        }
        if let Some(ceiling) = settings.max_sessions {
            let started = tracker::sessions_since_requeue(conn, self.unit)?;
            if started >= ceiling {
                return Ok(Some(UsedUp::Sessions(SessionsUsedUp { started, ceiling })));
            }
        }
        let bounded = settings.max_tokens.is_some() || settings.max_session_time.is_some();
        if !bounded || self.gives_a_session_its_tools_back(conn)? {
            return Ok(None);
        }
        let used = tracker::used_since_requeue(conn, self.unit)?;
        Ok(AllowanceUsedUp::of(&used, settings).map(UsedUp::Allowance))
    }

    fn gives_a_session_its_tools_back(&self, conn: &Connection) -> Result<bool, Error> {
        let Some(before) = self.seq.checked_sub(1) else {
            return Ok(false);
        };
        let lost_tools: Option<bool> = conn
            .query_row(
                "SELECT coalesce(json_extract(result, '$.lost_tools'), 0) FROM effect
                 WHERE unit = ?1 AND attempt = ?2 AND seq = ?3 AND kind = ?4",
                params![self.unit.0, self.attempt, before, SESSION_STEP],
                |row| row.get(0),
            )
            .optional()?;
        Ok(self.kind == SESSION_STEP && lost_tools.unwrap_or(false))
    }
}
