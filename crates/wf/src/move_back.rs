use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use lane::{FoundOutside, LookOutside};
use machines::Machine;
use machines::move_back::{Event, State};
use machines::unit::State as UnitState;
use os::{Build, JobName, Observed, Os};
use serde::Serialize;
use store::{Carry, Found};
use tracker::{Acting, Run, Settles, UnitId};

use crate::output::Render;
use crate::way_back::WayBack;

pub const SET_ASIDE_DIR: &str = "set-aside";
const RUN_ENVIRONMENT: &str = "run_environment";
const PREPARED_PREFIX: &str = ".going-back-";
const STOPS_WITHIN: SignedDuration = SignedDuration::from_mins(1);
const LOOKS_EVERY: SignedDuration = SignedDuration::from_millis(20);
pub const NOTHING_KEPT: &str = "up --back changed nothing: no wf build and store are kept to go back to. up keeps them when it moves a run to another wf build, and going back uses them up";

pub struct Ground<'a> {
    pub os: &'a dyn Os,
    pub clock: &'a dyn lane::Clock,
    pub factory: &'a str,
    pub state_dir: &'a Path,
    pub repo: &'a lane::Repo,
    pub gh: &'a lane::Gh,
    pub passed_env: BTreeMap<String, String>,
    pub acting: &'a Acting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitMoves {
    pub unit: i64,
    pub title: String,
    pub in_the_kept_store: Option<String>,
    pub now: String,
    pub then: String,
    pub why: String,
}

#[derive(Debug, Serialize)]
pub struct BackLine {
    pub run: i64,
    pub from: Option<Build>,
    pub to: Build,
    pub kept_at: Timestamp,
    pub dry_run: bool,
    pub units: Vec<UnitMoves>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set_aside: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub only_opened_by: Option<PathBuf>,
}

fn is_of_a_stack_lander(tag: &str) -> bool {
    [lane::STACK_GATE_TAG, lane::CONFLICT_TAG]
        .iter()
        .any(|of| tag.starts_with(of))
}

impl Render for BackLine {
    fn human(&self) -> String {
        let from = self.from.as_ref().map_or_else(
            || String::from("a wf build it does not name"),
            |from| format!("wf build {from}"),
        );
        let does = if self.dry_run {
            "up --back would move"
        } else {
            "moved"
        };
        let mut text = format!(
            "{does} run {} back from {from} to wf build {} and the store as it stood at {}",
            self.run,
            self.to,
            crate::up::local_time(self.kept_at)
        );
        if self.units.is_empty() {
            text.push_str("\nno unit changed since then");
        } else {
            text.push_str("\nthe units that changed since then:");
        }
        for unit in &self.units {
            let was = unit.in_the_kept_store.as_ref().map_or_else(
                || String::from("not in the kept store"),
                |state| format!("{state} in the kept store"),
            );
            text.push_str(&format!(
                "\n  unit {} {:?}: {was}, {} now, {} after going back: {}",
                unit.unit, unit.title, unit.now, unit.then, unit.why
            ));
        }
        if let Some(aside) = &self.set_aside {
            text.push_str(&format!(
                "\nthe store it replaced is set aside in {}",
                aside.display()
            ));
        }
        if let Some(exe) = &self.only_opened_by {
            text.push_str(&format!(
                "\nthe store is at an older schema now, which this wf build does not open: run status and every other command with {} until the run moves on. up from this wf build would move it there again",
                exe.display()
            ));
        }
        text
    }
}

struct Decided {
    id: UnitId,
    settles: Option<Settles>,
    untrue: bool,
    with_the_owner: bool,
    branch: String,
    shown: UnitMoves,
}

struct Prepared {
    carry: Carry,
    units: Vec<Decided>,
}

struct Moves {
    state: State,
    run: i64,
}

impl Moves {
    fn on(&mut self, event: Event) -> anyhow::Result<()> {
        let from = self.state;
        self.state = machines::step(from, event)?;
        tracing::info!(
            name: "up.move_back",
            machine = State::NAME,
            run = self.run,
            from = %from,
            event = %event,
            to = %self.state,
            "up.move_back"
        );
        Ok(())
    }
}

fn held_by_a_person(unit: &tracker::Unit) -> bool {
    machines::unit::is_held(unit.state)
        && unit.holder.as_deref().is_some_and(lane::held_by_a_session)
}

