use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use clap::{CommandFactory, FromArgMatches};
use jiff::Timestamp;

use super::Factory;
use super::news::attend;
use super::run_changes::{go_on, grant, hold, resize};
use super::status::shows_every_factory;
use crate::branch_fetch::FETCH_BRANCH;
use crate::cli::{
    Command, FactoryCli, FactoryCommand, Global, JobCommand, ReportCommand, UPDATE,
    of_a_pinned_release,
};
use crate::hand::Hand;
use crate::output::{self, Output};
use crate::report::heavy_commands::Offered;
use crate::schedule::OwnCommand;

impl Factory {
    pub fn main(mut self, revision: store::Revision) -> ExitCode {
        let parent = rustix::process::getppid();
        revision.names_this_program();
        crate::pinned_version::names_this_program();
        if let Some(result) = self.invokes_gh() {
            return crate::exit_code(result);
        }
        if self.harness_file.is_none()
            && let Some((manifest, _)) = self.crate_built_from()
        {
            crate::logging::look_for_harness(Some(manifest));
        }
        self = self.with_github_commands();
        self = self.with_planned_variables(|name| std::env::var(name).ok());
        self = self.with_this_persons_private_file();
        self = match self.checked() {
            Ok(factory) => factory,
            Err(refused) => {
                output::error(&anyhow::anyhow!(refused));
                return ExitCode::FAILURE;
            }
        };
        if !self.is_plain_wf() {
            crate::factories_here::name_this_factory(&self.name);
        }
        lane::share_github_file(lane::github_file());
        let about = self.about();
        let named = || {
            FactoryCli::command()
                .name(self.name.clone())
                .about(about.clone())
                .mut_subcommand(UPDATE, |update| self.says_what_it_updates(update))
        };
        let command = named();
        let words: Vec<OsString> = std::env::args_os().collect();
        if let Err(refused) = self.refuse_an_agent_a_persons_command(named, &words) {
            return crate::exit_code(Err(refused));
        }
        let words =
            match crate::on_machine::run(&self.name, || self.with_own_commands(named()), words) {
                Ok(crate::on_machine::Runs::Here(words)) => words,
                Ok(crate::on_machine::Runs::There(code)) => return code,
                Err(refused) => return crate::exit_code(Err(refused)),
            };
        let typed = words.clone();
        let matches = match self.asked(command, named, words) {
            Ok(matches) => matches,
            Err(error) => error.exit(),
        };
        if let Err(refused) = crate::on_machine::refuse_a_name_left_over(&matches) {
            return crate::exit_code(Err(refused));
        }
        if self.is_dev_command(&matches)
            && let Some((_, sub)) = matches.subcommand()
        {
            return crate::exit_code(self.answer_dev(sub));
        }
        if self.is_trust_command(&matches) {
            return crate::exit_code(self.answer_trust(&matches));
        }
        if let Some((name, sub)) = matches.subcommand()
            && let Some(own) = self
                .commands
                .iter()
                .find(|own| own.command.get_name() == name)
        {
            let mut global = match Global::from_arg_matches(sub) {
                Ok(global) => global,
                Err(error) => error.exit(),
            };
            if crate::schedule::declares_its_own_by(&own.command, sub) {
                global.by = None;
            }
            let ran = global.acting(None).and_then(|_| {
                crate::run(&global, "factory", |state_dir, clock, out| {
                    self.own_command(own, sub, state_dir, clock, out)
                })
            });
            return crate::exit_code_or(ran, own.run.on_error());
        }
        let mut cli = match FactoryCli::from_arg_matches(&matches) {
            Ok(cli) => cli,
            Err(error) => error.exit(),
        };
        if cli.command.manages_factory()
            && let Some(top) = crate::logging::serving_superproject()
        {
            let here = if matches!(cli.command, FactoryCommand::Wf(Command::Setup(_))) {
                " For a private harness of the submodule's own, run `wf setup --private` here."
            } else {
                ""
            };
            return crate::exit_code(Err(anyhow::anyhow!(
                "{} belongs to {}. Run this command from that checkout.{here}",
                self.name,
                top.display()
            )));
        }
        let doctor = std::env::var_os(os::DOCTOR_STATE_DIR);
        if matches!(cli.command, FactoryCommand::Mcp(_))
            && let Some(temporary) = &doctor
        {
            cli.global.state_dir = Some(temporary.into());
        }
        self = self.sign_in_for_command(&cli.command);
        let acting = match cli.acting() {
            Ok(acting) => acting,
            Err(refused) => return crate::exit_code(Err(refused)),
        };
        let needs_crate = self.refuse_what_needs_a_crate(&cli.command);
        let runner = match crate::up::service_runner_for(&cli.command) {
            Ok(runner) => runner,
            Err(refused) => {
                let why = match needs_crate {
                    Ok(()) => refused,
                    Err(also) => anyhow::anyhow!("{refused} {also}"),
                };
                return crate::exit_code(Err(why));
            }
        };
        let service_runner = || {
            runner
                .as_deref()
                .context("include this command in service_runner_for")
        };
        if let Err(refused) = self.hands_over_to_the_open_runs_build(&cli, &typed) {
            return crate::exit_code(Err(refused));
        }
        if let Err(refused) = needs_crate {
            return crate::exit_code(Err(refused));
        }
        if let Err(refused) = self.refuse_what_needs_the_file(&cli) {
            return crate::exit_code_or(Err(refused), cli.command.exit_without_an_answer());
        }
        if let Some(temporary) = doctor
            && let FactoryCommand::Wf(Command::Job(JobCommand::List { state, all })) = &cli.command
            && std::env::var_os(super::ANSWERS_ITSELF_ENV).is_some()
        {
            return crate::exit_code(crate::job::list_for_doctors_launcher(
                &cli.global,
                *state,
                *all,
                Path::new(&temporary),
            ));
        }
        if let Err(refused) = self.pass_personal(&cli.command) {
            return crate::exit_code(Err(refused));
        }
        let no_state = cli.command.where_no_state_is();
        let ran = match &cli.command {
            FactoryCommand::Wf(Command::Report(ReportCommand::HeavyCommands(asked))) => {
                crate::show_heavy_commands(&cli.global, asked, &self.offers_as_a_job_or_check())
            }
            FactoryCommand::Wf(Command::Remove(asked)) => crate::removal::remove(
                asked,
                cli.global.state_dir.as_deref(),
                self.knows_for_its_removal(),
                crate::now(),
                Output::of(cli.global.json),
            ),
            FactoryCommand::Wf(Command::WriteCrate(asked)) => self
                .write_crate(asked, Output::of(cli.global.json))
                .map(|()| ExitCode::SUCCESS),
            FactoryCommand::Wf(Command::Setup(asked)) => self.setup(asked, &cli.global),
            FactoryCommand::Wf(command) if self.is_plain_wf() => {
                crate::run_as_plain_wf(&cli.global, command, &acting)
            }
            FactoryCommand::Wf(command) => {
                crate::run_command(&cli.global, command, |state_dir, clock, out| {
                    let tracked = format!("{}/{}", self.remote, self.branch);
                    let drafts = crate::logging::main_checkout()
                        .ok()
                        .map(|root| lane::Drafts {
                            gh: self.gh.clone(),
                            repo: self.repo(root),
                            git_limit: lane::DEFAULT_GIT_LIMIT,
                        });
                    crate::commands::execute(
                        command,
                        state_dir,
                        clock,
                        *self.memory_reserve,
                        &crate::commands::FactoryKnows {
                            branch: Some(&tracked),
                            max_attempts: Some(*self.max_attempts),
                            probes: Some(&self.probe_names()),
                            drafts: drafts.as_ref(),
                            gh: Some(&self.gh),
                            issue_kinds: &self.issue_kinds(),
                            lane_kinds: &self.lane_kinds(),
                            expects: Some(&self.expects),
                            kinds: Some(&self.program_kinds()),
                            names_within: self.names_within,
                            machine_file: Some(&jobs::machine_file()),
                            undoes_with: self.undoes_with.as_deref(),
                            scopes: self.scoped.as_ref(),
                            levels: self.levels().as_ref(),
                            stack_gates: &self.stack_gates(),
                            slot_limits: Some(&self.slot_limits),
                        },
                        &acting,
                        out,
                    )
                })
            }
            FactoryCommand::Lane(args) => crate::run(&cli.global, "lane", |state_dir, _, out| {
                self.work_lane(service_runner()?, args, state_dir, out)
            }),
            FactoryCommand::Mcp(args) if args.install => {
                crate::run(&cli.global, "mcp", |state_dir, clock, out| {
                    crate::state_location::warn(state_dir);
                    self.write_mcp_json(&args.apps, state_dir, clock(), out)
                })
            }
            FactoryCommand::Mcp(args) => crate::run(&cli.global, "mcp", |state_dir, _, _| {
                self.mcp(args, state_dir)
            }),
            FactoryCommand::Install => {
                crate::run(&cli.global, "install", |state_dir, clock, out| {
                    crate::state_location::warn(state_dir);
                    crate::commands::open_store(state_dir, clock())?;
                    self.install_on_path(out)
                })
            }
            FactoryCommand::Describe { group } => Output::of(cli.global.json)
                .show(&self.describe(*group))
                .map(|()| ExitCode::SUCCESS),
            FactoryCommand::Verify => self.verify(Output::of(cli.global.json)),
            FactoryCommand::Doctor(asked) => self.doctor(&cli.global, asked),
            FactoryCommand::TryTools(args) => crate::run(&cli.global, "try-tools", |_, _, out| {
                self.try_tools(args, out)
            }),
            FactoryCommand::DescribeForUp => Output::of(true)
                .show(&self.compared())
                .map(|()| ExitCode::SUCCESS),
            FactoryCommand::Unused { since } => self
                .unused(since.as_deref())
                .and_then(|unused| Output::of(cli.global.json).show(&unused))
                .map(|()| ExitCode::SUCCESS),
            FactoryCommand::Schedule(command) => crate::run_where(
                no_state,
                &cli.global,
                "schedule",
                |state_dir, clock, out| self.schedule(command, state_dir, clock, out),
            ),
            FactoryCommand::Lander(args) => {
                crate::run(&cli.global, "lander", |state_dir, _, out| {
                    self.land(service_runner()?, args, state_dir, out)
                })
            }
            FactoryCommand::StackLander(args) => {
                crate::run(&cli.global, "stack-lander", |state_dir, clock, out| {
                    self.land_stacks(service_runner()?, args, state_dir, clock, out)
                })
            }
            FactoryCommand::HandOver { pull_request } => {
                crate::run(&cli.global, "hand-over", |_, clock, out| {
                    self.hand_over(*pull_request, clock(), out)
                })
            }
            FactoryCommand::RepairNote {
                pull_request,
                text,
                send_back,
                ..
            } => crate::run(&cli.global, "repair-note", |_, _, out| {
                let root = crate::logging::main_checkout()?;
                self.repair_note((*pull_request, text, *send_back), root, &acting, out)
            }),
            FactoryCommand::Up(args) => crate::run(&cli.global, "up", |state_dir, _, out| {
                self.up(args, &acting, state_dir, out)
            }),
            FactoryCommand::Resize { run, from, to, .. } => {
                crate::run(&cli.global, "resize", |state_dir, clock, out| {
                    resize(*run, (*from, *to), &acting, state_dir, clock, out)
                })
            }
            FactoryCommand::GoalLane(command) => {
                crate::run(&cli.global, "goal-lane", |state_dir, clock, out| {
                    self.goal_lane(command, &acting, state_dir, clock, out)
                })
            }
            FactoryCommand::Settings(command) => crate::run_where(
                no_state,
                &cli.global,
                "settings",
                |state_dir, clock, out| {
                    self.session_settings(command, &acting, state_dir, clock, out)
                },
            ),
            FactoryCommand::At(args) => {
                crate::run_where(no_state, &cli.global, "at", |state_dir, _, out| {
                    self.at(args, &acting, state_dir, out)
                })
            }
            FactoryCommand::Grant(args) => {
                crate::run(&cli.global, "grant", |state_dir, clock, out| {
                    grant(args, &acting, state_dir, clock, out)
                })
            }
            FactoryCommand::Guards(command) => {
                crate::run(&cli.global, "guards", |state_dir, clock, out| {
                    self.guards_command(command, &acting, state_dir, clock(), out)
                })
            }
            FactoryCommand::Down(args) => {
                crate::run(&cli.global, "down", |state_dir, clock, out| {
                    self.answers_down(args, &acting, state_dir, clock, out)
                })
            }
            FactoryCommand::Restart(args) => {
                crate::run_where(no_state, &cli.global, "restart", |state_dir, _, out| {
                    self.restart(args, &acting, state_dir, out)
                })
            }
            FactoryCommand::Hold(args) => {
                crate::run(&cli.global, "hold", |state_dir, clock, out| {
                    hold(args, &acting, state_dir, clock, out)
                })
            }
            FactoryCommand::GoOn { .. } => {
                crate::run(&cli.global, "go-on", |state_dir, clock, out| {
                    go_on(&acting, state_dir, clock, out)
                })
            }
            FactoryCommand::MergeHere(args) => {
                crate::run_where(no_state, &cli.global, "merge-here", |state_dir, _, out| {
                    self.merge_here(args, &acting, state_dir, out)
                })
            }
            FactoryCommand::StopMerging(args) => crate::run_where(
                no_state,
                &cli.global,
                "stop-merging",
                |state_dir, clock, out| {
                    let os = jobs::job_runner()?;
                    out.show(&self.stop_merging(&*os, args, &acting, state_dir, clock())?)?;
                    Ok(ExitCode::SUCCESS)
                },
            ),
            FactoryCommand::Clean(args) => {
                crate::run(&cli.global, "clean", |state_dir, clock, out| {
                    let root = crate::logging::main_checkout().context(
                        "clean commits what is left in a work tree to its unit's branch, so run it inside the factory's git checkout",
                    )?;
                    let shown = self.clean(&*jobs::job_runner()?, args, &root, state_dir, clock)?;
                    out.show(&shown)?;
                    Ok(ExitCode::SUCCESS)
                })
            }
            FactoryCommand::RemoteBranches { yes } => {
                crate::run(&cli.global, "remote-branches", |state_dir, _, out| {
                    self.remote_branches(*yes, state_dir, out)
                })
            }
            FactoryCommand::Trees { command } => {
                crate::run_where(no_state, &cli.global, "trees", |state_dir, clock, out| {
                    self.trees(command.as_ref(), state_dir, clock(), out)
                })
            }
            FactoryCommand::Backup { dir } => {
                crate::run(&cli.global, "backup", |state_dir, clock, out| {
                    self.back_up(&*jobs::job_runner()?, dir, state_dir, clock(), out)
                })
            }
            FactoryCommand::Restore(args) => self.restore(args, &cli.global),
            FactoryCommand::Status(args) if cli.machine.as_deref() == Some("") => {
                shows_every_factory(args, &cli.global)
            }
            FactoryCommand::Status(args) => self.answers_status(args, &cli.global),
            FactoryCommand::Unapproved(args) => {
                crate::run(&cli.global, "unapproved", |state_dir, clock, out| {
                    self.unapproved(args, state_dir, clock, out)
                })
            }
            FactoryCommand::Why(args) => {
                crate::run_where(no_state, &cli.global, "why", |state_dir, clock, out| {
                    self.answers_why(&args.which, state_dir, clock, out)
                })
            }
            FactoryCommand::Session(args) => {
                crate::run_where(no_state, &cli.global, "session", |state_dir, clock, out| {
                    self.session(args, state_dir, clock, out)
                })
            }
            FactoryCommand::Attend { name } => {
                crate::run(&cli.global, "attend", |state_dir, clock, out| {
                    attend(name, state_dir, clock, out)
                })
            }
            FactoryCommand::News(args) => {
                crate::run_where(no_state, &cli.global, "news", |state_dir, clock, out| {
                    self.news(args, state_dir, clock, out, parent)
                })
            }
            FactoryCommand::Usage => {
                crate::run_where(no_state, &cli.global, "usage", |state_dir, clock, out| {
                    self.usage(state_dir, clock, out)
                })
            }
            FactoryCommand::Update(args) if self.is_plain_wf() => {
                crate::update::moves_the_pin(args, &cli.global)
            }
            FactoryCommand::Update(args) => {
                crate::run(&cli.global, "update", |state_dir, clock, out| {
                    if args.check {
                        return self.checks_for_a_newer_wf(state_dir, clock, out);
                    }
                    self.moves_to_another_wf(args, state_dir, clock, out)
                })
            }
            FactoryCommand::NeededChecks(args) => crate::run_where(
                no_state,
                &cli.global,
                "needed-checks",
                |state_dir, clock, out| self.needed_checks(args, state_dir, clock, out),
            ),
            FactoryCommand::Verified { pull_request } => crate::run_where(
                no_state,
                &cli.global,
                "verified",
                |state_dir, clock, out| self.verified(*pull_request, state_dir, clock, out),
            ),
            FactoryCommand::Saw(args) => {
                crate::run(&cli.global, lane::SAW_COMMAND, |state_dir, clock, out| {
                    self.saw(args, state_dir, clock, out)
                })
            }
            FactoryCommand::ReviewFindings => crate::run_where(
                no_state,
                &cli.global,
                "review-findings",
                |state_dir, clock, out| {
                    let (scope, _, store) = self.checks_of_this_checkout(state_dir, clock)?;
                    crate::review_findings::list(&scope, &store, out)
                },
            ),
            FactoryCommand::SettleFinding(args) => crate::run(
                &cli.global,
                lane::SETTLE_FINDING,
                |state_dir, clock, out| {
                    crate::review_findings::settle(args, state_dir, clock(), out)
                },
            ),
            FactoryCommand::RunByPerson { request } => crate::run(
                &cli.global,
                lane::RUN_BY_PERSON_COMMAND,
                |state_dir, clock, _| {
                    crate::person_command::run_by_person(state_dir, *request, clock)
                },
            ),
            FactoryCommand::AttachPicture(args) => crate::run(
                &cli.global,
                lane::ATTACH_PICTURE_COMMAND,
                |state_dir, clock, out| self.attach_picture(args, state_dir, clock, out),
            ),
            FactoryCommand::RunCheck(args) => {
                let ran = crate::run(&cli.global, "run-check", |state_dir, _, out| {
                    self.run_check(args, state_dir, out)
                });
                return crate::exit_code_or(ran, cli.command.exit_without_an_answer());
            }
            FactoryCommand::Hook(args) => return self.answer_hook(args, &cli.global),
            FactoryCommand::GitHook(args) => return self.answer_git_hook(args, &cli.global),
            FactoryCommand::FetchBranch => crate::run(&cli.global, FETCH_BRANCH, |_, clock, _| {
                self.fetch_the_branch(clock)
            }),
            FactoryCommand::CopyCalls { left } => crate::run(
                &cli.global,
                crate::session_end::COPY_CALLS,
                |state_dir, _, _| self.copy_calls(left, state_dir),
            ),
            FactoryCommand::NewTestsInACopy {
                base,
                test_files,
                command,
            } => crate::run(
                &cli.global,
                crate::new_tests::IN_A_COPY,
                |state_dir, _, _| {
                    crate::new_tests::prove_in_a_copy(state_dir, base, test_files, command)
                },
            ),
            FactoryCommand::SubmitReview(args) => crate::run(
                &cli.global,
                crate::asked_review::SUBMIT_REVIEW,
                |state_dir, clock, _| crate::asked_review::submit_review(state_dir, args, clock()),
            ),
            FactoryCommand::BuildItself => crate::run(
                &cli.global,
                crate::own_build::COMMAND,
                |state_dir, clock, _| {
                    let main = crate::logging::main_checkout()?;
                    crate::own_build::build_itself(&self.install()?, &main, state_dir, clock)?;
                    Ok(ExitCode::SUCCESS)
                },
            ),
            FactoryCommand::StandIn(args) => self
                .stands_in(&args.checkout, &args.words)
                .and_then(|stands_in| Output::of(false).show(&stands_in))
                .map(|()| ExitCode::SUCCESS),
            FactoryCommand::AnswersForItsRun(args) => self
                .answers_for_its_run(&args.checkout, &args.words)
                .and_then(|answers| Output::of(false).show(&answers))
                .map(|()| ExitCode::SUCCESS),
            FactoryCommand::Hosts(command) => crate::run(&cli.global, "hosts", |_, _, out| {
                crate::hosts::answer(command, &self.name, out)
            }),
            FactoryCommand::Keep => crate::run(&cli.global, "keep", |state_dir, _, out| {
                self.keep(state_dir, out)
            }),
        };
        crate::exit_code(ran)
    }

