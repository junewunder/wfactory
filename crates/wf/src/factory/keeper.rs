use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use lane::Clock;
use os::Os;

use super::{Factory, SystemClock};
use crate::commands::open_store;
use crate::output::Output;

const QUIET_SINCE_ITS_OUTPUT_IS_KEPT: &str = "--quiet";

impl Factory {
    pub(super) fn keep(&self, state_dir: &Path, out: Output) -> anyhow::Result<ExitCode> {
        let _held = lane::hold_keeper(state_dir)?;
        let root = crate::logging::main_checkout()
            .context("the keeper runs in the factory's main git checkout")?;
        let exe = Factory::exe()?;
        let os = crate::up::systemd();
        let clock = SystemClock;
        let mut store = match open_store(state_dir, clock.now()) {
            Ok(store) => store,
            Err(error) => return Ok(ExitCode::from(crate::up::keeper_cannot_open(error)?)),
        };
        let environment =
            crate::up::environment_the_keeper_started_with(|name| std::env::var(name).ok());
        let passed_env = self.passed_env();
        let state = state_dir.to_string_lossy().into_owned();
        let scoped = self.scoped.is_some();
        let launch = |member: lane::Member, run: &tracker::Run| {
            let command = member_command(&exe, &state, member_arguments(member, scoped, run));
            jobs::Request {
                merge_check: false,
                sandbox: None,
                command,
                dir: root.clone(),
                env: passed_env.clone(),
                output_dir: state_dir.join(lane::JOBS_DIR),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
                time_limit: None,
                tag: None,
            }
        };
        let on_down = self.on_down;
        let mut down_store = open_store(state_dir, clock.now())?;
        let mut run_on_down = |down_store: &mut store::Store| -> Result<(), String> {
            let Some(hook) = on_down else {
                return Ok(());
            };
            let mut hand = crate::hand::Hand {
                store: down_store,
                state_dir,
                clock: &crate::now,
                root: Some(root.clone()),
                gh: self.gh.clone(),
                scopes: self.scoped.clone(),
                owner_checks: self.owner_checks.clone(),
                checks_by_eye: self.checks_by_eye.clone(),
                deciding_files: self.deciding_files.clone(),
                starts: self.starts_by(),
                default_branch: self.default_branch(),
                memory_reserve: *self.memory_reserve,
                runs_checks_with: Some(self.runner_parts(state_dir)),
                offers: self.tools_offered(),
                answer_by: None,
                guards: self.guards.in_force().to_vec(),
                owner_jobs: self.owner_jobs.clone(),
                default_worker: Some(self.default_worker()),
                stack_gates: self.stack_gates(),
                issue_queues: self.issue_queues(),
                out,
            };
            hook(&mut hand)
        };
        let file_build = |file: &Path| os::Build::of_program_to_start(file);
        let reads_briefly = crate::up::systemd().with_read_limits(crate::status::SERVICE_READS);
        let mut keeper = lane::Keeper::new(
            &mut store,
            &os,
            &clock,
            &launch,
            os::Build::running()?,
            &file_build,
        )
        .with_scopes(self.scoped.as_ref())
        .questions_take_defaults_after(*self.questions_take_defaults_after)
        .landings_stall_after(self.landing_limit())
        .landings_move(self.repo(root.clone()))
        .looking_for_merges({
            let state_dir = std::path::absolute(state_dir)?;
            let (gh, repo) = (self.gh.clone(), self.repo(root.clone()));
            move || {
                let mut store = open_store(&state_dir, SystemClock.now())
                    .map_err(|error| format!("{error:#}"))?;
                lane::settle_merged(&mut store, &gh, &repo, &SystemClock)
                    .map(drop)
                    .map_err(|error| error.to_string())
            }
        })
        .passing_on(environment);
        if jobs::job_runner()?.runner_name() == os::SERVICE_MANAGER {
            keeper = keeper.watching_keepers_of(&reads_briefly);
        }
        let service = crate::up::keeper_name(&down_store)?;
        let mut courier = match &self.sends_messages_with {
            Some(sender) => Some(
                crate::up::Courier::new(
                    open_store(state_dir, clock.now())?,
                    (&reads_briefly, &clock),
                    &self.name,
                    self.news_settings(),
                    sender.clone(),
                )
                .quiet_in(self.quiet_hours.clone())
                .reading_replies_with(self.reads_replies_with.clone()),
            ),
            None => None,
        };
        let mut left_builds = crate::stack_lander::LeftBuilds::new({
            let (state_dir, branch) = (std::path::absolute(state_dir)?, self.branch.clone());
            let poll = *self.poll;
            move || {
                let os = crate::up::systemd();
                crate::stack_lander::give_back_what_was_left(&state_dir, &branch, &os, poll)
            }
        });
        let kept = crate::up::keep(
            &mut keeper,
            &mut down_store,
            courier.as_mut(),
            &mut run_on_down,
            |store| crate::run_image::tidy(state_dir, &exe, store, &os),
            &mut left_builds,
            crate::up::OwnService {
                forget_failed_starts: &|| os.forget_failed_starts(&service),
                disable: &|| os.disable_service(&service),
            },
        )?;
        tracing::info!(name: "keeper.ended", kept = ?kept, "keeper.ended");
        Ok(ExitCode::from(crate::up::keeper_exit(&kept)))
    }
}