fn settles(stands: &tracker::CarriedUnit, found: FoundOutside) -> (Option<Settles>, bool, String) {
    let state = stands.unit.state;
    if held_by_a_person(&stands.unit) {
        return (
            None,
            false,
            String::from("it stays with the session someone opened to work on it"),
        );
    }
    match (state, found) {
        (UnitState::Dropped, _) => (None, false, String::from("it was dropped, and stays so")),
        (_, FoundOutside::Landed { commit, by }) => {
            let by = by.map_or_else(String::new, |by| format!(" by {by}"));
            let why = format!("its change landed as {commit}{by}");
            (Some(Settles::Landed { commit }), false, why)
        }
        (UnitState::Done, _) if stands.may_have_landed_as.is_empty() => (
            None,
            false,
            String::from("it finished with nothing to land, and stays done"),
        ),
        (UnitState::Done, _) => (
            Some(Settles::NeedsTheOwner),
            true,
            format!(
                "the store it leaves says it landed as {}, which is not on the branch: look at what became of its change, then requeue or drop it",
                stands.may_have_landed_as.join(" or ")
            ),
        ),
        (_, FoundOutside::IssueClosed { key }) => (
            Some(Settles::NeedsTheOwner),
            false,
            format!(
                "{key} is closed and no change of this unit landed: drop it, or reopen the issue and requeue it"
            ),
        ),
        (UnitState::Stuck | UnitState::Parked, _) => {
            (None, false, format!("it stays {state} until you act"))
        }
        (_, FoundOutside::PullRequest { url }) => (
            Some(Settles::Resumes),
            false,
            format!(
                "its next attempt starts from the work on {}, and {url} stays its pull request",
                stands.branch
            ),
        ),
        (_, FoundOutside::PullRequestClosed { url }) => (
            Some(Settles::SetAside),
            false,
            format!(
                "{url}, its pull request, was closed without being merged: unpark it to try again from the work on {}, or drop it",
                stands.branch
            ),
        ),
        (_, FoundOutside::Branch { commit }) => (
            Some(Settles::Resumes),
            false,
            format!(
                "its next attempt starts from {commit}, the work on {}",
                stands.branch
            ),
        ),
        (_, FoundOutside::Nothing) => (
            Some(Settles::Resumes),
            false,
            String::from("it has no commit, branch or pull request to go on from"),
        ),
    }
}

fn decide(carry: &Carry, id: UnitId, outside: &LookOutside<'_>) -> anyhow::Result<Decided> {
    let stands = tracker::carried_unit(carry.sql(), id)?;
    let was = tracker::state_in_the_kept_store(carry.sql(), id)?;
    let (settles, untrue, why) = settles(&stands, outside.find(&stands)?);
    let begins = match &was {
        Some(was) if untrue => was.parse().unwrap_or(UnitState::Queued),
        None if untrue => UnitState::Queued,
        _ => stands.unit.state,
    };
    let then = match &settles {
        Some(settles) => tracker::becomes(begins, settles)?,
        None => begins,
    };
    Ok(Decided {
        id,
        settles,
        untrue,
        with_the_owner: held_by_a_person(&stands.unit),
        branch: stands.branch,
        shown: UnitMoves {
            unit: id.0,
            title: stands.unit.title,
            in_the_kept_store: was,
            now: stands.unit.state.to_string(),
            then: then.to_string(),
            why,
        },
    })
}

impl Prepared {
    fn settle(&mut self, outside: &LookOutside<'_>, now: Timestamp) -> anyhow::Result<()> {
        for unit in &self.units {
            let Some(settles) = &unit.settles else {
                continue;
            };
            if unit.untrue {
                self.carry.forget_moves_of(unit.id.0)?;
            }
            if *settles == Settles::Resumes {
                outside.keep_a_branch_to_resume_from(&unit.branch)?;
            }
            let mut change = self.carry.change()?;
            let note = format!(
                "the run moved back to an earlier wf build: {}",
                unit.shown.why
            );
            tracker::settle_carried(&mut change, unit.id, settles, &note, now)?;
            change.commit()?;
        }
        Ok(())
    }

    fn shown(&self) -> Vec<UnitMoves> {
        self.units.iter().map(|unit| unit.shown.clone()).collect()
    }
}

fn open_run(carry: &Carry) -> anyhow::Result<Run> {
    tracker::open_run_in(&carry.the_store_it_leaves()?)?
        .context("up --back changed nothing: no run is open, so there is none to move back")
}

