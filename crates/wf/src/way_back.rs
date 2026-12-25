use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use os::{Build, JobName, Observed, Os};
use serde::Serialize;
use store::{OpenRunsBuild, Standing};

use crate::run_image::RunImage;

pub const WAY_BACK_DIR: &str = "way-back";
const PARTIAL: &str = ".partial";
const LEAVING: &str = ".leaving";
const STOPS_WITHIN: SignedDuration = SignedDuration::from_secs(20);
const LOOKS_EVERY: SignedDuration = SignedDuration::from_millis(20);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WayBack {
    pub build: Build,
    pub kept_at: Timestamp,
    pub dir: PathBuf,
    #[serde(skip)]
    turn: u64,
}

impl WayBack {
    fn parse(dir: PathBuf) -> Option<WayBack> {
        let name = dir.file_name()?.to_str()?;
        let mut parts = name.splitn(3, '.');
        let turn = parts.next()?.parse().ok()?;
        let kept_at = Timestamp::from_millisecond(parts.next()?.parse().ok()?).ok()?;
        let build = Build::parse(parts.next()?)?;
        Some(WayBack {
            build,
            kept_at,
            dir,
            turn,
        })
    }

    fn named(root: &Path, turn: u64, build: &Build, kept_at: Timestamp) -> Option<WayBack> {
        let millis = kept_at.as_millisecond();
        WayBack::parse(root.join(format!("{turn}.{millis}.{}", build.hex())))
    }

    pub fn line(&self) -> String {
        format!(
            "kept to go back to: wf build {} and the store as it stood at {}, in {}. up --back moves the run there",
            self.build,
            crate::up::local_time(self.kept_at),
            self.dir.display()
        )
    }
}

fn all_in(root: &Path) -> anyhow::Result<Vec<WayBack>> {
    let entries = match fs::read_dir(root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(|| format!("cannot read {}", root.display()))?,
    };
    let mut found = Vec::new();
    for entry in entries {
        found.extend(WayBack::parse(entry?.path()));
    }
    found.sort_by_key(|way_back| way_back.turn);
    Ok(found)
}

pub fn newest(state_dir: &Path) -> anyhow::Result<Option<WayBack>> {
    Ok(all_in(&state_dir.join(WAY_BACK_DIR))?.pop())
}

