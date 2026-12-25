use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use serde::Serialize;
use tracker::Acting;

use crate::cli::{AllowArgs, GuardsCommand};
use crate::guard::refusals::{Allowance, AllowedBy, Refusal, allow};
use crate::output::{Output, Render};
use crate::up::local_time;

#[derive(Serialize)]
struct Allowed {
    code: String,
    session: String,
    guards: Vec<String>,
    call: Option<String>,
    quiet: bool,
    until: Timestamp,
    #[serde(skip)]
    says: String,
}

impl Allowed {
    fn of(refusal: Refusal, quiet: bool) -> Allowed {
        let until = local_time(refusal.until);
        let session = &refusal.session;
        let says = if quiet {
            format!(
                "{} says nothing in session {session} until {until}",
                refusal.guards_in_words()
            )
        } else {
            format!(
                "session {session} may run this once until {until}, so tell it to try again: {}",
                refusal.call_in_short()
            )
        };
        Allowed {
            says,
            quiet,
            code: refusal.code,
            session: refusal.session,
            guards: refusal.guards.into_iter().collect(),
            call: refusal.words,
            until: refusal.until,
        }
    }
}

impl Render for Allowed {
    fn human(&self) -> String {
        self.says.clone()
    }
}

pub(super) fn guards(
    command: &GuardsCommand,
    acting: &Acting,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let GuardsCommand::Allow(AllowArgs {
        code, quiet_for, ..
    }) = command;
    let allowance = quiet_for.map_or(Allowance::Once, Allowance::QuietFor);
    let by = AllowedBy {
        name: acting.name(),
        why: acting.reason(),
    };
    let refusal = allow(state_dir, code, allowance, by, now)?;
    out.show(&Allowed::of(refusal, quiet_for.is_some()))?;
    Ok(ExitCode::SUCCESS)
}