fn member_command(exe: &str, state: &str, arguments: Vec<String>) -> Vec<String> {
    let mut command = [exe, "--state-dir", state, QUIET_SINCE_ITS_OUTPUT_IS_KEPT]
        .map(String::from)
        .to_vec();
    command.extend(arguments);
    command
}

fn member_arguments(member: lane::Member, scoped: bool, run: &tracker::Run) -> Vec<String> {
    match member {
        lane::Member::Lane(lane) => vec![
            String::from("lane"),
            String::from("--name"),
            tracker::lane_holder(lane),
            String::from("--run"),
            run.id.to_string(),
        ],
        lane::Member::Lander if scoped => vec![
            String::from("lander"),
            String::from("--scope"),
            String::from(lane::SHARED_SCOPE),
        ],
        lane::Member::Lander => vec![String::from("lander")],
        lane::Member::StackLander => vec![
            String::from("stack-lander"),
            String::from("--run"),
            run.id.to_string(),
        ],
        lane::Member::ScopeLander { scope, .. } => vec![
            String::from("lander"),
            String::from("--scope"),
            scope,
            String::from("--until-empty"),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::{member_arguments, member_command};

    #[test]
    fn a_member_logs_no_prompt_of_a_session_to_its_output_since_that_is_kept() {
        let command = member_command("wf", "/state", vec![String::from("lane")]);
        assert_eq!(command, ["wf", "--state-dir", "/state", "--quiet", "lane"]);
    }

    #[test]
    fn the_keeper_starts_the_one_lander_bare_the_shared_one_with_its_scope_and_a_unit_scopes_until_its_scope_is_empty()
     {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let run = tracker::Runs::new(&mut store)
            .up(
                &tracker::Up {
                    lanes: Some(2),
                    ..tracker::Up::default()
                },
                jiff::Timestamp::UNIX_EPOCH,
            )
            .unwrap()
            .run;
        let zelda = lane::Member::ScopeLander {
            seat: tracker::SCOPE_SEATS_FROM,
            scope: String::from("zelda"),
        };
        for (member, scoped, arguments) in [
            (lane::Member::Lander, false, vec!["lander"]),
            (
                lane::Member::Lander,
                true,
                vec!["lander", "--scope", "shared"],
            ),
            (
                zelda,
                true,
                vec!["lander", "--scope", "zelda", "--until-empty"],
            ),
            (
                lane::Member::StackLander,
                false,
                vec!["stack-lander", "--run", "1"],
            ),
            (
                lane::Member::Lane(2),
                true,
                vec!["lane", "--name", "lane-2", "--run", "1"],
            ),
        ] {
            assert_eq!(member_arguments(member, scoped, &run), arguments);
        }
    }
}
