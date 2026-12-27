use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use os::{DiskWalk, JobName, Os};
use store::Store;
use tracker::{PlannedCommands, UnitId};

use super::GIT_LIMIT;
use super::shown::{Item, Kind, Removal};
use crate::commands::DATABASE_FILE;
use crate::factories_here::FactoriesHere;
use crate::logging::LOG_FILE;
use crate::up::{keeper_of, planned_command_of, systemd};

const FEWEST_ATTEMPTS: u32 = 1;

#[derive(Default)]
pub(super) struct Services {
    keepers: BTreeSet<JobName>,
    planned: BTreeSet<JobName>,
}

impl Services {
    fn keeper(&mut self, id: uuid::Uuid) -> anyhow::Result<()> {
        let name = keeper_of(id)?;
        if systemd().service_env(&name)?.is_some() {
            self.keepers.insert(name);
        }
        Ok(())
    }

    pub(super) fn without_store(
        &mut self,
        store: uuid::Uuid,
        units: Vec<PathBuf>,
    ) -> anyhow::Result<()> {
        self.keeper(store)?;
        for path in units {
            if !matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("service" | "timer")
            ) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let Some(id) = stem
                .rsplit_once('-')
                .and_then(|(_, id)| id.parse::<i64>().ok())
            else {
                continue;
            };
            let name = planned_command_of(store, id)?;
            if name.as_str() == stem && path.symlink_metadata()?.is_file() {
                self.planned.insert(name);
            }
        }
        Ok(())
    }

    pub(super) fn look(&mut self, store: &mut Store) -> anyhow::Result<()> {
        self.keeper(store.id())?;
        let manager = systemd();
        for planned in PlannedCommands::new(store).all()? {
            let name = planned_command_of(store.id(), planned.id)?;
            if manager.service_env(&name)?.is_some() {
                self.planned.insert(name);
            }
        }
        Ok(())
    }

    fn names(&self) -> impl Iterator<Item = &JobName> {
        self.keepers.iter().chain(&self.planned)
    }

    pub(super) fn unit_files(&self) -> impl Iterator<Item = String> {
        self.names()
            .map(JobName::systemd_unit)
            .chain(self.planned.iter().map(os::timer_unit))
    }

    pub(super) fn show(&self, shown: &mut Removal) {
        for name in self.names() {
            shown.items.push(Item {
                kind: Kind::Service,
                what: name.to_string(),
                used: None,
            });
        }
    }

    pub(super) fn remove(&self) -> anyhow::Result<()> {
        let manager = systemd();
        for planned in &self.planned {
            manager.remove_timer(planned)?;
        }
        for keeper in &self.keepers {
            manager.remove_service(keeper)?;
        }
        Ok(())
    }
}

pub(super) struct State {
    pub(super) dir: PathBuf,
    given: PathBuf,
    pub(super) branches: BTreeMap<String, UnitId>,
    pub(super) landed: Vec<String>,
    goes: bool,
    services: Services,
    jobs: Option<String>,
    listed_in: Option<PathBuf>,
}

impl State {
    pub(super) fn look(
        given: &Path,
        main: Option<&Path>,
        now: Timestamp,
        shown: &mut Removal,
        disk: &mut DiskWalk,
    ) -> anyhow::Result<State> {
        let given = std::path::absolute(given)?;
        let mut state = State {
            dir: given.canonicalize().unwrap_or_else(|_| given.clone()),
            given,
            branches: BTreeMap::new(),
            landed: Vec::new(),
            goes: false,
            services: Services::default(),
            jobs: None,
            listed_in: None,
        };
        if !state.dir.is_dir() {
            return Ok(state);
        }
        state.refuse_a_folder_that_holds_more(main)?;
        if !is_a_state_dir(&state.dir) {
            shown
                .stays
                .push(format!("{} holds no state of wf", state.dir.display()));
            return Ok(state);
        }
        state.refuse_another_repositorys(main)?;
        state.goes = true;
        shown.items.push(Item {
            kind: Kind::State,
            what: state.dir.display().to_string(),
            used: Some(disk.measure(&state.dir)),
        });
        let live = state.dir.join(DATABASE_FILE);
        if live.try_exists()? {
            state.look_in_the_store(&live, main, now, shown)?;
        }
        if let Some(file) = &state.listed_in {
            shown.items.push(Item {
                kind: Kind::MachineList,
                what: file.display().to_string(),
                used: Some(disk.measure(file)),
            });
        }
        Ok(state)
    }

    fn refuse_a_folder_that_holds_more(&self, main: Option<&Path>) -> anyhow::Result<()> {
        let here = std::env::current_dir()
            .and_then(|here| here.canonicalize())
            .context("cannot read the current directory")?;
        anyhow::ensure!(
            !here.starts_with(&self.dir),
            "removed nothing: this directory is inside the state directory {}, which would go: run it from the main checkout",
            self.dir.display()
        );
        if let Some(main) = main {
            let store = crate::removal::in_git::common_dir(main)?;
            anyhow::ensure!(
                !main.starts_with(&self.dir) && !store.starts_with(&self.dir),
                "removed nothing: the state directory {} also holds the repository {}: name the right one with --state-dir",
                self.dir.display(),
                main.display()
            );
        }
        Ok(())
    }

