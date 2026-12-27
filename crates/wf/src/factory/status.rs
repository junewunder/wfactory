use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use jiff::Timestamp;

use super::Factory;
use super::at::settle_or_warn;
use crate::cli::{Global, StatusArgs};
use crate::commands::open_store_to_show;
use crate::guard::standing::{BrokenLately, broken_lately};
use crate::no_state::WhereNoStateIs;
use crate::output::Output;
use crate::status::{
    AsksBriefly, Fixes, LOG_LIMIT, Look, NotWritten, OUTSIDE_LIMIT, OpenedSessions, part,
};

impl Factory {
    pub(super) fn answers_status(
        &self,
        args: &StatusArgs,
        global: &Global,
    ) -> anyhow::Result<ExitCode> {
        if args.all_machines {
            return self.shows_every_machine(args, global);
        }
        let began = os::call_began();
        let found = crate::logging::find_state_dir_in_time(global.state_dir.as_deref())?;
        let found_in = began.elapsed();
        if found.refuse_without_state(WhereNoStateIs::Fails).is_err() {
            for wrong in self.wrong_in_its_files() {
                crate::output::step(wrong.line().trim_end());
            }
        }
        crate::run_at(
            &found,
            WhereNoStateIs::Fails,
            global,
            "status",
            |state_dir, clock, out| {
                tracing::debug!(
                    name: "status.state_dir_found",
                    took_ms = u64::try_from(found_in.as_millis()).unwrap_or(u64::MAX),
                    "status.state_dir_found"
                );
                self.status(args, began, state_dir, clock, out)
            },
        )
    }

    fn shows_every_machine(&self, args: &StatusArgs, global: &Global) -> anyhow::Result<ExitCode> {
        crate::run(global, "status", |state_dir, clock, out| {
            let asks = crate::every_machine::Asks {
                factory: &self.name,
                names_a_stack_lander: self.stack_lander.is_some(),
                state_dir,
                limit: args
                    .answer_within
                    .unwrap_or(crate::every_machine::ANSWERS_WITHIN),
            };
            crate::every_machine::show(&asks, clock, out)
        })
    }

