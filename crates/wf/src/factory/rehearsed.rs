use std::path::{Path, PathBuf};
use std::sync::Arc;

use lane::{Clock, LanderOf, Mode, Settings, Setup, Worker};
use os::Os;

use super::Factory;
use super::landing::LandingLine;
use super::personal::ReadFrom;
use super::work_lane::SettledLine;
use crate::commands::open_store;
use crate::output::Render;

const BUILD: &[u8] = b"the factory in a rehearsal";
const PROGRAM: &str = "factory";

pub struct Stage<'a> {
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub os: &'a dyn Os,
    pub clock: &'a dyn Clock,
    pub worker: Arc<dyn Worker + Send + Sync>,
}

pub struct Rehearsed {
    factory: Factory,
}

impl Factory {
    pub fn rehearsed(self) -> Result<Rehearsed, String> {
        let mut factory = self.checked()?;
        factory.refused_file()?;
        let personal = factory
            .personal_settings(ReadFrom::Run)
            .map_err(|error| format!("{error:#}"))?;
        factory.env.extend(personal.variables());
        Ok(Rehearsed { factory })
    }
}

impl Rehearsed {
    pub fn lane_kinds(&self) -> Vec<String> {
        self.factory
            .lane_kinds()
            .iter()
            .map(|kind| kind.name().to_owned())
            .collect()
    }

    pub fn program_kinds(&self) -> Vec<String> {
        self.factory.program_kinds()
    }

    pub fn branch(&self) -> (&str, &str) {
        (&self.factory.remote, &self.factory.branch)
    }

    pub fn asks_probes(&self, stage: &Stage<'_>) -> anyhow::Result<Vec<tracker::ProbeRan>> {
        let mut store = open_store(stage.state_dir, stage.clock.now())?;
        let probes = &self.factory.probes;
        Ok(tracker::Probes::new(&mut store).run_due(probes, &|| stage.clock.now())?)
    }

    pub fn next_looks(&self, stage: &Stage<'_>) -> anyhow::Result<Vec<tracker::NextLook>> {
        let mut store = open_store(stage.state_dir, stage.clock.now())?;
        Ok(tracker::Probes::new(&mut store).next_looks(&self.factory.probes)?)
    }

    pub fn works_once(&self, kind: &str, stage: &Stage<'_>) -> anyhow::Result<Vec<String>> {
        let kind = self.factory.kind_named(Some(kind))?;
        let mut store = open_store(stage.state_dir, stage.clock.now())?;
        let holder = format!("lane-{}", kind.name());
        let command = |last: &str| vec![String::from(PROGRAM), String::from(last)];
        let tools_command = self.factory.session_tools.then(|| command("mcp"));
        let mut setup = self.setup(stage, &mut store, &holder, command("submit"));
        setup.settings.tools_command = tools_command;
        setup.kind = Some(kind);
        let settled = lane::work(&mut setup, &self.factory.programs, Mode::WithoutWaiting)?;
        Ok(settled
            .iter()
            .map(|one| SettledLine::from(one).human())
            .collect())
    }

    pub fn lands_once(&self, stage: &Stage<'_>) -> anyhow::Result<Vec<String>> {
        let scopes = self.factory.scoped.as_ref();
        let landers = match scopes {
            None => vec![LanderOf::chosen(None, None)?],
            Some(scopes) => scopes
                .names()
                .into_iter()
                .map(|scope| LanderOf::chosen(Some(scopes), Some(scope)))
                .collect::<Result<_, _>>()?,
        };
        let mut said = Vec::new();
        for of in landers {
            let mut store = open_store(stage.state_dir, stage.clock.now())?;
            let mut setup = self.setup(stage, &mut store, &of.holder(), Vec::new());
            let settled =
                lane::land_queue(&mut setup, *self.factory.lander, &of, Mode::WithoutWaiting)?;
            said.extend(settled.iter().map(|one| LandingLine::from(one).human()));
        }
        Ok(said)
    }

    fn setup<'a>(
        &self,
        stage: &'a Stage<'_>,
        store: &'a mut store::Store,
        holder: &str,
        submit: Vec<String>,
    ) -> Setup<'a> {
        let named_workers = self
            .factory
            .named_workers
            .keys()
            .map(|name| (name.clone(), stage.worker.clone()))
            .collect();
        Setup {
            store,
            os: stage.os,
            clock: stage.clock,
            worker: &*stage.worker,
            named_workers,
            repo: self.factory.repo(PathBuf::from(stage.root)),
            state_dir: stage.state_dir.to_path_buf(),
            settings: Settings {
                build: os::Build::of(BUILD).into(),
                machine_file: None,
                usage_file: None,
                ..self.factory.settings(holder, submit)
            },
            passed_env: self.factory.passed_env(),
            prepare: self.factory.prepare,
            watched: lane::Watched::default(),
            between_polls: None,
            kind: None,
            taken_by: None,
            scopes: self.factory.scoped.clone(),
        }
    }
}