    pub(super) fn offers_as_a_job_or_check(&self) -> Offered {
        let mut offered = Offered::by(&self.name);
        for run in &self.owner_jobs {
            let takes = crate::mcp::TakesATarget::of(&self.job_targets, &run.name, &run.command);
            let adds_words = takes.is_some_and(|takes| !takes.fills_a_place());
            offered.add(&run.name, &run.command, adds_words);
        }
        for check in &self.owner_checks {
            offered.add(
                &check.run.name,
                &check.run.command,
                check.target().is_some(),
            );
            if let Some(fix) = check.fix() {
                offered.add(&fix.run.name, &fix.run.command, fix.takes_files());
            }
        }
        for (name, command) in self.held_back_commands() {
            offered.add(name, &command, false);
        }
        for server in &self.dev_servers {
            offered.add(server.name(), server.command(), false);
        }
        let of_scopes = self.scopes.iter().flat_map(lane::Scope::checks);
        let of_the_stack_lander = self
            .stack_lander
            .iter()
            .map(|(gate, _)| gate)
            .chain(&self.stack_lander_quick_check)
            .chain(&self.stack_lander_same_check)
            .chain(&self.stack_lander_settles_with)
            .chain(&self.stack_lander_checks_reused_with);
        for check in of_scopes.chain(of_the_stack_lander) {
            offered.add(&check.name, &check.command, false);
        }
        if let Some(tests) = &self.stack_lander_named_tests {
            offered.add(&tests.run.name, &tests.run.command, true);
        }
        offered
    }

