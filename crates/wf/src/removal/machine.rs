use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, ensure};
use os::DiskWalk;
use store::Store;
use tracker::Runs;

use super::shown::{Item, Kind, Removal};
use super::state::Services;
use crate::commands::DATABASE_FILE;
use crate::factories_here::{FactoriesHere, KeptHere, Listed};
use crate::file_trust::FileTrust;
use crate::install::{Edit, Install, OwnSettings, SHIM_DIR, pinned};
use crate::logging::STATE_DIR_NAME;
use crate::output::Output;
use crate::session_server::SessionServer;
use crate::up::SERVICE_DIR_ENV;

const SHIM_HEADER: u64 = 512;

#[derive(Default)]
struct Plan {
    shown: Removal,
    files: BTreeMap<PathBuf, Kind>,
    services: Services,
    settings: Vec<Edit>,
    folders: BTreeSet<PathBuf>,
    protected: BTreeSet<(PathBuf, Option<PathBuf>)>,
    quiet: Vec<fs::File>,
    with_a_harness: BTreeSet<(PathBuf, PathBuf)>,
}

pub(super) fn remove(yes: bool, out: Output) -> anyhow::Result<ExitCode> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .context("removed nothing: set HOME to the absolute path of your home folder")?;
    let here = FactoriesHere::of_this_process()
        .context("removed nothing: cannot find this machine's list of factories")?;
    let _span = tracing::info_span!("remove.machine", yes, home = %home.display()).entered();
    let mut plan = Plan::default();
    plan.shown.machine = true;
    plan.factories(&here)?;
    plan.look(&home)?;
    plan.commands_for_the_repositories()?;
    if yes && plan.shown.in_the_way.is_empty() {
        plan.quiet.clear();
        let mut again = Plan::default();
        again.factories(&here)?;
        if again.protected != plan.protected {
            again.shown.in_the_way.push("the list of factories changed while it was being checked: run remove --machine again".to_owned());
        }
        if again.shown.in_the_way.is_empty() {
            plan.carry_out(&home)?;
            plan.shown.removed = true;
        } else {
            plan.shown.in_the_way = again.shown.in_the_way;
        }
    }
    out.show(&plan.shown)?;
    ensure!(
        !yes || plan.shown.in_the_way.is_empty(),
        "{}",
        plan.shown.refusal()
    );
    Ok(ExitCode::SUCCESS)
}

impl Plan {
    fn factories(&mut self, here: &FactoriesHere) -> anyhow::Result<()> {
        for entry in here.all()? {
            let listed = match entry {
                Ok(listed) => listed,
                Err(unread) => {
                    if here.is_entry(&unread.file) {
                        self.shown.in_the_way.push(format!(
                            "cannot check the factory listed in {}: {}. Repair its entry first",
                            unread.file.display(),
                            unread.why
                        ));
                    }
                    continue;
                }
            };
            let dir = &listed.state_dir;
            self.file(here.file_of(dir), Kind::MachineList)?;
            self.protected
                .insert((dir.clone(), listed.repository.clone()));
            if let Some(top) = &listed.repository
                && top.is_dir()
            {
                self.with_a_harness.insert((top.clone(), dir.clone()));
            }
            if let Err(why) = self.check(&listed) {
                self.shown.in_the_way.push(format!(
                    "cannot check {} for an open run or session server: {why:#}. Check its state with the wf that wrote it",
                    dir.display()
                ));
            }
        }
        Ok(())
    }

    fn commands_for_the_repositories(&mut self) -> anyhow::Result<()> {
        let this = os::executable()?.canonicalize()?;
        let goes = self
            .files
            .keys()
            .any(|file| file.canonicalize().is_ok_and(|file| file == this));
        let launcher = goes
            .then(|| {
                self.with_a_harness
                    .iter()
                    .find_map(|(top, _)| launcher_of(top))
            })
            .flatten();
        let any_program = match &launcher {
            Some(launcher) => format!("sh {}", quoted(launcher)),
            None => crate::person_command::this_program_from_any_folder()
                .context("cannot tell which program to run to remove the harness")?,
        };
        for (top, dir) in &self.with_a_harness {
            let own = launcher_of(top);
            if goes && own.is_none() && launcher.is_none() {
                self.shown.in_the_way.push(format!(
                    "{} still has its harness, and this removes {}, the program that takes it out: run the command for that repository first",
                    top.display(),
                    this.display()
                ));
            }
            let program = match own {
                Some(own) => format!("sh {}", quoted(own.strip_prefix(top)?)),
                None => any_program.clone(),
            };
            self.shown
                .repositories
                .push(repository_command(top, dir, &program));
        }
        Ok(())
    }

