use std::path::{Path, PathBuf};

use lane::SessionIds;
use rusqlite::{Connection, OptionalExtension, params};
use tracker::UnitId;
use wf::anyhow::{self, Context};
use wf::hook::Event;
use wf::report::shell::Placed;
use wf::{Hand, JobTarget};

use super::{Call, Instead, Named, Offered, instead, is_in_the_tree, state};

pub struct Opened {
    checkout: PathBuf,
    to_owners: Offered,
    has_its_tools: bool,
    holds: Option<Held>,
}

struct Held {
    tree: PathBuf,
    asked: Option<Offered>,
}

impl Opened {
    pub fn by(event: &Event, hand: &Hand<'_, ()>, checkout: &Path) -> anyhow::Result<Opened> {
        let state_dir = hand.state_dir();
        let state = state_with_session_records(state_dir)?;
        let ids = match &state {
            Some(state) => SessionIds::on_record(state, &event.app.to_string(), &event.session)?,
            None => SessionIds::of(|name| std::env::var(name).ok())
                .of_a_session_in(&event.app.to_string(), &event.session),
        };
        let mut holders = holders(state.as_ref(), event, &ids)?;
        let mut has_its_tools = false;
        for at in 0..holders.len() {
            if lane::session_is_served(state_dir, &holders[at])? {
                has_its_tools = true;
                holders.swap(0, at);
                break;
            }
        }
        let mut holds = None;
        if let Some(state) = &state {
            for holder in &holders {
                holds = held(state, state_dir, holder)?;
                if holds.is_some() {
                    break;
                }
            }
        }
        Ok(Opened {
            checkout: checkout.to_path_buf(),
            to_owners: Offered {
                may_run: hand
                    .operator_checks()
                    .iter()
                    .map(|check| Named::from(&lane::Run::from(&check.run)))
                    .collect(),
                may_start: hand.operator_jobs().iter().map(Named::from).collect(),
            },
            has_its_tools,
            holds,
        })
    }

    pub fn instead(&self, command: &Placed, takes: &JobTarget) -> Option<(Instead, Call)> {
        if let Some(Held {
            tree,
            asked: Some(asked),
        }) = &self.holds
            && is_in_the_tree(command, tree)
        {
            let found = instead(asked, &command.words, takes, tree)?;
            let call = if self.has_its_tools {
                Call::Tool
            } else {
                Call::ShellWithNoServer { tree: tree.clone() }
            };
            return Some((found, call));
        }
        if !is_in_the_tree(command, &self.checkout) {
            return None;
        }
        let found = instead(&self.to_owners, &command.words, takes, &self.checkout)?;
        let tree = self.checkout.clone();
        let call = if !self.has_its_tools {
            Call::ShellWithNoServer { tree }
        } else if self
            .holds
            .as_ref()
            .is_some_and(|held| held.keeps_the_tool_from_the_checkout(&found))
        {
            Call::ShellWhileItHoldsAUnit { tree }
        } else {
            Call::Tool
        };
        Some((found, call))
    }
}

impl Held {
    fn keeps_the_tool_from_the_checkout(&self, found: &Instead) -> bool {
        found.tool == lane::RUN_CHECK_TOOL
            || self
                .asked
                .iter()
                .flat_map(|asked| &asked.may_start)
                .any(|job| job.name == found.runs.name)
    }
}

fn state_with_session_records(state_dir: &Path) -> anyhow::Result<Option<Connection>> {
    if !state_dir.join(wf::DATABASE_FILE).exists() {
        return Ok(None);
    }
    let state = state(state_dir)?;
    let schema: i64 = state.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let can_read_sessions = schema >= store::schema_with("opened_session_parent")?;
    Ok(can_read_sessions.then_some(state))
}

