use std::path::Path;

use anyhow::Context;
use lane::{Settings, Setup};
use os::Os;

use super::{Factory, SystemClock};
use crate::cli::UpArgs;

impl Factory {
    pub(super) fn settings_that_change(
        &self,
        os: &dyn Os,
        state_dir: &Path,
        args: &UpArgs,
    ) -> anyhow::Result<SettingsThatChange> {
        let Some(keeper) = crate::up::open_runs_keeper(state_dir)? else {
            return Ok(SettingsThatChange::default());
        };
        let changes = crate::up::changes_to_the_keepers(os, &keeper, &self.passed_env())?;
        let unnamed = crate::up::unnamed_changes(&changes.settings, &args.change_setting);
        let refused = (!unnamed.is_empty()).then(|| {
            let how_to_settle = if args.keep_settings {
                crate::up::how_to_settle_what_was_not_kept(&unnamed)
            } else {
                crate::up::how_to_settle(&self.name, &keeper, &unnamed)
            };
            crate::up::settings_refused(&unnamed, &how_to_settle)
        });
        Ok(SettingsThatChange { changes, refused })
    }

    pub(super) fn in_flight(
        &self,
        state_dir: &Path,
        root: &Path,
        build: &os::Build,
        always: bool,
    ) -> anyhow::Result<crate::up::InFlight> {
        let live = state_dir.join(crate::commands::DATABASE_FILE);
        if !live.exists() {
            return Ok(crate::up::InFlight::default());
        }
        let (_dir, mut store) = copy_of_the_state(state_dir, &live)?;
        let runs = tracker::Runs::new(&mut store);
        let run = runs.open_run()?;
        let grants = runs.grants()?;
        let session_settings = match &run {
            Some(run) => runs.settings_of(run.id)?,
            None => Vec::new(),
        };
        let replayed = tracker::ReplayedUpTo::now(store.sql()?)?;
        let passed_env = self.passed_env();
        let on_build = run.as_ref().filter(|run| run.on_build(build));
        let environment_sha256 = crate::up::environment_sha256(&passed_env);
        let restarts = on_build.is_some_and(|run| !run.passes_on(&environment_sha256));
        if !always && on_build.is_some() && !restarts {
            return Ok(crate::up::InFlight {
                run,
                grants,
                ..crate::up::InFlight::default()
            });
        }
        let os = jobs::job_runner()?;
        let clock = SystemClock;
        let mut setup = Setup {
            store: &mut store,
            os: &*os,
            clock: &clock,
            worker: &**self.worker,
            named_workers: self.named_workers.clone(),
            repo: self.repo(root.to_path_buf()),
            state_dir: state_dir.to_path_buf(),
            settings: Settings {
                build: build.clone().into(),
                ..self.settings(crate::up::PREVIEW_HOLDER, Vec::new())
            },
            passed_env,
            prepare: self.prepare,
            watched: lane::Watched::default(),
            between_polls: None,
            kind: None,
            taken_by: None,
            scopes: self.scoped.clone(),
        };
        let units = lane::preview(&mut setup, &self.programs, *self.lander)?;
        Ok(crate::up::InFlight {
            run,
            restarts,
            units,
            grants,
            session_settings,
            replayed: Some(replayed),
            ..crate::up::InFlight::default()
        })
    }
}

pub(super) fn copy_of_the_state(
    state_dir: &Path,
    live: &Path,
) -> anyhow::Result<(tempfile::TempDir, store::Store)> {
    let dir = tempfile::Builder::new()
        .prefix(crate::up::PREVIEW_DIR_PREFIX)
        .tempdir_in(state_dir)?;
    let copy = dir.path().join(crate::commands::DATABASE_FILE);
    let store = store::Store::read_a_copy(live, &copy)
        .with_context(|| format!("cannot read a copy of the state at {}", live.display()))?;
    Ok((dir, store))
}

#[derive(Default)]
pub(super) struct SettingsThatChange {
    pub(super) changes: crate::up::EnvironmentChanges,
    pub(super) refused: Option<String>,
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::Path;

    use test_services::Scripted;

    use crate::factory::up::tests::{
        Sleeps, asks_no_worker, open_run, up_acting, up_of, up_said, up_sleeping,
    };

