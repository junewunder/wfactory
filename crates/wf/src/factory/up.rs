use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use lane::Clock;
use os::Os;
use tracker::Acting;

use super::planned_checks::UP_NEEDS_THE_MAIN_CHECKOUT;
use super::{Factory, SystemClock};
use crate::cli::UpArgs;
use crate::guard::ways;
use crate::output::Output;
use crate::up::Upped;

pub(super) const REPLAYS_BEFORE_UP_GIVES_UP: u32 = 10;

fn branch_rules_after_failed_preview(
    state_dir: &Path,
    check_rules: impl FnOnce(bool) -> anyhow::Result<Vec<String>>,
) -> anyhow::Result<Vec<String>> {
    let live = state_dir.join(crate::commands::DATABASE_FILE);
    match store::Store::open_run_keeps_stack_lander(&live) {
        Ok(keep) => check_rules(keep),
        Err(why) => Ok(vec![format!(
            "warning: could not compare branch rules with this run because wf could not read whether it keeps the stack lander: {why}"
        )]),
    }
}

pub(super) fn kept_before(args: &UpArgs) -> Option<String> {
    std::env::var(crate::up::KEPT_SETTINGS_ENV)
        .ok()
        .filter(|_| args.keep_settings || args.like_last)
}

fn was_taken_since_the_replay(error: &anyhow::Error) -> bool {
    let of_the_tracker =
        |error: &tracker::Error| matches!(error, tracker::Error::TakenSinceTheReplay { .. });
    match error.downcast_ref::<store::Error>() {
        Some(store::Error::BeforeTheMove(why)) => why
            .downcast_ref::<tracker::Error>()
            .is_some_and(of_the_tracker),
        _ => error
            .downcast_ref::<tracker::Error>()
            .is_some_and(of_the_tracker),
    }
}

impl Factory {
    pub(super) fn up(
        &self,
        args: &UpArgs,
        acting: &Acting,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let _starting = crate::removal::while_in_use(state_dir)?;
        let root = crate::logging::main_checkout().context(UP_NEEDS_THE_MAIN_CHECKOUT)?;
        if args.back {
            let line = self.back_on(
                &crate::up::systemd(),
                root,
                acting,
                state_dir,
                (&SystemClock, args.dry_run),
            )?;
            out.show(&line)?;
            return Ok(ExitCode::SUCCESS);
        }
        let kept_before = kept_before(args);
        if let Some(refused) = self.refused_in_this_shell(kept_before.is_some()) {
            anyhow::bail!(refused);
        }
        let os = crate::up::systemd();
        if let Some(refused) = crate::up::no_manager(&os) {
            anyhow::bail!(refused);
        }
        let ignored = if args.keep_settings || args.like_last {
            let before = crate::up::ignored_before_up_started_again(kept_before)?;
            let named = &args.change_setting;
            let kept = if args.like_last {
                self.last_runs_variables(state_dir, named, before.as_deref())?
            } else {
                self.settings_kept(&os, state_dir, named, before.as_deref())?
            };
            if let Some(kept) = kept {
                return Err(kept.start_up_again_with_them());
            }
            before.unwrap_or_default()
        } else {
            Vec::new()
        };
        let exe = os::executable()?;
        let exe = exe.canonicalize().unwrap_or(exe);
        let built_from = crate::install::built_from_by_the_shim();
        let top = crate::logging::git_toplevel();
        if let Some(refused) =
            crate::install::a_worktrees_build(&exe, built_from.as_deref(), top.as_deref(), &root)
        {
            anyhow::bail!(refused);
        }
        if let Some(refused) = self.unrunnable_requirements(&os, crate::up::Starting::Run) {
            anyhow::bail!(refused);
        }
        self.refuse_no_base_to_land_on(crate::up::Starting::Run, &root)?;
        self.refuse_another_factory_in_the_lanes(&os, &root, &exe)?;
        let upped = self.up_on(&os, (&root, &exe), args, acting, state_dir, &SystemClock)?;
        if !args.dry_run {
            self.guards.note_or_log(state_dir, crate::now());
            ways::end_or_log(&self.guards, state_dir, crate::now());
        }
        match upped.having_ignored(ignored) {
            Upped::Opened(line) => out.show(&*line)?,
            Upped::Previewed(line) => out.show(&line)?,
            Upped::HeldUp(line) => {
                out.show(&line)?;
                anyhow::bail!(crate::up::hand_back_refused(
                    line.held_up(),
                    crate::up::WaitedForQuiet::asked_by(args),
                ));
            }
        }
        Ok(ExitCode::SUCCESS)
    }

    fn refused_in_this_shell(&self, has_the_runs_variables: bool) -> Option<String> {
        if has_the_runs_variables {
            return None;
        }
        self.refuses_up_when.iter().find_map(|why| why())
    }