fn holders(
    state: Option<&Connection>,
    event: &Event,
    ids: &SessionIds,
) -> anyhow::Result<Vec<String>> {
    let mut holders: Vec<String> = ids.holder().into_iter().collect();
    if ids.thread_it_speaks_for().is_some() {
        return Ok(holders);
    }
    let Some(state) = state else {
        return Ok(holders);
    };
    let earlier_in_its_process: Vec<String> = state
        .prepare(
            "SELECT earlier.session FROM opened_session AS own
             JOIN opened_session AS earlier
               ON earlier.app = own.app AND earlier.pid = own.pid
              AND earlier.process_started = own.process_started AND earlier.id <> own.id
             WHERE own.app = ?1 AND own.session = ?2
             ORDER BY earlier.id DESC",
        )?
        .query_map(params![event.app.to_string(), event.session], |row| {
            row.get(0)
        })?
        .collect::<Result<_, _>>()?;
    holders.extend(earlier_in_its_process.into_iter().filter_map(|session| {
        ids.clone()
            .of_a_session_in(&event.app.to_string(), &session)
            .holder()
    }));
    Ok(holders)
}

fn held(state: &Connection, state_dir: &Path, holder: &str) -> anyhow::Result<Option<Held>> {
    let found: Option<(i64, u32, Option<String>)> = state
        .query_row(
            "SELECT unit.id, unit.attempt,
                    (SELECT input FROM effect
                     WHERE effect.unit = unit.id AND effect.attempt = unit.attempt
                       AND effect.kind = 'session' AND effect.result IS NULL
                     ORDER BY effect.id DESC LIMIT 1)
             FROM unit WHERE unit.state = 'claimed' AND unit.holder = ?1
             ORDER BY unit.id LIMIT 1",
            [holder],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((unit, attempt, input)) = found else {
        return Ok(None);
    };
    Ok(Some(Held {
        tree: lane::work_tree(state_dir, UnitId(unit), attempt),
        asked: input
            .map(|input| serde_json::from_str(&input))
            .transpose()
            .with_context(|| format!("cannot read what unit {unit} offered the session"))?,
    }))
}

#[cfg(test)]
mod tests {
    use wf::report::shell::{Variables, pipelines, placed};

    use super::*;
    use crate::{cargo_jobs, chosen_tests, test_target};

    fn is_refused(opened: &Opened, typed: &str) -> bool {
        placed(&pipelines(typed), &opened.checkout, Variables::new())
            .iter()
            .any(|command| {
                opened
                    .instead(command, &test_target::job_target())
                    .is_some()
            })
    }

    fn opened(checkout: &Path, may_start: &[lane::Run]) -> Opened {
        Opened {
            checkout: checkout.to_path_buf(),
            to_owners: Offered {
                may_run: Vec::new(),
                may_start: may_start.iter().map(Named::from).collect(),
            },
            has_its_tools: true,
            holds: None,
        }
    }

    #[test]
    fn only_what_people_are_offered_is_refused_in_a_session_someone_opened() {
        let checkout = tempfile::tempdir().unwrap();
        let build = "cargo build --workspace --all-targets";
        assert!(is_refused(&opened(checkout.path(), &cargo_jobs()), build));
        assert!(!is_refused(&opened(checkout.path(), &[]), build));
        let for_lanes = lane::Run::from(&chosen_tests::but_tests())
            .command
            .join(" ");
        assert!(!is_refused(
            &opened(checkout.path(), &cargo_jobs()),
            &for_lanes
        ));
    }

    #[test]
    fn a_command_in_a_repository_or_work_tree_inside_the_checkout_is_left_alone() {
        let checkout = tempfile::tempdir().unwrap();
        for folder in [
            ".git/refs",
            "crates/.git",
            "other/.git/refs",
            "other/crates",
        ] {
            std::fs::create_dir_all(checkout.path().join(folder)).unwrap();
        }
        let opened = opened(checkout.path(), &cargo_jobs());
        for (folder, refused) in [("crates", true), ("other", false), ("other/crates", false)] {
            let typed = format!("cd {folder} && cargo build --workspace --all-targets");
            assert_eq!(is_refused(&opened, &typed), refused, "{typed}");
        }
    }
}