    fn status(
        &self,
        args: &StatusArgs,
        began: Instant,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        std::fs::create_dir_all(state_dir)?;
        let now = clock();
        let mut store = part("open_the_store", || open_store_to_show(state_dir, now))?;
        let mine = tracker::open_run_in(store.sql()?)?.is_some_and(|run| run.mine);
        let mut look = self.looks_outside(began, OUTSIDE_LIMIT, mine);
        let (runner, picked) = jobs::job_runner_and_why(crate::status::SERVICE_READS)?;
        let keepers_service = crate::up::KeepersService::read_within(crate::status::SERVICE_READS);
        let os = AsksBriefly::of(&*runner, &keepers_service);
        let since = args
            .since
            .map(|since| since.at(now, &jiff::tz::TimeZone::system()))
            .transpose()
            .map_err(anyhow::Error::msg)?
            .or_else(|| {
                args.page
                    .as_ref()
                    .map(|_| now - crate::status::LANDED_ON_THE_PAGE)
            });
        part("settle_planned_commands", || settle_or_warn(&mut store));
        let build = part("build", || os::Build::running().ok());
        let repo = look.checkout().map(|root| self.repo(root.to_path_buf()));
        let mut shown = crate::status::status(
            &mut store,
            &os,
            now,
            since,
            &crate::status::Landers {
                branch: &self.branch,
                scopes: self.scoped.as_ref(),
                landing_limit: self.landing_limit(),
                fetched_base: repo.as_ref().map(|repo| crate::status::FetchedBase {
                    repo,
                    read_within: OUTSIDE_LIMIT.saturating_sub(began.elapsed()),
                }),
            },
            build.as_ref(),
        )?;
        if self.posts_questions() {
            super::question_comments::explain_local(
                &mut store,
                repo.as_ref().map(|repo| repo.root.as_path()),
                &mut shown.needs_the_owner,
            )?;
        }
        shown.job_runner = Some(picked);
        shown.sessions = part("sessions", || {
            crate::status::sessions(
                &mut store,
                &os,
                now,
                |choice| {
                    self.worker_for(choice)
                        .map(|worker| worker as &dyn lane::Worker)
                },
                OUTSIDE_LIMIT.saturating_sub(began.elapsed()),
            )
        })?;
        shown.disk_usage = Some(part("disk_usage", || {
            if args.disk {
                crate::disk_usage::DiskUsage::measured_now(&mut store, now)
            } else {
                Ok(crate::disk_usage::DiskUsage::last(state_dir, now))
            }
        })?);
        shown.waits.keys = part("keys", || {
            crate::status::keys_written(&mut store, &os, state_dir, now)
        })?;
        shown.no_stack_lander = shown
            .run
            .as_ref()
            .is_some_and(|run| self.lacks_a_stack_lander(run.stack_lander));
        if let Some(run) = &shown.run {
            shown.outside_mine = self.lanes_for_up().outside_mine(&run.settings(), Some(run));
        }
        if self.sends_messages_with.is_some() {
            part("messages", || shown.with_messages(&store))?;
        }
        shown.with_github(lane::github_file().as_deref());
        shown.with_sign_ins(self.plans(), lane::usage_file().as_deref());
        shown.with_plans(
            self.plans_with_levels(&store)?,
            lane::usage_file().as_deref(),
        );
        let first_kind = self.kind_named(None)?;
        part("looks", || {
            shown.with_looks(&mut store, first_kind.name(), *self.queue_cap)
        })?;
        let sleep_is_masked = || {
            os.has_time_left()
                && crate::status::within(crate::status::SERVICE_READS.first_try, || {
                    os::sleep_is_masked().unwrap_or(false)
                })
                .unwrap_or(false)
        };
        match part("may_sleep", || {
            crate::awake::may_sleep(state_dir, shown.members(), sleep_is_masked)
        }) {
            Ok(affected) => shown.may_sleep = affected,
            Err(why) => tracing::warn!(
                name: "status.may_sleep_unknown",
                why,
                "status.may_sleep_unknown"
            ),
        }
        shown.private = part("private", || self.private_entries());
        shown.wrong_in_wf_toml = part("wrong_in_wf_toml", || self.wrong_in_its_files());
        shown.globs_of_no_file = part("globs_of_no_file", || self.globs_that_match_no_file())
            .unwrap_or_else(|error| {
                tracing::warn!(
                    name: "status.tracked_files_not_read",
                    error = format!("{error:#}"),
                    "status.tracked_files_not_read"
                );
                Vec::new()
            });
        shown.mcp_json = part("mcp_json", || self.mcp_json_drift(look.checkout()));
        shown.codex_config = part("codex_config", || self.codex_drift(look.checkout()));
        shown.opened_sessions = part("opened_sessions", || {
            let fixes = Fixes::of(self.install().ok().as_ref(), look.checkout());
            OpenedSessions::read(state_dir, now, &fixes)
                .inspect_err(|error| {
                    tracing::warn!(
                        name: "status.opened_sessions_not_read",
                        error = format!("{error:#}"),
                        "status.opened_sessions_not_read"
                    );
                })
                .ok()
        });
        match part("broken_guards", || broken_lately(state_dir, now)) {
            Ok(BrokenLately { guards, inputs }) => {
                shown.broken_guards = guards;
                shown.unread_input = inputs;
            }
            Err(error) => tracing::warn!(
                name: "status.broken_guards_not_read",
                error = format!("{error:#}"),
                "status.broken_guards_not_read"
            ),
        }
        if shown.run.is_some()
            && let Some(root) = look.checkout()
        {
            shown.sign_in_lost_at_reboot = part("sign_in_after_a_reboot", || {
                self.open_run_loses_its_sign_in_at_reboot(
                    &os,
                    &store,
                    root,
                    OUTSIDE_LIMIT.saturating_sub(began.elapsed()),
                )
            });
        }
        if let Some(run) = shown.run.as_ref().and_then(|run| run.build.as_ref()) {
            shown.branch_asks_for = part("branch_asks_for", || {
                self.branch_asks_for_another_wf(
                    &run.build,
                    look.checkout(),
                    state_dir,
                    OUTSIDE_LIMIT.saturating_sub(began.elapsed()),
                )
            });
        }
        shown.wf_behind = part("wf_behind", || {
            self.wf_behind(look.checkout(), state_dir, now)
        });
        shown.own_build_failed = part("own_build", || {
            if self.keeps_its_build_current.is_none() {
                return Ok(None);
            }
            crate::own_build::FailedBuild::standing(&mut store, &os, state_dir, now)
        })
        .unwrap_or_else(|error| {
            tracing::warn!(name: "status.own_build_unread", why = format!("{error:#}"), "status.own_build_unread");
            None
        });
        let (mut seen, not_read) = self.queue_seen(look, state_dir, now);
        seen.held_by_level = self.held_by_level(&store, now)?;
        shown.not_read = not_read;
        shown.not_read.extend(os.not_read());
        for not_read in &shown.not_read {
            tracing::warn!(
                name: "status.not_read",
                part = ?not_read.part,
                why = not_read.why,
                shown_from = not_read.shown_from.map(|at| at.to_string()),
                "status.not_read"
            );
        }
        let queue = part("queue", || crate::status::queue(&mut store, now, &seen))?;
        shown.with_queue(queue);
        let not_logged = part("wait_for_the_log", || {
            crate::logging::not_logged_so_far(LOG_LIMIT)
        });
        shown.with_not_written(NotWritten::so_far(&store, not_logged));
        part("show", || -> anyhow::Result<()> {
            match &args.page {
                Some(to) => {
                    let shows = if args.titles_only {
                        crate::status::Shows::TitlesOnly
                    } else {
                        crate::status::Shows::Everything
                    };
                    let zone = jiff::tz::TimeZone::system();
                    let page =
                        crate::status::Page::of(&self.name, &shown, &mut store, shows, zone)?;
                    out.show(&crate::status::write_page(&page, to)?)?;
                }
                None => out.show(&shown)?,
            }
            Ok(())
        })?;
        part("close_the_store", || drop(store));
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn looks_outside(&self, began: Instant, limit: Duration, mine: bool) -> Look {
        let queues = self.kinds.iter().filter_map(lane::LaneKind::issue_queue);
        Look::begin(queues, self.gh.clone(), mine, began, limit)
    }

    pub(super) fn queue_seen(
        &self,
        look: Look,
        state_dir: &Path,
        now: Timestamp,
    ) -> (crate::status::QueueSeen, Vec<crate::status::NotRead>) {
        let mut seen = crate::status::QueueSeen {
            lists_all_work: self.lane_kinds().iter().all(lane::LaneKind::work_is_listed),
            issue_kinds: self.issue_kinds(),
            ..crate::status::QueueSeen::default()
        };
        match part("held_in_the_log", || {
            crate::status::held_in_log(state_dir, now)
        }) {
            Ok(held) => seen.held = held,
            Err(why) => seen.unknown.push(why),
        }
        let not_read = part("wait_for_git_and_github", || {
            look.listings(state_dir, now, &mut seen)
        });
        (seen, not_read)
    }
}

pub(super) fn shows_every_factory(args: &StatusArgs, global: &Global) -> anyhow::Result<ExitCode> {
    anyhow::ensure!(
        args.since.is_none() && !args.disk && args.page.is_none() && !args.all_machines,
        "status --machine without a name shows one line for every factory on this machine and takes no --since, --disk, --page or --all-machines: leave them out, or run status in one factory"
    );
    crate::factories_here::show(crate::now(), Output::of(global.json))?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::Factory;

    const PATIENT: std::time::Duration = std::time::Duration::from_secs(120);

    #[test]
    fn status_knows_all_work_only_when_no_lane_takes_from_a_tracker_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let queue = lane::IssueQueue {
            repository: |_| Err(String::from("no repository")),
            label: "ready",
            kind: "issue",
            prerequisites: None,
            holds: None,
        };
        let knows = |factory: &Factory| {
            let look = factory.looks_outside(os::call_began(), PATIENT, false);
            let (seen, _) = factory.queue_seen(look, dir.path(), jiff::Timestamp::UNIX_EPOCH);
            seen.lists_all_work
        };
        assert!(knows(&Factory::new("f")));
        let issues = Factory::new("f").issue_lane("issues", queue);
        assert!(knows(&issues));
        let issues = issues.queued_lane("measurements", &["measuring"]);
        assert!(knows(&issues));
        assert!(!knows(&issues.lane("board", |_| {
            Ok(lane::Took::Nothing(tracker::Wait::Empty))
        })));
    }
}