    pub(super) fn settings_kept(
        &self,
        os: &dyn Os,
        state_dir: &Path,
        named: &[String],
        ignored_before: Option<&[crate::up::SettingChange]>,
    ) -> anyhow::Result<Option<crate::up::KeptSettings>> {
        let was = crate::up::settings_to_keep(os, state_dir)?;
        Ok(self.to_start_again_with(&was, named, ignored_before))
    }

    pub(super) fn to_start_again_with(
        &self,
        by_the_run: &BTreeMap<String, String>,
        named: &[String],
        ignored_before: Option<&[crate::up::SettingChange]>,
    ) -> Option<crate::up::KeptSettings> {
        crate::up::KeptSettings::to_start_again_with(
            &crate::up::Passed {
                by_the_run,
                by_this_up: &self.passed_env(),
                in_this_shell: &crate::up::variables_of_this_shell(),
            },
            named,
            ignored_before,
        )
    }

    pub(super) fn env_with_the_runs_settings(
        &self,
        by_the_run: &BTreeMap<String, String>,
        named: &[String],
    ) -> BTreeMap<String, String> {
        let mut env = self.passed_env();
        let kept = crate::up::KeptSettings::to_start_again_with(
            &crate::up::Passed {
                by_the_run,
                by_this_up: &env,
                in_this_shell: &crate::up::variables_of_this_shell(),
            },
            named,
            None,
        );
        if let Some(kept) = kept {
            env.retain(|name, _| !kept.not_in_the_run.contains(name));
            env.extend(kept.from_the_run);
        }
        env
    }

    pub(super) fn back_on(
        &self,
        os: &dyn Os,
        root: std::path::PathBuf,
        acting: &Acting,
        state_dir: &Path,
        (clock, dry_run): (&dyn Clock, bool),
    ) -> anyhow::Result<crate::move_back::BackLine> {
        crate::move_back::move_back(
            &crate::move_back::Ground {
                os,
                clock,
                factory: &self.name,
                state_dir: &std::path::absolute(state_dir)?,
                repo: &self.repo(root),
                gh: &self.gh,
                passed_env: self.passed_env(),
                acting,
            },
            dry_run,
        )
    }