struct Going<'a> {
    ground: &'a Ground<'a>,
    kept: WayBack,
    kept_exe: PathBuf,
    kept_schema: i64,
    live: PathBuf,
    keeper: JobName,
    keepers_env: BTreeMap<String, String>,
}

impl Going<'_> {
    fn prepare(&self, dir: &Path, outside: &LookOutside<'_>) -> anyhow::Result<Prepared> {
        let kept = self.kept.dir.join(crate::commands::DATABASE_FILE);
        let mut carry = Carry::onto_a_copy(&kept, &self.live, dir)?;
        let changed = carry.units_changed()?;
        carry.carry()?;
        let units = changed
            .into_iter()
            .map(|id| decide(&carry, UnitId(id), outside))
            .collect::<anyhow::Result<_>>()?;
        Ok(Prepared { carry, units })
    }

    fn alive(&self, name: &JobName) -> anyhow::Result<bool> {
        match self.ground.os.observe(name) {
            Observed::Starting | Observed::Running { .. } => Ok(true),
            Observed::Absent
            | Observed::NotStarted
            | Observed::Ended(_)
            | Observed::Lost { .. } => Ok(false),
            Observed::Unknown { why } => anyhow::bail!("cannot tell whether {name} runs: {why}"),
        }
    }

    fn stop(&self, names: Vec<JobName>) -> anyhow::Result<()> {
        let mut stopping = Vec::new();
        for name in names {
            if self.alive(&name)? {
                self.ground.os.stop(&name)?;
                tracing::info!(name: "up.stopped", job = %name, "up.stopped");
                stopping.push(name);
            }
        }
        let clock = self.ground.clock;
        let watch = lane::Stopwatch::start(clock);
        for name in &stopping {
            while self.alive(name)? {
                anyhow::ensure!(
                    watch.elapsed(clock) < STOPS_WITHIN,
                    "{name} still ran {STOPS_WITHIN:#} after it was told to stop"
                );
                clock.sleep(LOOKS_EVERY);
            }
        }
        Ok(())
    }

    fn stop_members(&self, carry: &Carry) -> anyhow::Result<()> {
        self.stop(vec![self.keeper.clone()])?;
        let mut members = Vec::new();
        for (name, tag) in tracker::live_job_tags(carry.sql())? {
            if lane::MemberTag::parse(&tag).is_some() || is_of_a_stack_lander(&tag) {
                members.push(JobName::new(name)?);
            }
        }
        self.stop(members)
    }

    fn stop_work_of(&self, prepared: &Prepared) -> anyhow::Result<()> {
        let mut jobs = Vec::new();
        for (name, tag) in tracker::live_job_tags(prepared.carry.sql())? {
            let moves = lane::attempt_of_job(&tag).is_some_and(|(of, _)| {
                prepared
                    .units
                    .iter()
                    .any(|unit| unit.id == of && !unit.with_the_owner)
            });
            if moves {
                jobs.push(JobName::new(name)?);
            }
        }
        self.stop(jobs)
    }

    fn record_what_ended(&self, carry: &mut Carry, now: Timestamp) -> anyhow::Result<()> {
        carry.change_what_it_leaves(|left| -> anyhow::Result<()> {
            let live = tracker::live_job_tags(left.sql()?)?;
            let mut jobs = jobs::Jobs::new(left, self.ground.os);
            for (name, _) in live {
                if let Some(job) = jobs.by_name(&JobName::new(name)?)? {
                    jobs.observe(job.id, now)?;
                }
            }
            Ok(())
        })??;
        Ok(())
    }

    fn start_keeper_again(&self) {
        if let Err(error) = self.ground.os.start_service(&self.keeper, false) {
            tracing::error!(name: "up.keeper_not_started_again", keeper = %self.keeper, why = %error, "up.keeper_not_started_again: up --back stopped the run's keeper and could not start it again, so nothing brings the lanes back until up runs again");
        }
    }

    fn install(&self, image: &mut crate::run_image::RunImage) -> anyhow::Result<PathBuf> {
        let os = self.ground.os;
        let exe = image.publish()?.to_path_buf();
        let mut service = crate::up::KeeperService {
            factory: self.ground.factory,
            exe: &exe.to_string_lossy(),
            state_dir: self.ground.state_dir,
            root: &self.ground.repo.root,
            env: self.keepers_env.clone(),
        }
        .service(self.keeper.clone());
        if self.kept_schema < store::schema_with(RUN_ENVIRONMENT)? {
            service.env.remove(crate::up::ENVIRONMENT_ENV);
        }
        os.install_service(&service)?;
        Ok(exe)
    }

    fn image(&self) -> anyhow::Result<crate::run_image::RunImage> {
        crate::run_image::copy_of(
            self.ground.state_dir,
            &self.kept.build,
            &self.kept_exe,
            &self.kept_exe,
        )
    }

    fn start(&self, moves: &mut Moves) -> anyhow::Result<()> {
        self.ground.os.start_service(&self.keeper, true)?;
        moves.on(Event::Start)?;
        crate::way_back::use_up(self.ground.state_dir)
    }

    fn replace_the_store(
        &self,
        moves: &mut Moves,
        dir: &Path,
        outside: &LookOutside<'_>,
        image: &mut crate::run_image::RunImage,
    ) -> anyhow::Result<BackLine> {
        let mut prepared = self.prepare(dir, outside)?;
        self.stop_members(&prepared.carry)?;
        self.stop_work_of(&prepared)?;
        let now = self.ground.clock.now();
        self.record_what_ended(&mut prepared.carry, now)?;
        prepared.settle(outside, now)?;
        let run = open_run(&prepared.carry)?;
        let mut change = prepared.carry.change()?;
        tracker::bring_back_seats(&mut change, run.id, self.ground.acting, now)?;
        change.commit()?;
        prepared.carry.onto_build(&self.kept.build, now)?;
        let mut line = BackLine {
            set_aside: Some(self.set_aside(&run)?),
            ..self.line(&run, prepared.shown(), false)
        };
        let ready = prepared.carry.finish()?;
        moves.on(Event::Install)?;
        line.only_opened_by = self.only_opened_by(self.install(image)?);
        store::swap_in(&ready, &self.live)?;
        moves.on(Event::Swap)?;
        tracker::log_moved_back(self.ground.acting, &run, &self.kept.build);
        for unit in &line.units {
            tracing::info!(name: "up.unit_carried", unit = unit.unit, was = unit.in_the_kept_store, now = unit.now, then = unit.then, why = unit.why, "up.unit_carried");
        }
        Ok(line)
    }

    fn set_aside(&self, run: &Run) -> anyhow::Result<PathBuf> {
        let dir = self.ground.state_dir.join(SET_ASIDE_DIR);
        std::fs::create_dir_all(&dir)?;
        let of = run
            .build
            .as_ref()
            .map_or_else(|| String::from("unnamed"), |of| of.build.hex().to_owned());
        let aside = dir.join(format!("{}.{of}.db", self.kept.kept_at.as_millisecond()));
        store::set_aside(&self.live, &aside)?;
        Ok(aside)
    }

    fn only_opened_by(&self, exe: PathBuf) -> Option<PathBuf> {
        (self.kept_schema != store::SCHEMA_VERSION).then_some(exe)
    }

    fn line(&self, run: &Run, units: Vec<UnitMoves>, dry_run: bool) -> BackLine {
        BackLine {
            run: run.id.0,
            from: run.build.as_ref().map(|run| run.build.clone()),
            to: self.kept.build.clone(),
            kept_at: self.kept.kept_at,
            dry_run,
            units,
            set_aside: None,
            only_opened_by: None,
        }
    }
}