    fn check(&mut self, listed: &Listed) -> anyhow::Result<()> {
        let dir = &listed.state_dir;
        let at = listed.repository.as_ref().unwrap_or(dir).display();
        if dir.try_exists()? {
            let folder = fs::File::open(dir)?;
            let busy = match folder.try_lock() {
                Ok(()) => {
                    self.quiet.push(folder);
                    SessionServer::any_running_in(dir)?
                }
                Err(fs::TryLockError::WouldBlock) => true,
                Err(fs::TryLockError::Error(error)) => return Err(error.into()),
            };
            if busy {
                self.shown.in_the_way.push(format!(
                    "{at} has a session server running or a run starting: close the session or wait for up to finish"
                ));
            }
        }
        let live = dir.join(DATABASE_FILE);
        if !live.try_exists()? {
            if let Ok(id) = listed.store.parse() {
                self.services.without_store(id, entries(&unit_dir())?)?;
            }
            return Ok(());
        }
        let scratch = tempfile::tempdir()?;
        let mut untouched = Store::open_untouched(&live, scratch.path())?;
        let store = &mut untouched.store;
        if let Some(run) = Runs::new(store).open_run()? {
            self.shown.in_the_way.push(format!(
                "{at} has an open run ({}): end it with down first",
                run.id
            ));
        }
        self.services.look(store)
    }

    fn file(&mut self, path: PathBuf, kind: Kind) -> anyhow::Result<()> {
        if path.try_exists()? && path.symlink_metadata()?.is_file() {
            self.files.insert(path, kind);
        }
        Ok(())
    }

    fn look(&mut self, home: &Path) -> anyhow::Result<()> {
        self.programs(home)?;
        self.shared(home)?;
        self.records_of_jobs_on_a_mac(home)?;
        self.settings = OwnSettings::of_this_person().without_private_servers(None)?;
        let mut disk = DiskWalk::default();
        super::private::show(&self.settings, &mut self.shown, &mut disk);
        for (path, kind) in &self.files {
            self.shown.items.push(Item {
                kind: *kind,
                what: path.display().to_string(),
                used: Some(disk.measure(path)),
            });
        }
        let units = unit_dir();
        self.services.show(&mut self.shown);
        let mut unit_files = Vec::new();
        for name in self.services.unit_files() {
            let path = units.join(name);
            if path.try_exists()? {
                unit_files.push(path);
            }
        }
        if !unit_files.is_empty() {
            self.folders.insert(units);
        }
        let real_home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
        for path in self
            .files
            .keys()
            .chain(self.settings.iter().map(|edit| &edit.path))
            .chain(&self.folders)
            .chain(&unit_files)
        {
            if let Err(why) = self.outside(path, home, &real_home) {
                self.shown.in_the_way.push(format!("{why:#}"));
            }
        }
        self.shown.items.sort_by_key(|item| item.kind);
        Ok(())
    }

    fn outside(&self, path: &Path, home: &Path, real_home: &Path) -> anyhow::Result<()> {
        let real = path
            .canonicalize()
            .with_context(|| format!("cannot check where {} leads", path.display()))?;
        let directly_at_home = path
            .strip_prefix(home)
            .is_ok_and(|part| real_home.join(part) == real);
        ensure!(
            !self.protected.iter().any(|(dir, top)| {
                real.starts_with(dir)
                    || top.as_ref().is_some_and(|top| {
                        real.starts_with(top) && !(top == real_home && directly_at_home)
                    })
            }),
            "{} is inside a listed repository or its state directory: remove the harness there first or move the file",
            path.display()
        );
        Ok(())
    }

    fn programs(&mut self, home: &Path) -> anyhow::Result<()> {
        for path in entries(&home.join(SHIM_DIR))? {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !path.symlink_metadata()?.is_file() {
                continue;
            }
            let mut header = Vec::new();
            if let Ok(file) = fs::File::open(&path) {
                file.take(SHIM_HEADER).read_to_end(&mut header)?;
                if Install::is_shim(name, &String::from_utf8_lossy(&header)) {
                    self.file(path, Kind::Program)?;
                }
            }
        }
        if let Some(cache) = pinned::cache() {
            for dir in entries(&cache)? {
                if dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(pinned::is_launcher_cache)
                    && dir.symlink_metadata()?.is_dir()
                {
                    self.file(dir.join("wf"), Kind::Cached)?;
                }
            }
            let builds = cache.join("builds");
            for path in entries(&builds)? {
                if path.symlink_metadata()?.is_file() && is_digest(&path) {
                    self.file(path, Kind::Cached)?;
                }
            }
            if builds.is_dir() {
                self.folders.insert(builds);
            }
        }
        Ok(())
    }