    pub(super) fn up_on(
        &self,
        os: &dyn Os,
        (root, exe): (&Path, &Path),
        args: &UpArgs,
        acting: &Acting,
        state_dir: &Path,
        clock: &dyn Clock,
    ) -> anyhow::Result<Upped> {
        if let Some(refused) = crate::up::no_manager(os) {
            anyhow::bail!(refused);
        }
        let signs_commits = if let commits @ lane::Commits::Operator { .. } = self.commits() {
            let mut env = os.environment().context(
                "up started nothing because it could not read the lanes' environment to check operator commits",
            )?;
            env.extend(self.env_of_its_jobs(os));
            lane::Git::limited_to(lane::DEFAULT_GIT_LIMIT)
                .with_commits(&commits)
                .check_commits_in(root, &env)
                .context(
                    "check git user.name, user.email and the signing key for operator commits in the lanes' environment. The lanes do not get variables set only in this shell, such as SSH_AUTH_SOCK, GNUPGHOME or GIT_CONFIG_GLOBAL",
                )?
        } else {
            false
        };
        let services_env = || os.environment().unwrap_or_default();
        let github_sign_in =
            self.github_sign_in_for_up(root, services_env, || self.passed_env())?;
        self.refuse_a_stack_lander_not_set_up(args)?;
        let check_rules = |keep| self.check_branch_rules(root, services_env, keep, signs_commits);
        let checked = match args.stack_lander {
            None if self.stack_lander.is_some() => None,
            keep => Some(check_rules(keep.unwrap_or(false))?),
        };
        let lingering = os.lingering();
        std::fs::create_dir_all(state_dir)?;
        let state_dir = std::path::absolute(state_dir)?;
        let asked_at = clock.now();
        let mut up = self.up_asked(args, asked_at)?;
        tracker::refuse_bad_settings(&up.session_settings, acting)?;
        let last = args
            .like_last
            .then(|| self.last_run(&state_dir))
            .transpose()?;
        let taken_over = match &last {
            Some(last) => {
                up.like_last = Some(last.starts_from.id);
                Some(self.what_it_takes_over(last, &up, args, &self.passed_env())?)
            }
            None => None,
        };
        let starts_from = last.as_ref().map(|last| &last.starts_from);
        let until = up.until;
        let build = os::Build::running()?;
        if args.keep_settings {
            crate::up::settings_to_keep(os, &state_dir)?;
        }
        let settings = self.settings_that_change(os, &state_dir, args)?;
        if let Some(refused) = &settings.refused {
            anyhow::bail!(refused.clone());
        }
        let look = |changes: crate::up::EnvironmentChanges| {
            let replays = args.dry_run || !changes.settings.is_empty();
            let in_flight = self.in_flight(&state_dir, root, &build, replays)?;
            anyhow::Ok(crate::up::InFlight {
                changes,
                ..in_flight
            })
        };
        let allowed = |in_flight: &crate::up::InFlight, at| {
            let runs = (in_flight.run.as_ref(), starts_from);
            up.allowed(runs, (acting, &in_flight.grants), at)
        };
        let look_or_hand_back = |changes: crate::up::EnvironmentChanges| match look(changes.clone())
        {
            Err(error) if args.hand_back => {
                tracing::warn!(name: "up.in_flight_unknown", why = %error, "up.in_flight_unknown");
                Ok((
                    crate::up::InFlight {
                        changes,
                        ..crate::up::InFlight::default()
                    },
                    false,
                ))
            }
            looked => looked
                .map(|in_flight| (in_flight, true))
                .context(crate::up::PREVIEW_FAILED),
        };
        let looked_at = clock.now();
        let (first, known) = look_or_hand_back(settings.changes.clone())?;
        let permitted = known.then(|| allowed(&first, looked_at)).transpose()?;
        let branch_rules = match (checked, permitted, starts_from) {
            (Some(notes), _, _) => notes,
            (None, Some(plan), _) => check_rules(plan.settings.stack_lander)?,
            (None, None, Some(last)) => check_rules(last.stack_lander)?,
            (None, None, None) => branch_rules_after_failed_preview(&state_dir, check_rules)?,
        };
        let claims = std::cell::RefCell::new(None::<lane::ClaimHold<'_>>);
        let look_again = || {
            if let Some(claims) = claims.borrow_mut().as_mut() {
                claims.still_waits();
            }
            look(self.settings_that_change(os, &state_dir, args)?.changes)
        };
        let limit_ends = args
            .when_quiet
            .map(|limit| asked_at.saturating_add(limit))
            .transpose()?;
        let gives_up_at = limit_ends.map(|limit_ends| match until {
            tracker::StopTime::At(stop) => limit_ends.min(stop),
            tracker::StopTime::Clear | tracker::StopTime::Keep => limit_ends,
        });
        let (mut in_flight, mut waited) = match gives_up_at {
            None => (first, None),
            Some(give_up_at) => {
                if args.hold_claims {
                    let why = crate::up::why_claims_are_held(&first, &build);
                    claims.replace(Some(lane::ClaimHold::begin(
                        &state_dir, &why, give_up_at, clock,
                    )?));
                }
                let (mut in_flight, waited) =
                    crate::up::when_quiet((first, looked_at), &look_again, give_up_at, clock)
                        .context(crate::up::PREVIEW_FAILED)?;
                let lapsed = match claims.borrow_mut().as_mut() {
                    Some(claims) if in_flight.holds_up() == 0 => {
                        let lapsed = claims.has_lapsed();
                        claims.begin_the_move()?;
                        lapsed
                    }
                    _ => false,
                };
                if lapsed {
                    in_flight = look_again().context(crate::up::PREVIEW_FAILED)?;
                }
                (in_flight, Some(waited))
            }
        };
        let sign_ins_until = |stop, now| {
            self.worker_sign_ins(root, services_env)
                .into_iter()
                .filter_map(|(plan, sign_in)| crate::up::SignInLine::of(plan, sign_in, stop, now))
                .collect::<Vec<_>>()
        };
        let foreseen = |mut in_flight: crate::up::InFlight, now| -> anyhow::Result<_> {
            let settings = allowed(&in_flight, now)?.settings;
            let outside_mine = self
                .lanes_for_up()
                .outside_mine(&settings, in_flight.run.as_ref());
            let sign_ins = sign_ins_until(settings.until, now);
            let was_set = std::mem::take(&mut in_flight.session_settings);
            let asked = match &in_flight.run {
                Some(open) => {
                    crate::up::AskedOfRun::Changes(crate::up::RunToChange::between(open, &settings))
                }
                None => crate::up::AskedOfRun::Opens(crate::up::RunToOpen {
                    unit_scopes: self.unit_scopes(),
                    no_stack_lander: self.lacks_a_stack_lander(settings.stack_lander),
                    default_worker: self.default_worker_with(
                        &super::last_run::settings_to_open_with(&up, last.as_ref()),
                    ),
                    settings,
                }),
            };
            let mut line = in_flight
                .line(
                    asked,
                    build.clone(),
                    lingering.clone(),
                    github_sign_in.clone(),
                    sign_ins,
                    now,
                )
                .telling_session_settings(&up.session_settings, &was_set);
            line.branch_rules = branch_rules.clone();
            line.github_words_warning = self.github_words_warning();
            line.outside_mine = outside_mine;
            Ok(line)
        };
        if args.dry_run {
            let is_held_up = in_flight.may_be_held_up(&build) && in_flight.holds_up() > 0;
            let line = foreseen(in_flight, clock.now())?.telling_what_it_takes_over(taken_over);
            return Ok(if is_held_up {
                Upped::HeldUp(line)
            } else {
                Upped::Previewed(line)
            });
        }
        if let Some(taken_over) = &taken_over {
            Output::ASIDE.show(taken_over)?;
        }
        let mut replays = 1;
        let (now, (opened, name, started, environment, mut store), (way_back, no_way_back)) = loop {
            let now = clock.now();
            if let Some(run) = waited.and_then(|waited| waited.stopped(in_flight.run.as_ref(), now))
            {
                return Err(tracker::Error::RunStoppedInTheWait(run).into());
            }
            if waited.is_some()
                && let Some(refused) = self.settings_that_change(os, &state_dir, args)?.refused
            {
                anyhow::bail!(refused);
            }
            if waited.is_some() {
                allowed(&in_flight, now)?;
            }
            if in_flight.holds_up() > 0 && !args.hand_back {
                return Ok(Upped::HeldUp(foreseen(in_flight, now)?));
            }
            if let Some(until) = waited.and_then(|_| until.passed(now)) {
                return Err(tracker::Error::StopTimePassedInTheWait(until).into());
            }
            let mut image = crate::run_image::copy(&state_dir, &build, exe, os.running_image())?;
            let running_keeper = crate::up::open_runs_keeper(&state_dir)?;
            let mut leaving =
                crate::way_back::Leaving::new(&image, os, clock, &state_dir, running_keeper);
            let leaves_a_build = in_flight
                .run
                .as_ref()
                .is_some_and(|run| run.build.is_some() && !run.on_build(&build));
            let moved = (|| {
                let mut store =
                    crate::commands::open_store_to_move_the_run(&state_dir, now, |standing| {
                        if let Some(replayed) = in_flight.replayed.filter(|_| leaves_a_build) {
                            replayed.refuse_what_was_taken_since(standing.sql())?;
                        }
                        leaving.leave(standing, &build)
                    })?;
                if store.migrated_on_open() {
                    leaving.may_have_left();
                    crate::up::warn_about_older_wf();
                }
                let env = self.passed_env();
                let mut runs = tracker::Runs::new(&mut store)
                    .acting(acting)
                    .passing(crate::up::variables_to_keep(&env))
                    .onto(tracker::Onto {
                        build: build.clone(),
                        replayed: in_flight.replayed,
                    });
                let opened = match waited {
                    None => runs.up(&up, now),
                    Some(waited) => runs.up_after_a_wait(&up, waited, || clock.now()),
                }?;
                let name = crate::up::keeper_name(&store)?;
                let environment = crate::up::environment_sha256(&env);
                let keeper = crate::up::KeeperService {
                    factory: &self.name,
                    exe: &image.publish()?.to_string_lossy(),
                    state_dir: &state_dir,
                    root,
                    env,
                };
                leaving.may_have_left();
                let started = crate::up::start_keeper(
                    os,
                    &keeper.service(name.clone()),
                    &opened.run,
                    &build,
                )?;
                anyhow::Ok((opened, name, started, environment, store))
            })();
            match moved {
                Ok(moved) => break (now, moved, leaving.moved()),
                Err(error) => {
                    leaving.failed();
                    if !was_taken_since_the_replay(&error) {
                        return Err(error);
                    }
                    if replays >= REPLAYS_BEFORE_UP_GIVES_UP {
                        return Err(error.context(crate::up::LANES_KEEP_TAKING));
                    }
                    tracing::info!(name: "up.replays_again", why = %error, "up.replays_again");
                }
            }
            drop(image);
            replays += 1;
            let looked_at = clock.now();
            let changes = self.settings_that_change(os, &state_dir, args)?.changes;
            (in_flight, _) = look_or_hand_back(changes)?;
            if let Some(give_up_at) = gives_up_at {
                let (quiet, since) =
                    crate::up::when_quiet((in_flight, looked_at), &look_again, give_up_at, clock)
                        .context(crate::up::PREVIEW_FAILED)?;
                in_flight = quiet;
                waited = Some(match waited {
                    Some(before) if since.saw_claiming.is_none() => before,
                    _ => since,
                });
            }
        };
        if let Some(claims) = claims.into_inner() {
            if !opened.new
                && let Err(error) = crate::up::wait_for_the_lanes_to_move(
                    &mut store,
                    os,
                    &opened.run,
                    (&build, &environment),
                    clock,
                )
            {
                tracing::warn!(
                    name: "up.lanes_not_seen_moved",
                    run = opened.run.id.0,
                    why = %format!("{error:#}"),
                    "up.lanes_not_seen_moved: a lane started before this up may claim before it is stopped"
                );
            }
            drop(claims);
        }
        let sign_ins = sign_ins_until(opened.run.until, now);
        let mut session_settings = opened.session_settings;
        session_settings.retain(|setting| setting.value.is_for_a_session());
        Ok(Upped::Opened(Box::new(crate::up::UpLine {
            moves: !opened.new && !opened.run.on_build(&build),
            restarts: opened.run.on_build(&build) && !opened.run.passes_on(&environment),
            no_stack_lander: self.lacks_a_stack_lander(opened.run.stack_lander),
            outside_mine: self
                .lanes_for_up()
                .outside_mine(&opened.run.settings(), Some(&opened.run)),
            run: opened.run,
            new: opened.new,
            taken_over,
            keeper: name.to_string(),
            installed: crate::up::installed_name(started.installed),
            lingering,
            github_sign_in,
            github_words_warning: self.github_words_warning(),
            build,
            unit_scopes: self.unit_scopes(),
            session_settings: self.settings_shown(session_settings),
            settings: in_flight.changes.settings,
            beside_settings: in_flight.changes.beside_settings,
            ignored_settings: Vec::new(),
            in_flight: in_flight.units,
            sign_ins,
            branch_rules,
            way_back,
            no_way_back,
            now,
        })))
    }

    pub(super) fn refuse_a_stack_lander_not_set_up(&self, args: &UpArgs) -> anyhow::Result<()> {
        if args.stack_lander == Some(true) && self.stack_lander.is_none() {
            anyhow::bail!(crate::stack_lander::NOT_SET_UP);
        }
        Ok(())
    }

    pub(super) fn lanes_for_up(&self) -> tracker::LaneKinds {
        tracker::LaneKinds {
            first: self
                .kinds
                .first()
                .map_or(lane::QUEUE_KIND, lane::LaneKind::name)
                .to_owned(),
            with_issue_queue: self
                .kinds
                .iter()
                .filter(|kind| kind.issue_queue().is_some())
                .map(|kind| kind.name().to_owned())
                .collect(),
        }
    }

    pub(super) fn up_asked(
        &self,
        args: &UpArgs,
        asked_at: jiff::Timestamp,
    ) -> anyhow::Result<tracker::Up> {
        let only = crate::up::only(&args.only).map_err(anyhow::Error::msg)?;
        let mut kinds = Vec::new();
        for (name, lanes) in &args.kind {
            let kind = self.kind_named(Some(name))?;
            kinds.extend((0..*lanes).map(|_| kind.name().to_owned()));
        }
        let by_kind = !args.kind.is_empty();
        Ok(tracker::Up {
            lanes: if by_kind {
                Some(u32::try_from(kinds.len())?)
            } else {
                args.lanes
            },
            kinds: by_kind.then_some(kinds),
            until: args
                .until
                .map(|until| until.stop_time(asked_at, &jiff::tz::TimeZone::system()))
                .transpose()
                .map_err(anyhow::Error::msg)?
                .unwrap_or_default(),
            until_empty: args.until_empty,
            hours: args.hours.unwrap_or_default(),
            queue_cap: args.queue_cap.unwrap_or_default(),
            only,
            mine: args.mine,
            lane_kinds: Some(self.lanes_for_up()),
            grace: args.grace,
            stack_lander: args.stack_lander,
            session_settings: self.new_settings(
                args.model.as_deref(),
                args.effort,
                args.worker.as_deref(),
            )?,
            like_last: None,
        })
    }

    fn unit_scopes(&self) -> Vec<String> {
        self.scoped
            .as_ref()
            .map(lane::Scopes::unit_scope_names)
            .unwrap_or_default()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::{Path, PathBuf};

    use clap::Parser;
    use os::Lingering;
    use test_services::Scripted;

    use super::Factory;
    use crate::cli::{FactoryCli, FactoryCommand};
    use crate::output::Render;
    use crate::up::Upped;

    pub(in crate::factory) fn asks_no_worker() -> Factory {
        Factory::new("f").env("PATH", "/no-worker-here")
    }

    #[test]
    fn hand_back_warns_when_it_cannot_read_whether_the_run_keeps_the_stack_lander() {
        let dir = tempfile::tempdir().unwrap();
        let notes = super::branch_rules_after_failed_preview(dir.path(), |_| {
            panic!("do not guess which machine lands")
        })
        .unwrap();
        assert!(
            notes
                .iter()
                .any(|line| line.contains("warning: could not compare branch rules with this run")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_factorys_refusal_of_this_shell_does_not_count_against_the_runs_own_variables() {
        let factory = asks_no_worker()
            .refuses_up_when(|| None)
            .refuses_up_when(|| Some(String::from("unset FOLD_MODE")));
        assert_eq!(
            factory.refused_in_this_shell(false).as_deref(),
            Some("unset FOLD_MODE")
        );
        assert_eq!(
            factory.refused_in_this_shell(true),
            None,
            "With --keep-settings up starts itself again with what the run has, which --change-setting settles"
        );
    }

    pub(in crate::factory) fn up_said(
        os: &Scripted,
        dir: &Path,
        words: &[&str],
    ) -> Result<String, String> {
        up_of(&asks_no_worker(), os, dir, words)
    }

    pub(in crate::factory) struct Sleeps<'a> {
        pub(in crate::factory) now: std::cell::Cell<jiff::Timestamp>,
        pub(in crate::factory) on_sleep: &'a dyn Fn(jiff::Timestamp),
    }

    impl lane::Clock for Sleeps<'_> {
        fn now(&self) -> jiff::Timestamp {
            self.now.get()
        }

        fn awake(&self) -> jiff::SignedDuration {
            self.now.get().duration_since(jiff::Timestamp::UNIX_EPOCH)
        }

        fn sleep(&self, duration: jiff::SignedDuration) {
            self.now.set(self.now.get() + duration);
            (self.on_sleep)(self.now.get());
        }
    }

    pub(in crate::factory) fn up_of(
        factory: &Factory,
        os: &Scripted,
        dir: &Path,
        words: &[&str],
    ) -> Result<String, String> {
        up_sleeping(factory, os, dir, words, &|_| panic!("up waited unasked"))
    }

    pub(in crate::factory) fn up_sleeping(
        factory: &Factory,
        os: &Scripted,
        dir: &Path,
        words: &[&str],
        on_sleep: &dyn Fn(jiff::Timestamp),
    ) -> Result<String, String> {
        let owner = tracker::Acting::default();
        up_acting(factory, os, dir, (&owner, words), on_sleep)
    }

    pub(in crate::factory) fn up_acting(
        factory: &Factory,
        os: &Scripted,
        dir: &Path,
        (acting, words): (&tracker::Acting, &[&str]),
        on_sleep: &dyn Fn(jiff::Timestamp),
    ) -> Result<String, String> {
        let cli =
            FactoryCli::read_by_the_command_built_once(["f", "up"].iter().chain(words)).unwrap();
        let FactoryCommand::Up(args) = cli.command else {
            panic!("up parses as up");
        };
        let upped = factory.up_on(
            os,
            (dir, Path::new("/bin/f")),
            &args,
            acting,
            &dir.join("state"),
            &Sleeps {
                now: std::cell::Cell::new(jiff::Timestamp::UNIX_EPOCH),
                on_sleep,
            },
        );
        match upped {
            Ok(Upped::Opened(line)) => Ok(line.human()),
            Ok(Upped::Previewed(line) | Upped::HeldUp(line)) => Ok(line.human()),
            Err(error) => Err(format!("{error:#}")),
        }
    }

    pub(in crate::factory) fn open_run(dir: &Path) -> Option<tracker::Run> {
        let mut store =
            crate::commands::open_store(&dir.join("state"), jiff::Timestamp::UNIX_EPOCH).unwrap();
        tracker::Runs::new(&mut store).open_run().unwrap()
    }

    pub(in crate::factory) fn operator_services() -> Scripted {
        let os = Scripted::new();
        os.set_environment(Default::default());
        for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap()) {
            os.add_to_every_path(dir);
        }
        os
    }

    #[test]
    fn operator_commits_need_git_identity_and_a_working_signer_before_up_opens_a_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = lane::Git::limited_to(lane::DEFAULT_GIT_LIMIT);
        let run = |args: &[&str]| git.run(root, args).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&[
            &lane::AUTHOR[..],
            &["commit", "--allow-empty", "-m", "base"],
        ]
        .concat());
        let os = operator_services();
        let factory = asks_no_worker()
            .env("HOME", root.to_str().unwrap())
            .commits_as_operator(true)
            .worker(lane::ClaudeCode::new("configured"));
        let up = || up_of(&factory, &os, root, &["--lanes", "1"]);
        let refused = |reason: &str| {
            let error = up().unwrap_err();
            assert!(error.contains(reason), "{error}");
            assert!(
                !root.join("state").exists(),
                "check operator commits before creating the run"
            );
        };
        run(&["config", "user.name", ""]);
        run(&["config", "user.email", ""]);
        refused("set user.name");
        run(&["config", "user.name", "Operator"]);
        refused("set user.email");
        run(&["config", "user.email", "operator@example.test"]);
        run(&["config", "commit.gpgsign", "true"]);
        run(&["config", "gpg.format", "ssh"]);
        run(&["config", "user.signingkey", "missing-key"]);
        refused("commit-tree -S");
        run(&["config", "commit.gpgsign", "false"]);
        up().unwrap();
        assert_eq!(
            factory.repo(root.to_owned()).commits,
            lane::Commits::Operator {
                model: String::from("configured"),
                sign_off: true
            }
        );
    }