fn remove_if_there(dir: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn remove_whole(root: &Path, way_back: &WayBack) -> anyhow::Result<()> {
    let leaving = root.join(LEAVING);
    let removed = remove_if_there(&leaving)
        .and_then(|()| fs::rename(&way_back.dir, &leaving))
        .and_then(|()| fs::remove_dir_all(&leaving));
    removed.with_context(|| format!("cannot remove {}", way_back.dir.display()))
}

struct Complete {
    root: PathBuf,
    partial: tempfile::TempDir,
    way_back: WayBack,
}

fn complete(
    state_dir: &Path,
    build: &Build,
    exe: &Path,
    now: Timestamp,
    copy_store: impl FnOnce(&Path) -> Result<(), store::Error>,
) -> anyhow::Result<Complete> {
    let root = state_dir.join(WAY_BACK_DIR);
    fs::create_dir_all(&root)?;
    File::open(state_dir)?.sync_all()?;
    for left in [PARTIAL, LEAVING] {
        remove_if_there(&root.join(left))?;
    }
    let turn = all_in(&root)?.last().map_or(1, |last| last.turn + 1);
    let partial = tempfile::Builder::new()
        .prefix(PARTIAL)
        .rand_bytes(0)
        .tempdir_in(&root)?;
    let name = exe.file_name().context("a wf build needs a file name")?;
    let kept_exe = partial.path().join(name);
    let kept_store = partial.path().join(crate::commands::DATABASE_FILE);
    fs::hard_link(exe, &kept_exe)?;
    copy_store(&kept_store)?;
    for written in [&kept_exe, &kept_store, partial.path()] {
        File::open(written)?.sync_all()?;
    }
    Ok(Complete {
        way_back: WayBack::named(&root, turn, build, now)
            .context("the folder that keeps a wf build has a name wf cannot read back")?,
        root,
        partial,
    })
}

impl Complete {
    fn publish(self) -> anyhow::Result<Published> {
        fs::rename(self.partial.path(), &self.way_back.dir)?;
        let _ = self.partial.keep();
        let published = Published {
            root: self.root,
            way_back: self.way_back,
        };
        if let Err(error) = File::open(&published.root).and_then(|root| root.sync_all()) {
            published.retract();
            return Err(error.into());
        }
        Ok(published)
    }
}

struct Published {
    root: PathBuf,
    way_back: WayBack,
}

impl Published {
    fn retract(self) {
        if let Err(error) = remove_whole(&self.root, &self.way_back) {
            tracing::warn!(name: "up.way_back_not_retracted", why = %format!("{error:#}"), "up.way_back_not_retracted");
        }
    }

    fn replace_the_last(self) -> WayBack {
        let removed = all_in(&self.root).and_then(|all| {
            all.iter()
                .filter(|earlier| earlier.turn != self.way_back.turn)
                .try_for_each(|earlier| remove_whole(&self.root, earlier))
        });
        if let Err(error) = removed {
            tracing::warn!(name: "up.last_way_back_not_removed", why = %format!("{error:#}"), "up.last_way_back_not_removed");
        }
        self.way_back
    }
}

fn intact(state_dir: &Path, build: &Build) -> anyhow::Result<PathBuf> {
    let exe = crate::run_image::kept(state_dir, build)?;
    let found = Build::of_file(&exe)?;
    anyhow::ensure!(
        found == *build,
        "{} is no longer wf build {build}",
        exe.display()
    );
    Ok(exe)
}

pub fn intact_exe(kept: &WayBack) -> anyhow::Result<PathBuf> {
    for entry in fs::read_dir(&kept.dir)? {
        let path = entry?.path();
        let is_store = path.file_name().is_some_and(|name| {
            name.to_string_lossy()
                .starts_with(crate::commands::DATABASE_FILE)
        });
        if !is_store && Build::of_file(&path)? == kept.build {
            return Ok(path);
        }
    }
    anyhow::bail!(
        "up --back changed nothing: {} no longer holds wf build {}",
        kept.dir.display(),
        kept.build
    )
}

pub fn use_up(state_dir: &Path) -> anyhow::Result<()> {
    let root = state_dir.join(WAY_BACK_DIR);
    for kept in all_in(&root)? {
        remove_whole(&root, &kept)?;
    }
    Ok(())
}

pub struct Leaving<'a> {
    os: &'a dyn Os,
    clock: &'a dyn lane::Clock,
    state_dir: &'a Path,
    keeper: Option<JobName>,
    keeper_stopped: bool,
    published: Option<Published>,
    may_have_left: bool,
    nothing_kept: Option<String>,
}