impl Ground<'_> {
    fn env_for_the_kept_keeper(
        &self,
        keeper: &JobName,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        let installed = self.os.service_env(keeper)?;
        Ok(installed.unwrap_or_else(|| self.passed_env.clone()))
    }

    fn git_too_old_for_the_kept_lanes(&self, env: &BTreeMap<String, String>) -> Option<String> {
        let mut env = env.clone();
        let path = self.os.path_for_a_job(&env).path;
        env.extend(path.map(|path| (os::PATH.to_owned(), path)));
        crate::up::git_too_old_to_start(crate::up::Starting::Back, &env)
    }
}

fn already_swapped(found: &Found, kept: &WayBack, kept_store: &Found) -> bool {
    !found.shut
        && found.schema == kept_store.schema
        && found
            .run
            .as_ref()
            .is_some_and(|run| !run.moves && run.build.as_ref() == Some(&kept.build))
}

pub fn move_back(ground: &Ground<'_>, dry_run: bool) -> anyhow::Result<BackLine> {
    if let Some(refused) = crate::up::no_manager(ground.os) {
        anyhow::bail!(refused);
    }
    let kept = crate::way_back::newest(ground.state_dir)?.context(NOTHING_KEPT)?;
    let kept_exe = crate::way_back::intact_exe(&kept)?;
    let live = ground.state_dir.join(crate::commands::DATABASE_FILE);
    let found = store::find(&live)?;
    let run = found
        .run
        .as_ref()
        .context("up --back changed nothing: no run is open, so there is none to move back")?;
    let keeper = crate::up::open_runs_keeper(ground.state_dir)?
        .context("up --back changed nothing: the open run has no keeper to name")?;
    let keepers_env = ground.env_for_the_kept_keeper(&keeper)?;
    if let Some(refused) = ground.git_too_old_for_the_kept_lanes(&keepers_env) {
        anyhow::bail!(refused);
    }
    let span = tracing::info_span!("up_goes_back", run = run.id, onto = %kept.build);
    let _entered = span.enter();
    let mut moves = Moves {
        state: State::INITIAL,
        run: run.id,
    };
    let kept_store = store::find(&kept.dir.join(crate::commands::DATABASE_FILE))?;
    let swapped = already_swapped(&found, &kept, &kept_store);
    let going = Going {
        ground,
        kept,
        kept_exe,
        kept_schema: kept_store.schema,
        live,
        keeper,
        keepers_env,
    };
    let dir = tempfile::Builder::new()
        .prefix(PREPARED_PREFIX)
        .tempdir_in(ground.state_dir)?;
    if swapped {
        let kept_store = going.kept.dir.join(crate::commands::DATABASE_FILE);
        let run = open_run(&Carry::onto_a_copy(&kept_store, &going.live, dir.path())?)?;
        let mut line = going.line(&run, Vec::new(), dry_run);
        if !dry_run {
            let mut image = going.image()?;
            moves.on(Event::FindSwapped)?;
            line.only_opened_by = going.only_opened_by(going.install(&mut image)?);
            going.start(&mut moves)?;
            tracker::log_moved_back(ground.acting, &run, &going.kept.build);
        }
        return Ok(line);
    }
    let outside = LookOutside::new(ground.gh, ground.repo)?;
    let first = going
        .prepare(dir.path(), &outside)
        .context("up --back changed nothing: it could not tell what was done since the move")?;
    let run = open_run(&first.carry)?;
    if dry_run {
        return Ok(going.line(&run, first.shown(), true));
    }
    let mut image = going.image()?;
    anyhow::ensure!(
        crate::way_back::newest(ground.state_dir)?.as_ref() == Some(&going.kept)
            && store::find(&going.live)? == found
            && ground.env_for_the_kept_keeper(&going.keeper)? == going.keepers_env,
        "up --back changed nothing: another up moved or changed the run meanwhile. Look at status, then run it again if it is still needed"
    );
    if found.shut {
        moves.on(Event::FindShut)?;
    } else {
        let stopped = going
            .stop_members(&first.carry)
            .and_then(|()| going.stop_work_of(&first))
            .and_then(|()| moves.on(Event::Stop))
            .and_then(|()| Ok(store::shut(&going.live)?))
            .and_then(|()| moves.on(Event::Shut));
        if let Err(error) = stopped {
            store::open_again(&going.live)?;
            going.start_keeper_again();
            if moves.state == State::Stopped {
                moves.on(Event::GoOn)?;
            }
            return Err(error.context("up --back moved nothing, and the run stays on its wf build"));
        }
    }
    drop(first);
    let line = match going.replace_the_store(&mut moves, dir.path(), &outside, &mut image) {
        Ok(line) => line,
        Err(error) if moves.state == State::Shut => {
            store::open_again(&going.live)?;
            moves.on(Event::OpenAgain)?;
            going.start_keeper_again();
            moves.on(Event::GoOn)?;
            return Err(error.context("up --back moved nothing, and the run stays on its wf build"));
        }
        Err(error) => {
            return Err(error.context(
                "up --back stopped partway, and no lane runs until it is done: run it again to finish",
            ));
        }
    };
    going.start(&mut moves).context(
        "the kept store is in place, but its keeper is not started: run up --back again to finish",
    )?;
    Ok(line)
}