    pub(in crate::factory) fn works_in_a_tree(
        cx: &mut lane::Cx<'_>,
        _: &tracker::Unit,
    ) -> Result<lane::Outcome, lane::Stop> {
        cx.workspace()?;
        Ok(lane::Outcome::Finished {
            note: String::new(),
        })
    }

    pub(in crate::factory) fn holds_up_a_move(dir: &Path) -> tracker::Claim {
        let at = jiff::Timestamp::UNIX_EPOCH;
        std::fs::create_dir_all(dir.join("state")).unwrap();
        let mut store = crate::commands::open_store(&dir.join("state"), at).unwrap();
        let mut tracker = tracker::Tracker::new(&mut store);
        tracker.add("say hello", "", "unit", at).unwrap();
        let day = jiff::SignedDuration::from_hours(24);
        let claim = tracker.claim("lane-1", day, at).unwrap().unwrap();
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build)
                 VALUES (?1, ?2, 0, 'session', '{}', 0, ?3)",
                rusqlite::params![
                    claim.unit.id.0,
                    claim.attempt,
                    os::Build::of(b"earlier").hex()
                ],
            )
            .unwrap();
        claim
    }

    pub(in crate::factory) fn makes_the_state_impossible_to_copy(dir: &Path) {
        crate::commands::open_store(&dir.join("state"), jiff::Timestamp::UNIX_EPOCH)
            .unwrap()
            .sql()
            .unwrap()
            .execute_batch(
                "CREATE TABLE spare (id INTEGER PRIMARY KEY);
                 PRAGMA writable_schema = ON;
                 UPDATE sqlite_schema SET rootpage =
                   (SELECT rootpage FROM sqlite_schema WHERE name = 'run_one_open')
                 WHERE name = 'spare';
                 PRAGMA writable_schema = OFF;",
            )
            .unwrap();
    }

    #[test]
    fn a_dry_run_that_cannot_copy_the_state_says_so_in_one_line_and_names_no_unit() {
        let dir = tempfile::tempdir().unwrap();
        holds_up_a_move(dir.path());
        makes_the_state_impossible_to_copy(dir.path());
        let said = up_said(&Scripted::new(), dir.path(), &["--dry-run"]).unwrap_err();
        assert!(said.contains("cannot read a copy of the state"), "{said}");
        assert!(
            said.lines().count() == 1 && !said.contains("say hello"),
            "{said}"
        );
    }

    #[test]
    fn up_when_quiet_moves_once_the_unit_in_the_way_is_through() {
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let os = Scripted::new();
        let words = ["--lanes", "1"];
        let held = up_of(&factory, &os, dir.path(), &words).unwrap();
        assert!(held.contains("is handed back at step 0"), "{held}");
        assert_eq!(open_run(dir.path()), None);
        let sleeps = std::cell::Cell::new(0);
        let said = up_sleeping(
            &factory,
            &os,
            dir.path(),
            &["--lanes", "1", "--when-quiet", "2h"],
            &|now| {
                assert_eq!(open_run(dir.path()), None, "nothing moves while it waits");
                sleeps.set(sleeps.get() + 1);
                if sleeps.get() == 3 {
                    finish(dir.path(), &claim, now);
                }
            },
        )
        .unwrap();
        assert!(said.starts_with("opened run 1"), "{said}");
        assert_eq!(sleeps.get(), 3);
        assert_eq!(open_run(dir.path()).unwrap().lanes, 1);
    }

    type WhileItReplays = Box<dyn FnMut()>;

    thread_local! {
        static WHILE_IT_REPLAYS: std::cell::RefCell<Option<WhileItReplays>> =
            const { std::cell::RefCell::new(None) };
    }

    fn a_lane_acts_while_it_replays(
        cx: &mut lane::Cx<'_>,
        unit: &tracker::Unit,
    ) -> Result<lane::Outcome, lane::Stop> {
        WHILE_IT_REPLAYS.with_borrow_mut(|act| {
            if let Some(act) = act {
                act();
            }
        });
        works_in_a_tree(cx, unit)
    }

    fn claims_another(dir: &Path, title: &str) -> tracker::Claim {
        let at = jiff::Timestamp::UNIX_EPOCH;
        std::fs::create_dir_all(dir.join("state")).unwrap();
        let mut store = crate::commands::open_store(&dir.join("state"), at).unwrap();
        let mut tracker =
            tracker::Tracker::new(&mut store).working_on(Some(os::Build::of(b"earlier")));
        tracker.add(title, "", "unit", at).unwrap();
        let day = jiff::SignedDuration::from_hours(24);
        tracker.claim("lane-2", day, at).unwrap().unwrap()
    }

    fn began_a_session(dir: &Path, claim: &tracker::Claim) {
        rusqlite::Connection::open(dir.join("state").join(crate::commands::DATABASE_FILE))
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build)
                 VALUES (?1, ?2, 0, 'session', '{}', 0, ?3)",
                rusqlite::params![
                    claim.unit.id.0,
                    claim.attempt,
                    os::Build::of(b"earlier").hex()
                ],
            )
            .unwrap();
    }

    fn up_while_a_lane_acts(dir: &Path, act: impl FnMut() + 'static) -> Result<String, String> {
        claims_another(dir, "in flight before up");
        opens_a_run_on_an_earlier_build(dir, tracker::StopTime::Clear);
        WHILE_IT_REPLAYS.set(Some(Box::new(act)));
        let factory = asks_no_worker().program("unit", a_lane_acts_while_it_replays);
        let said = up_of(&factory, &Scripted::new(), dir, &[]);
        WHILE_IT_REPLAYS.set(None);
        said
    }

    #[test]
    fn a_unit_claimed_while_up_replays_is_replayed_too_before_the_run_is_told_to_move() {
        for loses_its_session in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_path_buf();
            let mut claimed = false;
            let said = up_while_a_lane_acts(dir.path(), move || {
                if !std::mem::replace(&mut claimed, true) {
                    let claim = claims_another(&root, "claimed meanwhile");
                    if loses_its_session {
                        began_a_session(&root, &claim);
                    }
                }
            })
            .unwrap();
            assert!(said.contains("claimed meanwhile"), "{said}");
            assert_eq!(said.contains("is handed back"), loses_its_session, "{said}");
            let run = open_run(dir.path()).unwrap();
            assert_eq!(run.moving.is_none(), loses_its_session, "{said}");
        }
    }

    #[test]
    fn up_gives_up_and_moves_nothing_when_lanes_claim_more_during_each_replay() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut last = 0;
        let said = up_while_a_lane_acts(dir.path(), move || {
            let live = root.join("state").join(crate::commands::DATABASE_FILE);
            let claims: i64 = rusqlite::Connection::open(live)
                .unwrap()
                .query_row("SELECT count(*) FROM unit", [], |row| row.get(0))
                .unwrap();
            if claims != last {
                last = claims + 1;
                claims_another(&root, "one more");
            } else {
                last = 0;
            }
        })
        .unwrap_err();
        assert!(said.contains(crate::up::LANES_KEEP_TAKING), "{said}");
        assert_eq!(open_run(dir.path()).unwrap().moving, None);
    }

    #[test]
    fn up_again_settles_a_move_whose_keeper_never_started() {
        let dir = tempfile::tempdir().unwrap();
        opens_a_run_on_an_earlier_build_in_a_new_store(dir.path());
        let os = Scripted::new();
        let build = os::Build::running().unwrap();
        for _ in 0..2 {
            let before = os.calls().len();
            up_said(&os, dir.path(), &[]).unwrap();
            let run = open_run(dir.path()).unwrap();
            assert_eq!(run.moving.map(|moving| moving.to), Some(build.clone()));
            assert!(
                os.calls()[before..].iter().any(|call| matches!(
                    call,
                    test_services::Call::StartService { restart: true, .. }
                )),
                "each up starts the keeper that takes the run there"
            );
        }
        on_the_runs(dir.path(), |runs| {
            let run = runs.open_run().unwrap().unwrap();
            let at = jiff::Timestamp::UNIX_EPOCH;
            assert_eq!(
                runs.move_to_build(&run, &build, || at).unwrap().moving,
                None
            );
        });
    }

    fn opens_a_run_on_an_earlier_build_in_a_new_store(dir: &Path) {
        std::fs::create_dir_all(dir.join("state")).unwrap();
        opens_a_run_on_an_earlier_build(dir, tracker::StopTime::Clear);
    }

    fn held(dir: &Path, now: jiff::Timestamp) -> Option<lane::ClaimsHeld> {
        lane::claim_holds(&dir.join("state"), None, now, &jiff::tz::TimeZone::UTC).by_up
    }

    #[test]
    fn up_holds_claims_while_it_waits_and_until_the_last_old_lane_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        opens_a_run_on_an_earlier_build(dir.path(), tracker::StopTime::Clear);
        let os = Scripted::new();
        let old_lane = |act: &dyn Fn(&mut jobs::Jobs<'_>)| {
            let at = jiff::Timestamp::UNIX_EPOCH;
            let mut store = crate::commands::open_store(&dir.path().join("state"), at).unwrap();
            act(&mut jobs::Jobs::new(&mut store, &os));
        };
        old_lane(&|jobs| {
            let request = jobs::Request {
                merge_check: false,
                sandbox: None,
                command: vec![String::from("lane")],
                dir: dir.path().to_path_buf(),
                env: Default::default(),
                output_dir: dir.path().join("jobs"),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                stop_timeout: std::time::Duration::from_secs(1),
                time_limit: None,
                tag: Some(String::from("run1.m1.n1")),
            };
            jobs.launch(&request, "keeper", jiff::Timestamp::UNIX_EPOCH)
                .unwrap();
        });
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let sleeps = std::cell::Cell::new(0);
        let said = up_sleeping(
            &factory,
            &os,
            dir.path(),
            &["--when-quiet", "2h", "--hold-claims"],
            &|now| {
                let held = held(dir.path(), now).expect("claims are held at every sleep");
                assert!(held.why.contains("move the run onto wf build"), "{held:?}");
                sleeps.set(sleeps.get() + 1);
                match sleeps.get() {
                    1 => assert!(held.until > now + jiff::SignedDuration::from_mins(119)),
                    2 => finish(dir.path(), &claim, now),
                    3 => on_the_runs(dir.path(), |runs| {
                        let run = runs.open_run().unwrap().unwrap();
                        runs.move_to_build(&run, &os::Build::running().unwrap(), || now)
                            .unwrap();
                    }),
                    4 => old_lane(&|jobs| {
                        let lane = &jobs.tagged_from("run1.m1.").unwrap()[0];
                        jobs.stop(lane.id, "keeper", "the run moved", now).unwrap();
                    }),
                    5 => on_the_runs(dir.path(), |runs| {
                        let run = runs.open_run().unwrap().unwrap();
                        let environment = crate::up::environment_sha256(&factory.passed_env());
                        runs.pass_on(&run, &environment, || now).unwrap();
                    }),
                    _ => panic!("up waits on after the old lane is gone and the change is taken"),
                }
            },
        )
        .unwrap();
        assert!(said.starts_with("changed run 1"), "{said}");
        assert_eq!(sleeps.get(), 5);
        assert_eq!(held(dir.path(), jiff::Timestamp::UNIX_EPOCH), None);
    }

    #[test]
    fn up_lets_claims_go_when_it_gives_up_and_holds_none_unless_asked() {
        for (words, holds) in [
            (&["--when-quiet", "100s", "--hold-claims"][..], true),
            (&["--when-quiet", "100s"], false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            holds_up_a_move(dir.path());
            opens_a_run_on_an_earlier_build(dir.path(), tracker::StopTime::Clear);
            let factory = asks_no_worker().program("unit", works_in_a_tree);
            let last = std::cell::Cell::new(jiff::Timestamp::UNIX_EPOCH);
            let said = up_sleeping(&factory, &Scripted::new(), dir.path(), words, &|now| {
                assert_eq!(held(dir.path(), now).is_some(), holds, "{words:?} at {now}");
                last.set(now);
            })
            .unwrap();
            assert!(said.contains("is handed back at step 0"), "{said}");
            assert_eq!(held(dir.path(), last.get()), None, "{words:?}");
        }
    }

    #[test]
    fn up_when_quiet_gives_up_at_its_length_or_the_stop_time_and_moves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        for (words, waits) in [
            (&["--when-quiet", "100s"][..], 100),
            (&["--when-quiet", "2h", "--until", "40s"], 40),
        ] {
            let last = std::cell::Cell::new(jiff::Timestamp::UNIX_EPOCH);
            let words = [&["--lanes", "1"], words].concat();
            let said = up_sleeping(&factory, &Scripted::new(), dir.path(), &words, &|now| {
                last.set(now);
            })
            .unwrap();
            assert!(said.contains("is handed back at step 0"), "{said}");
            assert_eq!(last.get().as_second(), waits, "{words:?}");
            assert_eq!(open_run(dir.path()), None);
        }
    }

    fn finish(dir: &Path, claim: &tracker::Claim, now: jiff::Timestamp) {
        let mut store = crate::commands::open_store(&dir.join("state"), now).unwrap();
        tracker::Tracker::new(&mut store)
            .finish(claim.unit.id, claim.attempt, "", now)
            .unwrap();
    }

    pub(in crate::factory) fn on_the_runs(dir: &Path, act: impl FnOnce(&mut tracker::Runs<'_>)) {
        let mut store =
            crate::commands::open_store(&dir.join("state"), jiff::Timestamp::UNIX_EPOCH).unwrap();
        act(&mut tracker::Runs::new(&mut store));
    }

    pub(in crate::factory) fn opens_a_run_on_an_earlier_build(
        dir: &Path,
        until: tracker::StopTime,
    ) {
        let at = jiff::Timestamp::UNIX_EPOCH;
        on_the_runs(dir, |runs| {
            let up = tracker::Up {
                lanes: Some(2),
                until,
                ..tracker::Up::default()
            };
            let run = runs.up(&up, at).unwrap().run;
            runs.move_to_build(&run, &os::Build::of(b"earlier"), || at)
                .unwrap();
        });
    }

    #[test]
    fn up_when_quiet_leaves_a_run_stopped_that_stopped_while_it_waited() {
        let stop = jiff::Timestamp::from_second(60).unwrap();
        for (by_down, closed, still_in_the_way) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            for more in [&[][..], &["--lanes", "1"], &["--until", "none"]] {
                let case = format!("{by_down} {closed} {still_in_the_way} {more:?}");
                let dir = tempfile::tempdir().unwrap();
                let claim = holds_up_a_move(dir.path());
                opens_a_run_on_an_earlier_build(
                    dir.path(),
                    if by_down {
                        tracker::StopTime::Clear
                    } else {
                        tracker::StopTime::At(stop)
                    },
                );
                let factory = asks_no_worker().program("unit", works_in_a_tree);
                let os = Scripted::new();
                let said = up_sleeping(
                    &factory,
                    &os,
                    dir.path(),
                    &[&["--when-quiet", "8h"], more].concat(),
                    &|now| {
                        assert!(now <= stop, "{case}: it waits on for a stopped run");
                        if now < stop {
                            return;
                        }
                        on_the_runs(dir.path(), |runs| {
                            if by_down {
                                runs.down(None, now).unwrap();
                            }
                            if closed {
                                let run = runs.open_run().unwrap().unwrap();
                                assert!(runs.close(&run, || now).unwrap());
                            }
                        });
                        if !still_in_the_way {
                            finish(dir.path(), &claim, now);
                        }
                    },
                )
                .unwrap_err();
                assert!(
                    said.contains("run 1 stopped while up waited"),
                    "{case}: {said}"
                );
                on_the_runs(dir.path(), |runs| {
                    let run = runs.get(tracker::RunId(1)).unwrap();
                    assert_eq!((run.until, run.lanes), (Some(stop), 2), "{case}");
                    assert_eq!(runs.open_run().unwrap().is_none(), closed, "{case}");
                });
                assert!(
                    !os.calls()
                        .iter()
                        .any(|call| matches!(call, test_services::Call::StartService { .. })),
                    "{case}: no keeper starts"
                );
            }
        }
    }

    #[test]
    fn up_when_quiet_asked_after_down_takes_the_down_back() {
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        opens_a_run_on_an_earlier_build(dir.path(), tracker::StopTime::Clear);
        on_the_runs(dir.path(), |runs| {
            runs.down(None, jiff::Timestamp::UNIX_EPOCH).unwrap();
        });
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let said = up_sleeping(
            &factory,
            &Scripted::new(),
            dir.path(),
            &["--when-quiet", "2h"],
            &|now| finish(dir.path(), &claim, now),
        )
        .unwrap();
        assert!(said.starts_with("changed run 1"), "{said}");
        assert_eq!(open_run(dir.path()).unwrap().until, None);
    }

    #[test]
    fn up_when_quiet_moves_nothing_when_the_way_clears_only_at_the_stop_time() {
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let said = up_sleeping(
            &factory,
            &Scripted::new(),
            dir.path(),
            &["--lanes", "1", "--when-quiet", "2h", "--until", "40s"],
            &|now| {
                if now.as_second() == 40 {
                    finish(dir.path(), &claim, now);
                }
            },
        )
        .unwrap_err();
        assert!(said.contains("passed before up could move"), "{said}");
        assert_eq!(open_run(dir.path()), None);
    }

    #[test]
    fn up_when_quiet_looks_again_after_a_look_that_failed() {
        let at = jiff::Timestamp::UNIX_EPOCH;
        let looks = std::cell::Cell::new(0);
        let build = os::Build::of(b"next");
        let clock = Sleeps {
            now: std::cell::Cell::new(at),
            on_sleep: &|_| {},
        };
        let dir = tempfile::tempdir().unwrap();
        holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let look = || {
            looks.set(looks.get() + 1);
            match looks.get() {
                1 => factory.in_flight(&dir.path().join("state"), dir.path(), &build, false),
                2 => Err(anyhow::anyhow!("the disk was full")),
                _ => Ok(crate::up::InFlight::default()),
            }
        };
        let give_up_at = at + jiff::SignedDuration::from_hours(1);
        let first = (look().unwrap(), at);
        let (quiet, _) = crate::up::when_quiet(first, &look, give_up_at, &clock).unwrap();
        assert!(quiet.units.is_empty());
        assert_eq!(looks.get(), 3);
    }

    #[test]
    fn up_when_quiet_refuses_what_it_can_tell_is_wrong_before_it_waits_or_opens_the_store() {
        let dir = tempfile::tempdir().unwrap();
        holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        for (words, why) in [
            (
                &["--kind", "isues=2"][..],
                "names no kind of lane \"isues\"",
            ),
            (
                &["--lanes", "1", "--only", "all", "--only", "bug"],
                "so give it alone",
            ),
            (&[], "no run is open, so up needs --lanes"),
        ] {
            let words = [&["--when-quiet", "8h"], words].concat();
            let refused = up_sleeping(&factory, &Scripted::new(), dir.path(), &words, &|_| {
                panic!("{words:?}: up waited before it refused")
            })
            .unwrap_err();
            assert!(refused.contains(why), "{words:?}: {refused}");
            let fresh = tempfile::tempdir().unwrap();
            let refused = up_said(&Scripted::new(), fresh.path(), &words).unwrap_err();
            assert!(refused.contains(why), "{words:?}: {refused}");
            let live = fresh
                .path()
                .join("state")
                .join(crate::commands::DATABASE_FILE);
            assert!(!live.exists(), "{words:?}: a refused up opened the store");
        }
        assert_eq!(open_run(dir.path()), None);
    }

    #[test]
    fn up_when_quiet_refuses_an_ungranted_change_before_it_waits_and_one_the_wait_made_ungranted() {
        let at = |minutes: i64| jiff::Timestamp::from_second(minutes * 60).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        opens_a_run_on_an_earlier_build(dir.path(), tracker::StopTime::At(at(60)));
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let os = Scripted::new();
        let overseer = tracker::Acting::new("overseer-1", "a quiet night").unwrap();
        let up = |until: &str, on_sleep: &dyn Fn(jiff::Timestamp)| {
            let words = ["--when-quiet", "8h", "--until", until];
            up_acting(&factory, &os, dir.path(), (&overseer, &words), on_sleep).unwrap_err()
        };
        let refused = up("none", &|_| panic!("up waited before it refused"));
        assert!(refused.contains("`grant 1 later-stop --note"), "{refused}");
        assert_eq!(open_run(dir.path()).unwrap().until, Some(at(60)));

        let refused = up("30m", &|now| {
            on_the_runs(dir.path(), |runs| {
                let earlier = tracker::Up {
                    until: tracker::StopTime::At(at(10)),
                    ..tracker::Up::default()
                };
                runs.up(&earlier, now).unwrap();
            });
            finish(dir.path(), &claim, now);
        });
        assert!(refused.contains("`grant 1 later-stop --note"), "{refused}");
        assert_eq!(open_run(dir.path()).unwrap().until, Some(at(10)));
        assert!(!dir.path().join("state/run").exists());
    }
}