    #[test]
    fn up_refuses_an_operator_identity_available_only_in_the_shell() {
        if std::env::var_os("TEST_OPERATOR_SHELL").is_none() {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("shell.gitconfig");
            std::fs::write(
                &config,
                "[user]\nname = Operator\nemail = operator@example.test\n",
            )
            .unwrap();
            let (_, module) = module_path!().split_once("::").unwrap();
            let test = "up_refuses_an_operator_identity_available_only_in_the_shell";
            let keeps_the_digest_of_this_program = std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .or_else(|| Some(Path::new(&std::env::var_os("HOME")?).join(".cache")));
            let ran = std::process::Command::new(os::executable().unwrap())
                .args(["--exact", &format!("{module}::{test}")])
                .env("TEST_OPERATOR_SHELL", "1")
                .env("HOME", dir.path())
                .envs(keeps_the_digest_of_this_program.map(|cache| ("XDG_CACHE_HOME", cache)))
                .env("GIT_CONFIG_GLOBAL", config)
                .output()
                .unwrap();
            assert!(
                ran.status.success() && String::from_utf8_lossy(&ran.stdout).contains("1 passed"),
                "{ran:?}"
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = lane::Git::limited_to(lane::DEFAULT_GIT_LIMIT);
        git.run(root, &["init", "-q", "-b", "main"]).unwrap();
        let factory = asks_no_worker().commits_as_operator(false);
        factory
            .commits()
            .check(root)
            .expect("the shell has the identity");
        let os = operator_services();
        let up = || up_of(&factory, &os, root, &["--lanes", "1"]);
        let refused = up().unwrap_err();
        assert!(
            refused.contains("set user.name")
                && refused.contains("lanes do not get")
                && refused.contains("GIT_CONFIG_GLOBAL"),
            "{refused}"
        );
        assert!(!root.join("state").exists());
        let config = std::env::var("GIT_CONFIG_GLOBAL").unwrap();
        os.set_environment([(String::from("GIT_CONFIG_GLOBAL"), config)].into());
        up().expect("the lanes get the identity from the service manager");
    }

    #[test]
    fn up_and_its_dry_run_name_the_logout_a_run_does_not_outlive_only_while_lingering_is_not_on() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        for words in [
            &["--dry-run", "--lanes", "1"][..],
            &["--lanes", "1"],
            &["--dry-run"],
        ] {
            os.set_lingering(Lingering::Off);
            let off = up_said(&os, dir.path(), words).unwrap();
            assert!(
                off.contains("the run ends at your last logout")
                    && off.contains("reboot")
                    && off.contains("loginctl enable-linger"),
                "{words:?}: {off}"
            );
            os.set_lingering(Lingering::Unknown {
                why: String::from("permission denied"),
            });
            let unknown = up_said(&os, dir.path(), words).unwrap();
            assert!(
                unknown.contains("unknown") && unknown.contains("permission denied"),
                "{words:?}: {unknown}"
            );
            os.set_lingering(Lingering::On);
            let on = up_said(&os, dir.path(), words).unwrap();
            assert!(
                !on.contains("logout") && !on.contains("linger"),
                "{words:?}: {on}"
            );
        }
        assert_eq!(open_run(dir.path()).unwrap().lanes, 1);
    }

    #[test]
    fn up_with_only_a_queue_cap_sets_it_on_the_open_run_and_leaves_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        let first = ["--lanes", "2", "--only", "docs", "--until", "8h"];
        up_said(&os, dir.path(), &first).unwrap();
        let before = open_run(dir.path()).unwrap();
        let said = up_said(&os, dir.path(), &["--queue-cap", "14"]).unwrap();
        assert!(
            said.contains("claiming nothing new while 14 wait to land"),
            "{said}"
        );
        let raised = open_run(dir.path()).unwrap();
        let expected = tracker::Run {
            queue_cap: Some(14.try_into().unwrap()),
            upped_at: raised.upped_at,
            ..before.clone()
        };
        assert_eq!(raised, expected);
        up_said(&os, dir.path(), &["--queue-cap", "factory"]).unwrap();
        assert_eq!(open_run(dir.path()).unwrap().queue_cap, None);
    }

