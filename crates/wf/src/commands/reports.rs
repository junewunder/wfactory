use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;

use super::{DATABASE_FILE, open_store, since_micros};
use crate::cli::{DecisionsAsked, ToolsAsked};
use crate::logging::log_path;
use crate::output::Output;

pub(super) fn show_decisions(
    asked: &DecisionsAsked,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    let mut store = open_store(state_dir, now)?;
    let log = log_path(state_dir);
    let reader = logdb::Reader::open(&log, None)
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    out.show(&crate::report::decisions::decisions(
        &mut store, &reader, asked,
    )?)
}

pub fn tools_in_transcripts(
    state_dir: Option<&Path>,
    asked: &ToolsAsked,
    now: Timestamp,
) -> anyhow::Result<crate::report::ToolsReport> {
    let since_micros = since_micros(now, asked.since)?;
    let mut folders = asked.transcripts.clone();
    let checkout = asked
        .checkout
        .as_deref()
        .map(|checkout| {
            let projects = lane::default_projects_dir().with_context(|| {
                format!(
                    "cannot find Claude Code's projects directory, since neither {} nor HOME is set: set one, or give only --transcripts DIR in place of --checkout",
                    lane::CONFIG_DIR_VAR
                )
            })?;
            let found = crate::report::checkout::folders_of(checkout, state_dir, &projects)?;
            if asked.transcripts.is_empty() {
                found.refuse_none_read(checkout, &projects)?;
            }
            anyhow::Ok(found)
        })
        .transpose()?;
    folders.extend(
        checkout
            .iter()
            .flat_map(|found| &found.read)
            .map(|read| PathBuf::from(&read.folder)),
    );
    let sources = crate::report::load_transcripts(&folders, since_micros)?;
    Ok(crate::report::ToolsReport {
        checkout,
        ..crate::report::tools_report(&sources, asked.kind.as_deref(), asked.top)
    })
}

pub(super) fn tools_in_log(
    state_dir: &Path,
    asked: &ToolsAsked,
    now: Timestamp,
) -> anyhow::Result<crate::report::ToolsReport> {
    let state = state_dir.join(DATABASE_FILE);
    let log = log_path(state_dir);
    let state_attached = state.exists();
    let reader = logdb::Reader::open(&log, state_attached.then_some(state.as_path()))
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    let since_micros = since_micros(now, asked.since)?;
    let mut sources = crate::report::load(&reader, state_attached, state_dir, since_micros)?;
    crate::report::add_owner_sessions(&mut sources, &reader, since_micros)?;
    Ok(crate::report::tools_report(
        &sources,
        asked.kind.as_deref(),
        asked.top,
    ))
}