impl<'a> Leaving<'a> {
    pub fn new(
        _no_other_up_runs: &RunImage,
        os: &'a dyn Os,
        clock: &'a dyn lane::Clock,
        state_dir: &'a Path,
        keeper: Option<JobName>,
    ) -> Leaving<'a> {
        Leaving {
            os,
            clock,
            state_dir,
            keeper,
            keeper_stopped: false,
            published: None,
            may_have_left: false,
            nothing_kept: None,
        }
    }

    pub fn leave(&mut self, standing: &Standing<'_>, onto: &Build) -> anyhow::Result<()> {
        if let Some(earlier_try) = self.published.take() {
            earlier_try.retract();
        }
        let Some(from) = standing
            .open_runs_build()?
            .filter(|from| from.build != *onto)
        else {
            return Ok(());
        };
        let span =
            tracing::info_span!("up_leaves", run = from.run, from = %from.build, onto = %onto);
        let _entered = span.enter();
        if !from.opens_the_store {
            let kept = newest(self.state_dir)?.is_some_and(|kept| kept.build == from.build);
            if !kept {
                self.keeps_nothing(format!(
                    "the store had already moved to a schema that wf build {} cannot open",
                    from.build
                ));
            }
            return Ok(());
        }
        let exe = match intact(self.state_dir, &from.build) {
            Ok(exe) => exe,
            Err(gone) => {
                self.keeps_nothing(format!("{gone:#}"));
                return Ok(());
            }
        };
        let now = self.clock.now();
        let complete = complete(self.state_dir, &from.build, &exe, now, |copy| {
            standing.copy_to(copy)
        })
        .with_context(|| {
            format!(
                "up moved nothing: it could not keep wf build {} and a copy of its store in {} to go back to",
                from.build,
                self.state_dir.join(WAY_BACK_DIR).display()
            )
        })?;
        if !standing.migrates() {
            self.stop_its_writers(standing, &from).context(
                "up moved nothing: what the run's lanes and landers still write would be missing from the copy of the store it keeps",
            )?;
        }
        let published = complete.publish().context(
            "up moved nothing: it could not put the copy of the store it made in its place",
        )?;
        tracing::info!(name: "up.way_back_kept", dir = %published.way_back.dir.display(), "up.way_back_kept");
        self.published = Some(published);
        Ok(())
    }

    fn keeps_nothing(&mut self, why: String) {
        tracing::warn!(name: "up.no_way_back", why, "up.no_way_back");
        self.nothing_kept = Some(why);
    }

    fn stop_its_writers(
        &mut self,
        standing: &Standing<'_>,
        from: &OpenRunsBuild,
    ) -> anyhow::Result<()> {
        if let Some(keeper) = self.keeper.clone()
            && self.alive(&keeper)?
        {
            self.keeper_stopped = true;
            self.stop(&[keeper])?;
        }
        let members = standing
            .sql()
            .prepare("SELECT name, tag FROM job WHERE ended_at IS NULL AND tag IS NOT NULL")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<(String, String)>, _>>()?;
        let mut writers = Vec::new();
        for (name, tag) in members {
            let stops = lane::MemberTag::parse(&tag).is_some_and(|member| {
                member.run.0 == from.run && member.seat != tracker::STACK_LANDER_SEAT
            });
            if stops {
                let name = JobName::new(name)?;
                if self.alive(&name)? {
                    writers.push(name);
                }
            }
        }
        self.stop(&writers)
    }

    fn alive(&self, name: &JobName) -> anyhow::Result<bool> {
        match self.os.observe(name) {
            Observed::Starting | Observed::Running { .. } => Ok(true),
            Observed::Absent
            | Observed::NotStarted
            | Observed::Ended(_)
            | Observed::Lost { .. } => Ok(false),
            Observed::Unknown { why } => anyhow::bail!("cannot tell whether {name} runs: {why}"),
        }
    }

    fn stop(&self, names: &[JobName]) -> anyhow::Result<()> {
        for name in names {
            self.os.stop(name)?;
            tracing::info!(name: "up.stopped", job = %name, "up.stopped");
        }
        let watch = lane::Stopwatch::start(self.clock);
        for name in names {
            while self.alive(name)? {
                anyhow::ensure!(
                    watch.elapsed(self.clock) < STOPS_WITHIN,
                    "{name} still ran {STOPS_WITHIN:#} after it was told to stop"
                );
                self.clock.sleep(LOOKS_EVERY);
            }
        }
        Ok(())
    }

    pub fn may_have_left(&mut self) {
        self.may_have_left = true;
    }

    pub fn failed(self) {
        if !self.may_have_left
            && let Some(published) = self.published
        {
            published.retract();
        }
        if self.keeper_stopped
            && let Some(keeper) = &self.keeper
            && let Err(error) = self.os.start_service(keeper, false)
        {
            tracing::error!(name: "up.keeper_not_started_again", keeper = %keeper, why = %error, "up.keeper_not_started_again: up stopped the run's keeper and could not start it again, so nothing brings the lanes back until up runs again");
        }
    }

    pub fn moved(self) -> (Option<WayBack>, Option<String>) {
        (
            self.published.map(Published::replace_the_last),
            self.nothing_kept,
        )
    }
}

#[cfg(test)]
mod tests;