    fn with_issues(factory: Factory) -> Factory {
        let mut factory = factory.issue_lane(
            "issues",
            lane::IssueQueue {
                repository: |_| Ok(String::from("o/r")),
                label: "ready",
                kind: "issue",
                prerequisites: None,
                holds: None,
            },
        );
        factory.needs_github_sign_in = false;
        factory
    }

    #[test]
    fn mine_requires_an_issue_queue_among_the_selected_lanes_even_when_inherited() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        let custom =
            asks_no_worker().lane("custom", |_| Ok(lane::Took::Nothing(tracker::Wait::Empty)));
        let refuses = |factory: &Factory, words: &[&str]| {
            let refused = up_of(factory, &os, dir.path(), words).unwrap_err();
            assert!(
                refused.contains("--mine") && refused.contains("Factory::issue_lane"),
                "{words:?}: {refused}"
            );
        };
        refuses(&custom, &["--mine", "--lanes", "1"]);
        let factory = with_issues(custom);
        refuses(&factory, &["--mine", "--lanes", "1", "--dry-run"]);
        assert_eq!(open_run(dir.path()), None);
        let up = |words: &[&str]| up_of(&factory, &os, dir.path(), words).unwrap();
        let mixed = up(&["--mine", "--kind", "custom=2", "--kind", "issues=1"]);
        for line in [mixed, up(&["--dry-run"])] {
            assert!(
                line.contains("--mine does not limit lanes of kind custom"),
                "{line}"
            );
        }
        up(&["--lanes", "0"]);
        let run = open_run(dir.path()).unwrap();
        assert_eq!((run.lanes, run.mine), (0, true));
        refuses(&factory, &["--kind", "custom=1"]);
        refuses(&factory, &["--lanes", "2"]);
        assert_eq!(open_run(dir.path()).unwrap(), run);
        let close = |run: &tracker::Run| {
            let now = jiff::Timestamp::UNIX_EPOCH;
            let mut store = crate::commands::open_store(&dir.path().join("state"), now).unwrap();
            assert!(tracker::Runs::new(&mut store).close(run, || now).unwrap());
        };
        close(&run);
        up(&["--like-last", "--lanes", "0"]);
        let restarted = open_run(dir.path()).unwrap();
        assert_eq!((restarted.lanes, restarted.mine), (0, true));
        refuses(&factory, &["--lanes", "2"]);
        up(&["--lanes", "3"]);
        let resumed = open_run(dir.path()).unwrap();
        assert_eq!((resumed.lanes, resumed.mine), (3, true));
        close(&resumed);
        refuses(&factory, &["--like-last", "--kind", "custom=1"]);
        assert_eq!(open_run(dir.path()), None);
        up(&["--like-last", "--kind", "custom=1", "--mine=false"]);
        assert!(!open_run(dir.path()).unwrap().mine);
    }

    #[test]
    fn up_keeps_mine_and_the_label_filter_independently() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        let factory = with_issues(asks_no_worker());
        let up = |words: &[&str]| up_of(&factory, &os, dir.path(), words).unwrap();
        let run = || open_run(dir.path()).unwrap();
        let first = up(&["--lanes", "1", "--only", "docs"]);
        assert!(!run().mine && !first.contains("--mine"), "{first}");
        let preview = up(&["--dry-run", "--mine"]);
        assert!(
            preview.contains("any approved issue in the run"),
            "{preview}"
        );
        assert!(!run().mine);
        let changed = up(&["--mine"]);
        assert!(run().mine && changed.contains("--mine"), "{changed}");
        assert_eq!(run().only, ["docs"]);
        up(&["--only", "all"]);
        assert!(run().mine);
        assert!(run().only.is_empty());
        up(&["--mine=false"]);
        assert!(!run().mine);
        assert!(FactoryCli::try_parse_from(["toy", "up", "--back", "--mine"]).is_err());
    }

    #[test]
    fn up_until_empty_is_kept_by_the_open_run_and_said_until_it_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        let up = |words: &[&str]| {
            let said = up_said(&os, dir.path(), words).unwrap();
            let kept = open_run(dir.path()).unwrap().until_empty;
            (kept, said.contains("until down or until it is out of work"))
        };
        assert_eq!(up(&["--lanes", "1"]), (false, false));
        assert_eq!(up(&["--until-empty"]), (true, true));
        assert_eq!(up(&["--lanes", "2"]), (true, true));
        assert_eq!(up(&["--until-empty=false"]), (false, false));
    }

    #[test]
    fn up_refuses_the_stack_lander_in_a_factory_that_lands_no_stacks_and_opens_no_run() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        for words in [
            &["--lanes", "1", "--stack-lander"][..],
            &["--dry-run", "--stack-lander"],
        ] {
            let refused = up_said(&Scripted::new(), dir.path(), words).unwrap_err();
            assert_eq!(refused, crate::stack_lander::NOT_SET_UP);
        }
        assert_eq!(open_run(dir.path()), None);
    }

    #[test]
    fn up_and_its_dry_run_refuse_while_no_service_manager_answers_and_open_or_move_no_run() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        let refuse = |words: &[&str]| {
            os.unreachable("Failed to connect to bus: No medium found");
            let refused = up_said(&os, dir.path(), words).unwrap_err();
            for part in [
                "No medium found",
                "ssh or a console",
                "loginctl enable-linger",
                "XDG_RUNTIME_DIR",
            ] {
                assert!(refused.contains(part), "{words:?}: {refused}");
            }
            os.reachable();
        };
        refuse(&["--dry-run"]);
        refuse(&["--lanes", "1"]);
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        assert_eq!(open_run(dir.path()), None, "a refused up opens no run");
        up_said(&os, dir.path(), &["--lanes", "1"]).unwrap();
        refuse(&["--dry-run"]);
        refuse(&["--lanes", "2"]);
        assert_eq!(
            open_run(dir.path()).unwrap().lanes,
            1,
            "a refused up leaves the open run as it was"
        );
    }
}
