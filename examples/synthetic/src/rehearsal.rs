use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use store::Store;
use synthetic::{BRANCH, CHECK, Repository};
use wf::{NewUnit, UnitId, UnitState, json};

use crate::cleaner::Cleaner;
use crate::git;
use crate::report::{Report, Unit};
use crate::{Assigned, GATE, GH_VAR, KIND, Workload};

const FAKE_GH: &str = include_str!("../../../crates/lane/tests/support/gh.sh");
const EVERY_HEAD_PASSES: &str =
    r#"[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"SUCCESS"}]"#;
const LOOK: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub workload: Workload,
    pub lanes: u32,
    pub time_limit: Duration,
}

pub struct Rehearsal {
    asked: Asked,
    exe: PathBuf,
    root: PathBuf,
    service_dir: PathBuf,
    repository: Repository,
    store: Store,
    began: Instant,
    ran_for: Duration,
    cleaner: Cleaner,
}

impl Rehearsal {
    pub fn start(exe: &Path, asked: Asked) -> anyhow::Result<Rehearsal> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").context(
            "XDG_RUNTIME_DIR is not set: run rehearse in a systemd user session, where its lanes run",
        )?;
        let service_dir = PathBuf::from(runtime).join("systemd").join("user");
        let made = tempfile::Builder::new()
            .prefix("wf-rehearsal-")
            .tempdir()
            .context("cannot make a temporary directory")?;
        let root = made.path().canonicalize()?;
        let mut cleaner = Cleaner::of(&root, &service_dir)?;
        let _ = made.keep();

        let script = asked.workload.script();
        let repository = script.create_repository_in(&root)?;
        fake_gh(&root, &repository)?;
        let state_dir = state_dir(&root);
        for change in script.changes() {
            let payload = json!(Assigned {
                workload: asked.workload.clone(),
                change: change.id.to_string(),
            });
            wf::ensure_unit(
                &state_dir,
                change.id.as_str(),
                &NewUnit {
                    title: &change.title,
                    body: &format!("Make the change {} of the script.", change.id),
                    kind: KIND,
                    payload: Some(&payload),
                    ..NewUnit::default()
                },
            )?;
        }
        let store = Store::open_to_read(&state_dir.join(wf::DATABASE_FILE))?;
        let jobs = jobs::name_prefix(&store.id().to_string());
        let keeper = jobs.replacen("wf-", "wf-keeper-", 1);
        cleaner.also_stops(&format!("{}.service", keeper.trim_end_matches('-')), &jobs)?;

        let mut rehearsal = Rehearsal {
            asked,
            exe: exe.to_owned(),
            root,
            service_dir,
            repository,
            store,
            began: now(),
            ran_for: Duration::ZERO,
            cleaner,
        };
        rehearsal.up()?;
        rehearsal.began = now();
        Ok(rehearsal)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn state_dir(&self) -> PathBuf {
        state_dir(&self.root)
    }

    pub fn remote(&self) -> &Path {
        &self.repository.remote
    }

    pub fn wait_until_settled_or_out_of_time(&mut self) -> anyhow::Result<()> {
        loop {
            let settled = self
                .units()?
                .iter()
                .all(|(state, _)| matches!(state, UnitState::Done | UnitState::Stuck));
            self.ran_for = now().duration_since(self.began);
            if settled || self.ran_for >= self.asked.time_limit {
                return Ok(());
            }
            std::thread::sleep(LOOK.min(self.asked.time_limit - self.ran_for));
        }
    }

    pub fn report(&self) -> anyhow::Result<Report> {
        let units_before_the_clone = self.units()?;
        let landed = self.root.join("landed");
        git::said(
            &self.root,
            &[
                "clone",
                "-q",
                &self.remote().to_string_lossy(),
                &landed.to_string_lossy(),
            ],
        )?;
        let mut report = Report {
            landed: Vec::new(),
            stuck: Vec::new(),
            unfinished: Vec::new(),
            gate_runs: self.gate_runs()?,
            base_merges: base_merges(&landed)?,
            lanes: self.asked.lanes,
            ran_for: self.ran_for,
            red: failure_of_the_check(&landed)?,
        };
        for (state, unit) in units_before_the_clone {
            match state {
                UnitState::Done => report.landed.push(unit),
                UnitState::Stuck => report.stuck.push(unit),
                _ => report.unfinished.push(unit),
            }
        }
        Ok(report)
    }

    pub fn stop(self) -> anyhow::Result<()> {
        self.cleaner.clean()
    }

    fn up(&self) -> anyhow::Result<()> {
        let mut command = Command::new(&self.exe);
        self.cleaner.also_waits_for(&mut command)?;
        for (inherited, _) in std::env::vars_os() {
            if inherited
                .to_str()
                .is_some_and(|name| name.starts_with("WF_"))
            {
                command.env_remove(inherited);
            }
        }
        let output = command
            .arg("--state-dir")
            .arg(self.state_dir())
            .args(["up", "--lanes", &self.asked.lanes.to_string()])
            .current_dir(&self.repository.clone)
            .env(os::ADMISSION_DIR_ENV, &self.root)
            .env("WF_SERVICE_DIR", &self.service_dir)
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("WF_GITHUB_FILE", self.root.join("github.json"))
            .env(GH_VAR, gh_program(&self.root))
            .output()
            .with_context(|| format!("cannot run {}", self.exe.display()))?;
        ensure!(
            output.status.success(),
            "the lanes did not start ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(())
    }

    fn units(&self) -> anyhow::Result<Vec<(UnitState, Unit)>> {
        let mut query = self.store.sql()?.prepare_cached(
            "SELECT id, title, state, coalesce(
                 (SELECT note FROM transition WHERE machine = 'unit' AND subject = unit.id
                  ORDER BY id DESC LIMIT 1), '')
             FROM unit ORDER BY id",
        )?;
        let mut rows = query.query([])?;
        let mut units = Vec::new();
        while let Some(row) = rows.next()? {
            let state: String = row.get(2)?;
            let unit = Unit {
                id: UnitId(row.get(0)?),
                title: row.get(1)?,
                note: row.get(3)?,
            };
            units.push((state.parse()?, unit));
        }
        Ok(units)
    }

    fn gate_runs(&self) -> anyhow::Result<u32> {
        Ok(self.store.sql()?.query_row(
            "SELECT count(*) FROM check_run WHERE check_name = ?1
             AND reused_from IS NULL AND reused_session_run IS NULL",
            [GATE],
            |row| row.get(0),
        )?)
    }
}

