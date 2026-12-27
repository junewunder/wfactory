use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;

use super::{DATABASE_FILE, open_store, since_micros};
use crate::cli::{
    DecisionsAsked, HeavyCommandsAsked, InstructionsAsked, ServedToolsAsked, ToolsAsked,
};
use crate::logging::log_path;
use crate::output::Output;
use crate::report::checkout::read_checkout;
use crate::report::heavy_commands::{Asked, Offered, heavy_commands};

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

pub(super) fn show_served_tools(
    asked: &ServedToolsAsked,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    let log = log_path(state_dir);
    let reader = logdb::Reader::open(&log, None)
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    let since_micros = since_micros(now, asked.since)?;
    out.show(&crate::report::served_tools::served_tools(
        &reader,
        since_micros,
        asked.top,
    )?)
}

pub fn tools_in_transcripts(
    state_dir: Option<&Path>,
    asked: &ToolsAsked,
    now: Timestamp,
) -> anyhow::Result<crate::report::ToolsReport> {
    let since_micros = since_micros(now, asked.since)?;
    let (checkout, folders) = match &asked.checkout {
        Some(checkout) => {
            let (found, folders) = read_checkout(state_dir, checkout, &asked.transcripts)?;
            (Some(found), folders)
        }
        None => (None, asked.transcripts.clone()),
    };
    let sources = crate::report::load_transcripts(&folders, since_micros)?;
    Ok(crate::report::ToolsReport {
        checkout,
        ..crate::report::tools_report(&sources, asked.kind.as_deref(), asked.top)
    })
}

pub(crate) fn show_instructions(
    state_dir: Option<&Path>,
    asked: &InstructionsAsked,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    if asked.conflicts {
        out.show(&crate::instructions_conflicts::conflicts(&asked.checkout)?)
    } else if asked.needed {
        out.show(&crate::instructions_needed::needed(state_dir, asked, now)?)
    } else {
        out.show(&instructions::list(&asked.checkout)?)
    }
}

pub(crate) fn show_heavy_commands(
    state_dir: Option<&Path>,
    asked: &HeavyCommandsAsked,
    offered: &Offered,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    let here = Path::new(".");
    let checkout = match &asked.checkout {
        Some(checkout) => Some(checkout.as_path()),
        None => asked.transcripts.is_empty().then_some(here),
    };
    let (found, folders) = match checkout {
        Some(checkout) => {
            let (found, folders) = read_checkout(state_dir, checkout, &asked.transcripts)?;
            (Some(found), folders)
        }
        None => (None, asked.transcripts.clone()),
    };
    let files = crate::report::kept_transcripts(&folders, since_micros(now, asked.since)?)?;
    let state = crate::logging::find_state_dir(state_dir)?.dir;
    out.show(&heavy_commands(
        &files,
        &Asked {
            checkout,
            offered,
            database: &state.join(DATABASE_FILE),
            top: asked.top,
        },
        found,
    )?)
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
    crate::report::add_operator_sessions(&mut sources, &reader, since_micros)?;
    Ok(crate::report::tools_report(
        &sources,
        asked.kind.as_deref(),
        asked.top,
    ))
}