    fn shared(&mut self, home: &Path) -> anyhow::Result<()> {
        let machine = jobs::machine_file();
        for path in [
            machine.with_extension("lock"),
            machine.with_extension("changes.json"),
            machine.with_extension("for-a-while.json"),
            machine,
            crate::hosts::hosts_file(),
        ] {
            self.file(path, Kind::Settings)?;
        }
        let state = home.join(".local/state");
        let usage = state.join(lane::USAGE_FILE);
        let github = state.join(lane::GITHUB_FILE);
        for base in std::iter::once(&usage)
            .chain(lane::usage_file().as_ref().filter(|path| **path != usage))
        {
            for plan in [lane::Plan::Claude, lane::Plan::Codex] {
                self.reading(plan.file(base))?;
            }
        }
        for base in std::iter::once(&github)
            .chain(lane::github_file().as_ref().filter(|path| **path != github))
        {
            self.reading(base.clone())?;
            self.reading(lane::outage_file(base))?;
            self.reading(base.with_added_extension("visibility.json"))?;
            if let Some(dir) = base.parent() {
                for path in entries(dir)? {
                    if is_github_cache(&path, base) {
                        self.file(path, Kind::Readings)?;
                    }
                }
            }
        }
        if let Some(kept) = KeptHere::of_this_process() {
            for path in entries(&FileTrust::records_in(&kept.dir))? {
                if path.symlink_metadata()?.is_file() && FileTrust::is_record(&path) {
                    self.file(path, Kind::FileTrust)?;
                }
            }
        }
        Ok(())
    }

    fn records_of_jobs_on_a_mac(&mut self, home: &Path) -> anyhow::Result<()> {
        let folder = os::machine_folder(os::System::MacOs, |_| Some(home.into()))?;
        let kept = os::MachineFiles::kept_in(&folder)?;
        for job in kept.running_jobs {
            self.shown
                .in_the_way
                .push(format!("the job {job} is running: stop it first"));
        }
        self.files
            .extend(kept.files.into_iter().map(|file| (file, Kind::JobRecords)));
        self.folders.extend(kept.folders);
        Ok(())
    }

    fn reading(&mut self, path: PathBuf) -> anyhow::Result<()> {
        self.file(path.with_extension("lock"), Kind::Readings)?;
        self.file(path, Kind::Readings)
    }

    fn carry_out(&mut self, home: &Path) -> anyhow::Result<()> {
        self.services.remove()?;
        for edit in &self.settings {
            edit.make()?;
            if edit.removes_the_file()
                && let Some(parent) = edit.path.parent()
            {
                self.folders.insert(parent.to_owned());
            }
        }
        let mut files: Vec<_> = self.files.iter().collect();
        files.sort_by_key(|(_, kind)| **kind == Kind::MachineList);
        for (path, _) in files {
            fs::remove_file(path).with_context(|| format!("cannot remove {}", path.display()))?;
            if let Some(folder) = path.parent() {
                self.folders.insert(folder.to_owned());
            }
        }
        for folder in self.folders.iter().rev() {
            for dir in folder.ancestors() {
                if !dir.starts_with(home) || dir == home || dir.is_symlink() {
                    break;
                }
                match fs::remove_dir(dir) {
                    Ok(()) => {}
                    Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => break,
                    Err(error) if error.kind() == ErrorKind::NotFound => break,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(())
    }
}

fn quoted(path: &Path) -> String {
    lane::shell_join(&[path.display().to_string()])
}

fn launcher_of(top: &Path) -> Option<PathBuf> {
    [top.to_owned(), crate::own_harness::folder_of(top)]
        .into_iter()
        .find(|folder| matches!(pinned::PinnedHere::of_the_launcher_in(folder), Ok(Some(_))))
        .map(|folder| folder.join(pinned::PINNED_LAUNCHER))
        .filter(|launcher| launcher.is_file())
}

fn repository_command(top: &Path, dir: &Path, program: &str) -> String {
    let state = if dir == top.join(STATE_DIR_NAME) && std::env::var_os(lane::WF_STATE_DIR).is_none()
    {
        String::new()
    } else {
        format!(" --state-dir {}", quoted(dir))
    };
    format!("cd {} && {program} remove --yes{state}", quoted(top))
}

fn unit_dir() -> PathBuf {
    std::env::var_os(SERVICE_DIR_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| jobs::config_dir().join("systemd/user"))
}

fn entries(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    match fs::read_dir(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        entries => entries?.map(|entry| Ok(entry?.path())).collect(),
    }
}

fn is_digest(path: &Path) -> bool {
    let Some((device, inode)) = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.split_once('-'))
    else {
        return false;
    };
    if u64::from_str_radix(device, 16).is_err() || u64::from_str_radix(inode, 16).is_err() {
        return false;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    text.trim_end()
        .split_once('\n')
        .is_some_and(|(line, seal)| {
            line.starts_with("device ") && os::Build::of(line.as_bytes()).hex() == seal
        })
}

fn is_github_cache(path: &Path, github: &Path) -> bool {
    let Some(tail) = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(github.file_name()?.to_str()?))
        .and_then(|suffix| suffix.strip_prefix('.'))
    else {
        return false;
    };
    let Some((kind, key)) = tail.split_once('-') else {
        return false;
    };
    let Some((digest, extension)) = key.split_once('.') else {
        return false;
    };
    matches!(kind, "held" | "issues" | "roles" | "titles")
        && os::Build::parse(digest).is_some()
        && (matches!(extension, "json" | "lock") || (kind == "titles" && extension == "asked.lock"))
}