    fn refuse_another_repositorys(&mut self, main: Option<&Path>) -> anyhow::Result<()> {
        let Some(here) = FactoriesHere::of_this_process() else {
            return Ok(());
        };
        let file = here.file_of(&self.dir);
        if !file.exists() {
            return Ok(());
        }
        let repository = here
            .all()?
            .into_iter()
            .flatten()
            .find(|listed| listed.state_dir == self.dir)
            .and_then(|listed| listed.repository?.canonicalize().ok());
        if let Some(repository) = repository
            && main != Some(&repository)
        {
            anyhow::bail!(
                "removed nothing: the state directory {} belongs to the repository {}: run it there",
                self.dir.display(),
                repository.display()
            );
        }
        self.listed_in = Some(file);
        Ok(())
    }

    fn look_in_the_store(
        &mut self,
        live: &Path,
        main: Option<&Path>,
        now: Timestamp,
        shown: &mut Removal,
    ) -> anyhow::Result<()> {
        let scratch = tempfile::tempdir()?;
        let mut store = self.read(live, scratch.path())?;
        let runner = jobs::job_runner()?;
        shown.in_the_way.extend(self.in_use(&mut store, main, now)?);
        self.branches = tracker::branch_owners(store.sql()?)?;
        self.landed = lane::landed_heads(&store)?;
        if !jobs::Jobs::new(&mut store, &*runner).list(None)?.is_empty() {
            self.jobs = Some(jobs::name_prefix(&store.id().to_string()));
        }
        self.services.look(&mut store)?;
        self.services.show(shown);
        Ok(())
    }

    fn read(&self, live: &Path, scratch: &Path) -> anyhow::Result<Store> {
        let read = || {
            if store::identify(live)?.schema == store::SCHEMA_VERSION {
                Store::open_to_read(live)
            } else {
                Store::read_a_copy(live, &scratch.join(DATABASE_FILE))
            }
        };
        read().with_context(|| {
            format!(
                "removed nothing: the state in {} cannot be read, so whether something runs or holds work in it cannot be told: use the wf that wrote it",
                self.dir.display()
            )
        })
    }

    fn in_use(
        &self,
        store: &mut Store,
        main: Option<&Path>,
        now: Timestamp,
    ) -> anyhow::Result<Vec<String>> {
        let in_the_way = lane::Clean {
            store,
            os: &*jobs::job_runner()?,
            state_dir: &self.dir,
            root: main.unwrap_or(&self.dir),
            git_limit: GIT_LIMIT,
            max_attempts: FEWEST_ATTEMPTS,
            cache: false,
        }
        .in_the_way(now)?;
        Ok(in_the_way.iter().map(ToString::to_string).collect())
    }

    pub(super) fn refuse_what_began_since(
        &self,
        main: Option<&Path>,
        now: Timestamp,
    ) -> anyhow::Result<()> {
        let live = self.dir.join(DATABASE_FILE);
        if !self.goes || !live.try_exists()? {
            return Ok(());
        }
        let scratch = tempfile::tempdir()?;
        let began = self.in_use(&mut self.read(&live, scratch.path())?, main, now)?;
        anyhow::ensure!(
            began.is_empty(),
            "removed nothing, because this began meanwhile: {}",
            began.join("; ")
        );
        Ok(())
    }

    pub(super) fn remove_services(&self, shown: &mut Removal) -> anyhow::Result<()> {
        self.services.remove()?;
        if let Some(prefix) = &self.jobs {
            let runner = jobs::job_runner()?;
            let ended = runner.names(prefix).unwrap_or_default();
            for job in ended {
                if let Err(why) = runner.forget(&job, None) {
                    shown.stays.push(format!(
                        "the ended job {job} in {}: {why}",
                        runner.runner_name()
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn remove(&self) -> anyhow::Result<()> {
        if let Some(file) = &self.listed_in {
            std::fs::remove_file(file)
                .with_context(|| format!("cannot remove {}", file.display()))?;
        }
        if !self.goes {
            return Ok(());
        }
        let cannot = || format!("cannot remove all of {}: run it again", self.dir.display());
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            if entry.file_name() == DATABASE_FILE {
                continue;
            }
            if entry.file_type()?.is_dir() {
                remove_folder(&entry.path()).with_context(cannot)?;
            } else {
                std::fs::remove_file(entry.path()).with_context(cannot)?;
            }
        }
        remove_folder(&self.dir).with_context(cannot)?;
        if self.given.is_symlink() {
            std::fs::remove_file(&self.given).with_context(cannot)?;
        }
        Ok(())
    }
}

fn is_a_state_dir(dir: &Path) -> bool {
    [DATABASE_FILE, LOG_FILE]
        .iter()
        .any(|file| dir.join(file).is_file())
        || std::fs::read_to_string(dir.join(".gitignore"))
            .is_ok_and(|text| text == lane::IGNORES_ITSELF_AND_ALL_IT_HOLDS)
            && dir.ends_with(crate::logging::STATE_DIR_NAME)
}

pub(super) fn remove_folder(folder: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            open_to_its_owner(folder)?;
            std::fs::remove_dir_all(folder)
        }
        removed => removed,
    }
}

fn open_to_its_owner(folder: &Path) -> std::io::Result<()> {
    let mode = folder.metadata()?.permissions().mode();
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode | 0o700))?;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            open_to_its_owner(&entry.path())?;
        }
    }
    Ok(())
}