    fn about(&self) -> String {
        if self.is_plain_wf() {
            let whose = if self.harness_file.is_some() {
                "this repository's"
            } else {
                "your private"
            };
            return format!(
                "{}: the harness that {whose} {} describes",
                self.name,
                harness_file::FILE
            );
        }
        let kinds: Vec<&str> = self.programs.kinds().collect();
        format!(
            "{}: a factory on wfactory 2, working units of kind {}",
            self.name,
            kinds.join(", ")
        )
    }

    fn says_what_it_updates(&self, update: clap::Command) -> clap::Command {
        if self.is_plain_wf() {
            of_a_pinned_release(update)
        } else {
            update
        }
    }

    pub(super) fn checked(mut self) -> Result<Factory, String> {
        self = self.without_a_file_that_does_not_fit();
        self = self.with_the_guards_and_guides_of_its_files();
        self = self.checked_fork()?;
        self.checked_queue_cap()?;
        self.checked_kinds_worked_from_a_body()?;
        self.checked_question_defaults()?;
        crate::schedule::check_own_names(
            &FactoryCli::command().subcommands(self.dev_command()),
            &self.commands,
            &self.scheduled,
        )?;
        crate::schedule::check_own_help(&self.commands)?;
        self.scoped = self.checked_scopes()?;
        self.refused_owner_checks()?;
        self.refused_checks_by_eye()?;
        self.check_personal().map_err(|error| error.to_string())?;
        self.refused_job_variables()?;
        self.refused_dev_servers()?;
        self.refused_stacks()?;
        self.refused_reviewer()?;
        self.checked_own_build()?;
        self.guards.checked()?;
        self.probes = self.all_probes();
        self.pull_requests_every = None;
        crate::schedule::check_probes(&self.probes, &self.scheduled)?;
        self.scheduled
            .extend(crate::schedule::probes_function(&self.probes));
        Ok(self)
    }