fn state_dir(root: &Path) -> PathBuf {
    root.join("state")
}

fn gh_program(root: &Path) -> PathBuf {
    root.join("fake-gh")
}

fn fake_gh(root: &Path, repository: &Repository) -> anyhow::Result<()> {
    let state = root.join("gh");
    std::fs::create_dir_all(state.join("pr"))?;
    std::fs::write(state.join("checks"), EVERY_HEAD_PASSES)?;
    let script = root.join("gh.sh");
    std::fs::write(&script, FAKE_GH)?;
    os::write_program(
        gh_program(root),
        format!(
            "#!/bin/sh\nFAKE_GH_STATE='{}' FAKE_GH_ORIGIN='{}' exec bash '{}' \"$@\"\n",
            state.display(),
            repository.remote.display(),
            script.display()
        ),
    )?;
    Ok(())
}

fn base_merges(landed: &Path) -> anyhow::Result<u32> {
    let merges = |of: &[&str]| -> anyhow::Result<u32> {
        let count = [&["rev-list", "--count", "--merges"], of].concat();
        Ok(git::said(landed, &count)?.parse()?)
    };
    let of_pull_requests = merges(&["--first-parent", BRANCH])?;
    Ok(merges(&["--all"])? - of_pull_requests)
}

fn failure_of_the_check(landed: &Path) -> anyhow::Result<Option<String>> {
    let output = Command::new(CHECK[0])
        .args(&CHECK[1..])
        .current_dir(landed)
        .output()
        .context("cannot run the repository's check")?;
    let said = [output.stdout, output.stderr].concat();
    Ok((!output.status.success()).then(|| String::from_utf8_lossy(&said).trim().to_owned()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "a rehearsal is the edge: it times real lanes"
)]
fn now() -> Instant {
    Instant::now()
}