    pub(super) fn asked(
        &self,
        command: clap::Command,
        built_again: impl FnOnce() -> clap::Command,
        words: impl IntoIterator<Item = OsString>,
    ) -> Result<clap::ArgMatches, clap::Error> {
        crate::meant::matches(
            self.with_own_commands(command),
            || self.with_own_commands(built_again()),
            words,
        )
    }

    pub(super) fn is_its_own_command(&self, matches: &clap::ArgMatches) -> bool {
        self.is_dev_command(matches)
            || self.is_trust_command(matches)
            || matches.subcommand_name().is_some_and(|name| {
                self.commands
                    .iter()
                    .any(|own| own.command.get_name() == name)
            })
    }

    fn with_own_commands(&self, command: clap::Command) -> clap::Command {
        command
            .subcommands(self.dev_command())
            .subcommands(self.trust_command())
            .subcommands(self.commands.iter().map(|own| own.command.clone()))
    }

    fn own_command(
        &self,
        own: &OwnCommand,
        matches: &clap::ArgMatches,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let span = tracing::info_span!("factory_command", name = own.command.get_name());
        let _entered = span.enter();
        std::fs::create_dir_all(state_dir)?;
        own.run.call(matches, self.hand(state_dir, clock, out))
    }

    pub(super) fn hand<'a>(
        &self,
        state_dir: &'a Path,
        clock: &'a dyn Fn() -> Timestamp,
        out: Output,
    ) -> Hand<'a, ()> {
        Hand {
            store: (),
            state_dir,
            clock,
            root: crate::logging::git_toplevel(),
            gh: self.gh.clone(),
            scopes: self.scoped.clone(),
            owner_checks: self.owner_checks.clone(),
            checks_by_eye: self.checks_by_eye.clone(),
            deciding_files: self.deciding_files.clone(),
            starts: self.starts_by(),
            default_branch: self.default_branch(),
            memory_reserve: *self.memory_reserve,
            slot_limits: self.slot_limits.clone(),
            runs_checks_with: Some(self.runner_parts(state_dir)),
            offers: self.tools_offered(),
            answer_by: None,
            guards: self.guards.in_force().to_vec(),
            owner_jobs: self.owner_jobs.clone(),
            default_worker: Some(self.default_worker()),
            stack_gates: self.stack_gates(),
            issue_queues: self.issue_queues(),
            out,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Factory;
    use crate::factory::tests::shared_only;

    #[test]
    fn a_factorys_own_command_reads_the_scopes_the_factory_lands_by() {
        let mut factory = Factory::new("f")
            .scope(lane::Scope::shared(["src/**"]).unwrap())
            .scope(lane::Scope::new("zelda", ["fighters/zelda/**"]).unwrap())
            .scope_of(shared_only)
            .command(clap::Command::new("scopes"), |_, hand| {
                let names = hand.scopes().map(lane::Scopes::names);
                anyhow::ensure!(
                    names == Some(vec![lane::SHARED_SCOPE, "zelda"]),
                    "{names:?}"
                );
                Ok(())
            });
        factory.scoped = factory.checked_scopes().unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        let ran = factory.own_command(
            &factory.commands[0],
            &clap::ArgMatches::default(),
            state_dir.path(),
            &crate::now,
            crate::output::Output::of(false),
        );
        assert!(ran.is_ok(), "{ran:?}");
    }

    #[test]
    fn only_the_command_that_declares_by_keeps_it_from_naming_who_acts() {
        let own = clap::Command::new("spent")
            .subcommand(clap::Command::new("unit"))
            .subcommand(clap::Command::new("jobs").arg(clap::Arg::new("by").long("by")));
        for (said, declared) in [
            (&["spent", "jobs", "--by", "memory"][..], true),
            (&["spent", "jobs"][..], true),
            (&["spent", "unit"][..], false),
            (&["spent"][..], false),
        ] {
            let asked = own.clone().try_get_matches_from(said).unwrap();
            assert_eq!(
                crate::schedule::declares_its_own_by(&own, &asked),
                declared,
                "{said:?}"
            );
        }
    }
}
