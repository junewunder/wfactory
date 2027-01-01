use std::collections::{BTreeMap, BTreeSet};

use jiff::SignedDuration;

use super::{Chosen, ChosenBy, Factory};
use crate::describe::{
    Amount, AskedPortShown, BuiltFrom, CheckShown, CommandShown, Description, DevServerShown,
    ExtensionShown, FixShown, FunctionShown, Functions, Group, JobShown, KindShown, Kinds, Landing,
    LaneShown, LeftToCiShown, LimitShown, NewsMoved, OwnersSession, PROGRAMS_CHOOSE, Printable,
    ReadinessShown, ResolverShown, ScopeShown, Setup, SlotShown, StackLanderShown, TellsReadyShown,
    Time, ToolShown, Tools, Unprinted, WorkerShown, names_a_secret, wf_tools,
};
use crate::guard::Answer;
use crate::guard::packs::{InForce, Way};
use crate::guard::ways::Ways;
use crate::mcp::TakesATarget;
use crate::schedule::Runs;

const LANE_OF_ITS_OWN_TAKE: &str = "what its own function claims";

impl Factory {
    pub(super) fn describe(&self, only: Option<Group>) -> Description {
        let unprinted = Unprinted::new(self.env_not_to_print());
        let wants = |group: Group| only.is_none_or(|only| only == group);
        Description {
            factory: unprinted.prose(&self.name),
            kinds: wants(Group::Kinds).then(|| self.kinds_shown(&unprinted)),
            commands: wants(Group::Commands).then(|| self.commands_shown(&unprinted)),
            checks: wants(Group::Checks).then(|| self.checks_shown(&unprinted)),
            jobs: wants(Group::Jobs).then(|| self.jobs_shown(&unprinted)),
            dev_servers: (wants(Group::Jobs) && !self.dev_servers.is_empty())
                .then(|| self.dev_servers_shown(&unprinted)),
            tools: wants(Group::Tools).then(|| self.tools_shown(&unprinted)),
            functions: wants(Group::Functions).then(|| self.functions_shown(&unprinted)),
            workers: wants(Group::Workers).then(|| self.workers_shown(&unprinted)),
            limits: wants(Group::Limits).then(|| self.limits_shown()),
            landing: wants(Group::Landing).then(|| self.landing_shown(&unprinted)),
            setup: wants(Group::Setup).then(|| self.setup_shown(&unprinted)),
            not_listed: only
                .is_none_or(Group::leaves_something_to_programs)
                .then_some(PROGRAMS_CHOOSE),
        }
    }

    pub(super) fn env_not_to_print(&self) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .filter(|(name, _)| names_a_secret(name))
            .collect();
        env.extend(self.passed_env());
        env
    }

    fn kinds_shown(&self, unprinted: &Unprinted) -> Kinds {
        let lanes = self.lane_kinds();
        let programs: BTreeSet<&str> = self.programs.kinds().collect();
        let named_by_lanes = lanes
            .iter()
            .filter_map(lane::LaneKind::unit_kinds)
            .flatten()
            .map(String::as_str);
        let kinds: BTreeSet<&str> = programs
            .iter()
            .copied()
            .chain(named_by_lanes)
            .chain(self.expects.keys().map(String::as_str))
            .chain(self.undoes_with.as_deref())
            .chain(self.updates_with.as_deref())
            .collect();
        let lanes_where = |takes: &dyn Fn(&lane::LaneKind) -> bool| -> Vec<Printable> {
            lanes
                .iter()
                .filter(|lane| takes(lane))
                .map(|lane| unprinted.prose(lane.name()))
                .collect()
        };
        Kinds {
            kinds: kinds
                .into_iter()
                .map(|kind| KindShown {
                    kind: unprinted.prose(kind),
                    has_program: programs.contains(kind),
                    hands_off_to_lander: self.programs_with_lander.contains(kind),
                    lanes: lanes_where(&|lane| match lane.unit_kinds() {
                        Some(taken) => taken.iter().any(|taken| taken == kind),
                        None => lane.work_is_listed(),
                    }),
                    lanes_that_may_take_it: lanes_where(&|lane| {
                        lane.unit_kinds().is_none() && !lane.work_is_listed()
                    }),
                    expected_to_take: self.expects.get(kind).copied().map(Time::from),
                    undoes_landed_units: self.undoes_with.as_deref() == Some(kind),
                    mends_updates: self.updates_with.as_deref() == Some(kind),
                })
                .collect(),
            lanes: lanes
                .iter()
                .map(|lane| LaneShown {
                    lane: unprinted.prose(lane.name()),
                    takes: unprinted.prose(&what_it_takes(lane)),
                    chosen_by: if self.kinds.is_empty() {
                        ChosenBy::Wf
                    } else {
                        ChosenBy::Factory
                    },
                })
                .collect(),
        }
    }

    fn commands_shown(&self, unprinted: &Unprinted) -> Vec<CommandShown> {
        let is_public = |command: &clap::Command| !command.is_hide_set();
        self.commands
            .iter()
            .map(|own| &own.command)
            .filter(|command| is_public(command))
            .map(|command| {
                let name = command.get_name();
                let about = command.get_about().map(ToString::to_string);
                CommandShown {
                    command: unprinted.prose(name),
                    says: unprinted.first_sentence(&about.unwrap_or_default()),
                    nested_commands_listed_by: command
                        .get_subcommands()
                        .any(is_public)
                        .then(|| unprinted.prose(&format!("{} help {name}", self.name))),
                }
            })
            .collect()
    }

    fn checks_shown(&self, unprinted: &Unprinted) -> Vec<CheckShown> {
        let shown = |check: &lane::RunCheck, run_by: &str| CheckShown {
            check: unprinted.prose(&check.name),
            command: Some(unprinted.command(&check.command)),
            time_limit: Some(Time::from(check.time_limit)),
            do_this: None,
            should_see: None,
            run_by: unprinted.prose(run_by),
            covers: None,
            does_not_cover: Vec::new(),
            for_each_package: false,
            only_when_ready: None,
            pass_holds_by_its_packages_files: false,
            on_a_copy: false,
            target: None,
            new_tests_target: None,
            fix: None,
        };
        let owners = self.owner_checks.iter().map(|check| CheckShown {
            covers: check
                .covered_patterns()
                .map(|paths| paths.iter().map(|path| unprinted.setting(path)).collect()),
            does_not_cover: check
                .patterns_not_covered()
                .iter()
                .map(|path| unprinted.setting(path))
                .collect(),
            for_each_package: check.runs_for_each_package(),
            only_when_ready: check.readiness().map(|readiness| ReadinessShown {
                tells: match readiness.tells() {
                    lane::TellsReady::Command(command) => TellsReadyShown::Command {
                        command: unprinted.command(command),
                        time_limit: Time::from(readiness.limit()),
                    },
                    lane::TellsReady::InstalledAsLocked { lock, installed } => {
                        TellsReadyShown::InstalledAsLocked {
                            lock: unprinted.setting(lock),
                            installed: unprinted.setting(installed),
                        }
                    }
                },
                job: match readiness.remedy() {
                    lane::Remedy::Job(job) => Some(unprinted.prose(job)),
                    lane::Remedy::Words(_) => None,
                },
                what_to_do: match readiness.remedy() {
                    lane::Remedy::Job(_) => None,
                    lane::Remedy::Words(words) => Some(unprinted.prose(words)),
                },
            }),
            pass_holds_by_its_packages_files: check.pass_holds_by_its_packages_files(),
            on_a_copy: check.runs_on_a_copy(),
            target: match (check.listed_targets(), check.target()) {
                (Some(listed), _) => Some(unprinted.prose(&listed.rule_in_words())),
                (None, Some(target)) => Some(unprinted.first_sentence(&target.description)),
                (None, None) => None,
            },
            new_tests_target: self
                .proves_new_tests
                .then(|| self.target_shown(&check.run.name, &check.run.command, unprinted))
                .flatten(),
            fix: check.fix().map(|fix| FixShown {
                job: unprinted.prose(&fix.run.name),
                command: unprinted.command(&fix.run.command),
                time_limit: Time::from(fix.run.time_limit),
                on_changed_files: fix.takes_files(),
            }),
            ..shown(&check.run, "a session someone opened")
        });
        let by_eye = self.checks_by_eye.iter().map(|check| CheckShown {
            check: unprinted.prose(check.name()),
            command: None,
            time_limit: None,
            do_this: Some(unprinted.prose(&check.look().do_this)),
            should_see: Some(unprinted.prose(&check.look().should_see)),
            run_by: unprinted.prose("a person, who answers with saw"),
            covers: Some(
                check
                    .covered_patterns()
                    .iter()
                    .map(|path| unprinted.setting(path))
                    .collect(),
            ),
            does_not_cover: Vec::new(),
            for_each_package: false,
            only_when_ready: None,
            pass_holds_by_its_packages_files: false,
            on_a_copy: false,
            target: None,
            new_tests_target: None,
            fix: None,
        });
        let of_scopes = self.scopes.iter().flat_map(|scope| {
            scope
                .checks()
                .iter()
                .map(|check| shown(check, &format!("a landing in scope {}", scope.name())))
        });
        let of_stacks = self
            .stack_lander
            .iter()
            .map(|(gate, _)| shown(gate, "the stack lander"));
        let quick_for_stacks = self
            .stack_lander_quick_check
            .iter()
            .map(|check| shown(check, "the stack lander, before its gate"));
        let tests_for_stacks = self
            .stack_lander_named_tests
            .iter()
            .map(|tests| shown(&tests.run, "the stack lander, with the tests that failed"));
        let counted_for_stacks = self
            .stack_lander_same_check
            .iter()
            .map(|check| shown(check, "units, and a pass counts for the stack lander"));
        owners
            .chain(by_eye)
            .chain(of_scopes)
            .chain(quick_for_stacks)
            .chain(of_stacks)
            .chain(tests_for_stacks)
            .chain(counted_for_stacks)
            .collect()
    }

    fn target_shown(
        &self,
        name: &str,
        command: &[String],
        unprinted: &Unprinted,
    ) -> Option<Printable> {
        TakesATarget::of(&self.job_targets, name, command).map(|takes| {
            let rule = takes.rule_in_words();
            match takes.fills_a_place() {
                true => unprinted.prose(&rule),
                false => unprinted.first_sentence(&rule),
            }
        })
    }

    fn variables_shown(
        &self,
        job: &str,
        which: fn(&crate::JobVariables) -> &[String],
    ) -> Vec<Printable> {
        let declared = self.job_variables.iter().filter(|of| of.job == job);
        declared
            .flat_map(which)
            .map(|name| Printable::name_of_a_variable(name))
            .collect()
    }

    fn jobs_shown(&self, unprinted: &Unprinted) -> Vec<JobShown> {
        let is_for_new_tests = |name: &str| {
            self.proves_new_tests && self.owner_checks.iter().any(|check| check.run.name == name)
        };
        let owners = self.owner_jobs.iter().map(|run| JobShown {
            job: unprinted.prose(&run.name),
            command: Some(unprinted.command(&run.command)),
            time_limit: Some(Time::from(run.time_limit)),
            target: self.target_shown(&run.name, &run.command, unprinted),
            belongs_to_the_checkout: self.checkout_jobs.contains(&run.name),
            needs_variables: self.variables_shown(&run.name, |of| &of.needs),
            takes_variables: self.variables_shown(&run.name, |of| &of.takes),
        });
        let only_in_programs = self
            .job_targets
            .iter()
            .filter(|target| !self.owner_jobs.iter().any(|run| run.name == target.job))
            .filter(|target| !is_for_new_tests(&target.job))
            .map(|target| JobShown {
                job: unprinted.prose(&target.job),
                command: None,
                time_limit: None,
                target: self.target_shown(&target.job, &[], unprinted),
                belongs_to_the_checkout: false,
                needs_variables: Vec::new(),
                takes_variables: Vec::new(),
            });
        owners.chain(only_in_programs).collect()
    }

    fn dev_servers_shown(&self, unprinted: &Unprinted) -> Vec<DevServerShown> {
        self.dev_servers
            .iter()
            .map(|server| {
                let readiness = server.readiness();
                DevServerShown {
                    server: unprinted.prose(server.name()),
                    command: unprinted.command(server.command()),
                    memory_max: server.memory_max(),
                    ready_when: readiness.map(|(when, _)| unprinted.prose(&when.in_words())),
                    ready_within: readiness.map(|(_, limit)| limit.into()),
                    ports: server
                        .ports()
                        .map(|(env, from)| AskedPortShown {
                            env: unprinted.prose(env),
                            first: *from.start(),
                            last: *from.end(),
                        })
                        .collect(),
                }
            })
            .collect()
    }

    pub(super) fn of_an_owners_session(&self) -> OwnersSession {
        OwnersSession {
            takes_units: self.programs.kinds().next().is_some(),
            has_checks: !self.owner_checks.is_empty(),
            has_whole_checks: self
                .owner_checks
                .iter()
                .any(lane::OperatorCheck::runs_whole),
            has_checks_by_eye: !self.checks_by_eye.is_empty(),
            has_jobs: !self.owner_jobs.is_empty()
                || self.owner_checks.iter().any(|check| check.fix().is_some()),
            has_dev_servers: !self.dev_servers.is_empty(),
            reads_github: true,
            proves_new_tests: self.proves_new_tests,
            offers_reviews: self.fresh_reviewer.is_some(),
            hands_over: self.stack_lander.is_some(),
        }
    }

    fn tools_shown(&self, unprinted: &Unprinted) -> Tools {
        let top = crate::logging::toplevel_by_files_or_git();
        let owners = OwnersSession {
            reads_github: top.as_deref().is_none_or(|top| self.reads_github_from(top)),
            ..self.of_an_owners_session()
        };
        let served_to_lanes = *self.session_tools;
        let scripts = top
            .map(|top| self.script_tools_in(&top, &os::RunsWithInput::default()))
            .unwrap_or_default();
        let own = self
            .tools
            .iter()
            .chain(&scripts.tools)
            .map(|tool| ToolShown {
                tool: unprinted.prose(&tool.name),
                says: unprinted.first_sentence(&tool.description),
                chosen_by: ChosenBy::Factory,
                lanes_sessions: served_to_lanes && tool.call.is_for_lanes(),
                owners_sessions: owners.takes_units || !tool.call.needs_a_unit(),
            });
        let of_wf = wf_tools(&owners).into_iter().map(|tool| ToolShown {
            tool: Printable::of_wf(tool.name),
            says: Printable::of_wf(tool.says),
            chosen_by: ChosenBy::Wf,
            lanes_sessions: served_to_lanes && tool.lanes_sessions,
            owners_sessions: tool.owners_sessions,
        });
        Tools {
            served_to_lanes,
            served_to_lanes_chosen_by: self.session_tools.by(),
            list: own.chain(of_wf).collect(),
            left_out_scripts: scripts
                .left_out
                .iter()
                .map(|left| unprinted.prose(&left.to_string()))
                .collect(),
        }
    }

    fn functions_shown(&self, unprinted: &Unprinted) -> Functions {
        Functions {
            functions: self
                .scheduled
                .iter()
                .map(|function| FunctionShown {
                    name: unprinted.prose(&function.name),
                    every: Time::from(function.interval),
                    chosen_by: match function.run {
                        Runs::Own(_) | Runs::Backup { .. } => ChosenBy::Factory,
                        Runs::Probes(_) => ChosenBy::Wf,
                    },
                })
                .collect(),
            probes: self
                .all_probes()
                .iter()
                .map(|probe| FunctionShown {
                    name: unprinted.prose(&probe.name),
                    every: Time::from(probe.every),
                    chosen_by: ChosenBy::Factory,
                })
                .collect(),
            runs_a_function_when_a_run_ends: self.on_down.is_some(),
        }
    }

    fn workers_shown(&self, unprinted: &Unprinted) -> Vec<WorkerShown> {
        let choice = lane::WorkerChoice::default();
        let shown = |name: Option<&String>, worker: &dyn lane::Worker, chosen_by| WorkerShown {
            worker: name.map(|name| unprinted.prose(name)),
            provider: unprinted.prose(&plain_provider(worker.provider())),
            model: worker
                .asked_model(&choice)
                .map(|model| unprinted.setting(model)),
            effort: worker
                .asked_effort(&choice)
                .map(|effort| unprinted.setting(effort.name())),
            permission_mode: worker
                .asked_permission_mode(&choice)
                .map(|mode| unprinted.setting(mode.name())),
            permission_mode_chosen_by: worker.asked_permission_mode(&choice).map(|_| {
                if worker.leaves_permission_mode_to_wf() {
                    ChosenBy::Wf
                } else {
                    chosen_by
                }
            }),
            sets_without_showing: worker.sets_without_showing(),
            chosen_by,
        };
        let default = shown(None, &**self.worker, self.worker.by());
        let named = self
            .named_workers
            .iter()
            .map(|(name, worker)| shown(Some(name), &**worker, ChosenBy::Factory));
        std::iter::once(default).chain(named).collect()
    }

    fn limits_shown(&self) -> Vec<LimitShown> {
        let time = |time: &SignedDuration| Amount::Time(Time::from(*time));
        let count = |count: &u32| Amount::Count(*count);
        let bytes = |bytes: &u64| Amount::Bytes(*bytes);
        vec![
            limit(
                "max_attempts",
                "attempts at a unit before it is stuck",
                &self.max_attempts,
                count,
            ),
            limit(
                "max_sessions",
                "sessions and reviews a unit may start before it is stuck",
                &self.max_sessions,
                |most| most.map_or(Amount::NoLimit, Amount::Count),
            ),
            limit(
                "max_tokens",
                "tokens a unit's sessions and reviews may use before it is stuck",
                &self.max_tokens,
                |most| {
                    most.map_or(Amount::NoLimit, |most| Amount::Tokens {
                        tokens: most.tokens,
                        cached_input_counts: most.cached_input == lane::CachedInput::Counts,
                    })
                },
            ),
            limit(
                "max_session_time",
                "time a unit's sessions and reviews may run, added up, before it is stuck",
                &self.max_session_time,
                |most| most.map_or(Amount::NoLimit, |most| Amount::Time(Time::from(most))),
            ),
            limit(
                "max_refusals",
                "refused landings of a unit before it is stuck",
                &self.max_refusals,
                count,
            ),
            limit(
                "checks_run_again",
                "times a check that gave no verdict runs again",
                &self.checks_run_again,
                count,
            ),
            limit(
                "queue_cap",
                "pull requests and candidates waiting to land before lanes claim no more",
                &self.queue_cap,
                count,
            ),
            limit(
                "lands_in_stacks_of",
                "most candidates the lander checks together, split in halves when they fail: when wf chose it, only those whose landing checks are all keyed",
                &self.lands_in_stacks_of,
                count,
            ),
            limit(
                "questions_take_defaults_after",
                "shortest time after which a question takes its default, when its asker set a time",
                &self.questions_take_defaults_after,
                |shortest| match shortest {
                    Some(shortest) => time(shortest),
                    None => Amount::Whether(false),
                },
            ),
            limit(
                "lease",
                "how long a lane's claim holds unless renewed",
                &self.lease,
                time,
            ),
            limit(
                "owner_lease",
                "how long the claim of a session someone opened holds unless renewed",
                &self.owner_lease,
                time,
            ),
            limit(
                "memory_reserve",
                "memory that jobs leave free",
                &self.memory_reserve,
                bytes,
            ),
            limit(
                "pause_below",
                "share of a plan's 5-hour window left when lanes pause",
                &self.pause_below,
                |percent| Amount::Percent(*percent),
            ),
            limit(
                "keeps_the_choice_of_worker",
                "whether only the factory picks workers, so settings set --use-worker is refused",
                &self.keeps_the_choice_of_worker,
                |how| Amount::Whether(how.is_some()),
            ),
            limit(
                "holds_takes_while_paused",
                "whether a session someone opened waits out that pause too before it takes a unit",
                &self.holds_takes_while_paused,
                |holds| Amount::Whether(*holds),
            ),
            limit(
                "takes_wishes",
                "whether a session someone opened can file what a person asked for and take it in one call",
                &self.takes_wishes,
                |wishes| Amount::Whether(wishes.is_some()),
            ),
            limit(
                "looks_at_jobs_every",
                "time between looks at a running job",
                &self.poll,
                time,
            ),
            limit(
                "looks_for_work_every",
                "time between looks of an idle lane or lander",
                &self.idle,
                time,
            ),
            limit(
                "builds_kept_unused",
                "how long a kept build stays when nothing uses it",
                &self.builds_kept_unused,
                time,
            ),
            limit(
                "job_outputs_whole_for",
                "how long a job's output stays whole after the job ended",
                &self.job_outputs_whole_for,
                time,
            ),
            limit(
                "job_outputs_at_most",
                "size of all job outputs above which the oldest are cut to their end",
                &self.job_outputs_at_most,
                bytes,
            ),
            limit(
                "keeps_its_build_current",
                "memory the build of the factory's own code waits for, when tool servers start one",
                &self.keeps_its_build_current,
                |build| {
                    build.map_or(Amount::Whether(false), |build| {
                        Amount::Bytes(build.memory_needed)
                    })
                },
            ),
            limit(
                "stack_lander_keeps_at_most",
                "ignored files the stack lander's tree keeps between gates",
                &self.stack_lander_keeps,
                bytes,
            ),
            limit(
                "stack_lander_waits_for_company",
                "longest time a lone finished change waits for another before its full check",
                &self.stack_lander_waits_for_company,
                |at_most| match at_most {
                    Some(at_most) => time(at_most),
                    None => Amount::Whether(false),
                },
            ),
            limit(
                "hook_limits.session_starts",
                "time all hook handlers get together when a session starts",
                &self.hook_limits,
                |limits| time(&limits.session_starts),
            ),
            limit(
                "hook_limits.prompt_sent",
                "time they get when a prompt is sent",
                &self.hook_limits,
                |limits| time(&limits.prompt_sent),
            ),
            limit(
                "hook_limits.before_tool",
                "time they get before a tool call",
                &self.hook_limits,
                |limits| time(&limits.before_tool),
            ),
            limit(
                "hook_limits.after_tool",
                "time they get after a tool call",
                &self.hook_limits,
                |limits| time(&limits.after_tool),
            ),
            limit(
                "hook_limits.stops",
                "time they get when a session stops",
                &self.hook_limits,
                |limits| time(&limits.stops),
            ),
            limit(
                "hook_limits.session_ends",
                "time they get when a session ends",
                &self.hook_limits,
                |limits| time(&limits.session_ends),
            ),
            limit(
                "refuses_a_stop_at_most",
                "times in a row a handler's refusal keeps a session from stopping",
                &self.refuses_a_stop_at_most,
                |times| Amount::Count(*times),
            ),
            limit(
                "start_text_bytes",
                "bytes of the text a session is told at its start",
                &self.start_text_bytes,
                |most| Amount::Count(u32::try_from(*most).unwrap_or(u32::MAX)),
            ),
        ]
    }

    fn landing_shown(&self, unprinted: &Unprinted) -> Landing {
        let settings = |said: &[String]| -> Vec<Printable> {
            said.iter().map(|one| unprinted.setting(one)).collect()
        };
        Landing {
            remote: unprinted.setting(&self.remote),
            branch: unprinted.setting(&self.branch),
            branch_chosen_by: self.branch.by(),
            code_also_on: self
                .code_also_on
                .iter()
                .map(|remote| unprinted.setting(remote))
                .collect(),
            operator_sign_off: self.operator_sign_off,
            pushes_to_fork: self.fork.as_deref().map(|fork| unprinted.setting(fork)),
            lander_chosen_by: self.lander.by(),
            merge_method: self.merge_method,
            names_each_units_scope: self.scope_of.is_some(),
            scopes: self
                .scopes
                .iter()
                .map(|scope| ScopeShown {
                    scope: unprinted.prose(scope.name()),
                    may_change: settings(scope.may_change().patterns()),
                    checks: scope
                        .checks()
                        .iter()
                        .map(|check| unprinted.prose(&check.name))
                        .collect(),
                })
                .collect(),
            stack_lander: self
                .stack_lander
                .as_ref()
                .map(|(gate, status)| StackLanderShown {
                    gate: unprinted.prose(&gate.name),
                    commit_status: unprinted.setting(status),
                }),
            stack_lander_quick_check: self
                .stack_lander_quick_check
                .as_ref()
                .map(|check| unprinted.prose(&check.name)),
            stack_lander_sorts_by_tests: self
                .stack_lander_named_tests
                .as_ref()
                .map(|tests| unprinted.prose(&tests.run.name)),
            stack_lander_takes_passes_of: self
                .stack_lander_same_check
                .iter()
                .map(|check| unprinted.prose(&check.name))
                .collect(),
            stack_lander_toolchain: (!self.stack_lander_toolchain.is_empty())
                .then(|| unprinted.command(&self.stack_lander_toolchain)),
            stack_lander_resolvers: self
                .stack_lander_resolvers
                .iter()
                .map(|resolver| ResolverShown {
                    resolver: unprinted.prose(resolver.name()),
                    settles: settings(resolver.patterns()),
                })
                .collect(),
            stack_lander_settles_conflicts_with: self
                .stack_lander_settles_with
                .as_ref()
                .map(|command| unprinted.prose(&command.name)),
            stack_lander_checks_reused_conflicts_with: self
                .stack_lander_checks_reused_with
                .as_ref()
                .map(|check| unprinted.prose(&check.name)),
        }
    }

    fn setup_shown(&self, unprinted: &Unprinted) -> Setup {
        let env: BTreeSet<&String> = self.env.iter().map(|(name, _)| name).collect();
        Setup {
            built_from: self.crate_built_from().map(|(manifest, binary)| BuiltFrom {
                manifest: unprinted.setting(manifest),
                binary: unprinted.setting(binary),
            }),
            installed_as: self.installed_program().map(|name| unprinted.setting(name)),
            requires: self
                .required_programs()
                .into_iter()
                .map(|command| unprinted.setting(command))
                .collect(),
            needs_github_sign_in: self.needs_github_sign_in,
            gh: unprinted.setting(&self.gh.program.to_string_lossy()),
            gh_chosen_by: part_chosen_by(
                self.gh.by(),
                self.gh.program.as_path(),
                std::path::Path::new(lane::DEFAULT_GH_PROGRAM),
            ),
            reads_github_words_from: match self.gh.words_from {
                lane::WordsFrom::SignedInAccount => Printable::of_wf("the signed-in account"),
                lane::WordsFrom::SignedInAccountAnd(others) => {
                    unprinted.prose(&format!("the signed-in account and {}", others.join(", ")))
                }
                lane::WordsFrom::WhoCanPush => Printable::of_wf(
                    "accounts that can push to the repository, or owners, members and collaborators when permissions are unavailable",
                ),
                lane::WordsFrom::Everyone => Printable::of_wf("everyone"),
                lane::WordsFrom::Nobody => Printable::of_wf("nobody"),
            },
            reads_github_words_from_chosen_by: part_chosen_by(
                self.gh.by(),
                &self.gh.words_from,
                &lane::WordsFrom::default(),
            ),
            counts_labels_from: match self.gh.labels_from {
                lane::LabelsFrom::Anyone => Printable::of_wf("anyone"),
                lane::LabelsFrom::WhoMayApprove => {
                    Printable::of_wf("an account that may approve work")
                }
                lane::LabelsFrom::WhoMayApproveAnd(apps) => unprinted.prose(&format!(
                    "an account that may approve work and {}",
                    apps.join(", ")
                )),
            },
            counts_labels_from_chosen_by: part_chosen_by(
                self.gh.by(),
                &self.gh.labels_from,
                &lane::LabelsFrom::default(),
            ),
            respect_assignees: self.gh.respect_assignees,
            env: env
                .into_iter()
                .map(|name| Printable::name_of_a_variable(name))
                .collect(),
            prepares_work_trees: self.prepare.is_some(),
            deciding_files: self.deciding_files.as_ref().map(|files| {
                files
                    .patterns()
                    .iter()
                    .map(|pattern| unprinted.setting(pattern))
                    .collect()
            }),
            builds_make_again: self.builds_make_again.as_ref().map(|ignored| {
                ignored
                    .patterns()
                    .iter()
                    .map(|pattern| unprinted.setting(pattern))
                    .collect()
            }),
            test_files: self.test_files.as_ref().map(|files| {
                files
                    .patterns()
                    .iter()
                    .map(|pattern| unprinted.setting(pattern))
                    .collect()
            }),
            slots: self
                .slot_limits
                .iter()
                .map(|(name, at_once)| SlotShown {
                    name: unprinted.prose(name),
                    at_once: *at_once,
                })
                .collect(),
            extensions: self
                .extensions
                .iter()
                .map(|extension| ExtensionShown {
                    name: unprinted.prose(&extension.name),
                    wf_lacks: unprinted.prose(&extension.wf_lacks),
                })
                .collect(),
            left_to_ci: self
                .left_to_ci
                .iter()
                .map(|left| LeftToCiShown {
                    step: unprinted.prose(left.step()),
                    because: unprinted.prose(left.because()),
                })
                .collect(),
            ground_rules: self
                .ground_rules
                .iter()
                .map(|rules| unprinted.first_sentence(rules))
                .collect(),
            hook_handlers: self
                .hooks
                .iter()
                .map(|hooked| unprinted.prose(&hooked.name))
                .collect(),
            guards: self
                .guards
                .to_judge(&Ways::default())
                .map(|InForce { guard, way }| {
                    let answer = match way {
                        Way::Strict => guard.answer.to_string(),
                        Way::Softened => Answer::Warn.to_string(),
                        Way::Watching => way.to_string(),
                    };
                    unprinted.prose(&format!("{} ({answer})", guard.name))
                })
                .collect(),
            start_lines: self
                .start_lines
                .iter()
                .map(|line| unprinted.prose(&format!("{} (rank {})", line.name, line.rank)))
                .collect(),
            explains_failures: !self.explains_failures.is_empty(),
            tells_of_named_issues: self.tells_of_named_issues,
            searches_sessions: self.searches_sessions.is_some(),
            tells_of_lines: self.tells_of_lines.is_some(),
            fetches_the_branch_every: self.fetches_the_branch_every.map(Time::from),
            refuses_commits_left_unchecked: self.refuses_commits_left_unchecked,
            starts_without_a_draft: self.starts_without_a_draft,
            sends_messages: self.sends_messages_with.is_some(),
            holds_messages: self.quiet_hours.is_some(),
            reads_replies: self.reads_replies_with.is_some(),
            news_moved: self
                .news_tiers
                .iter()
                .map(|(news, to)| NewsMoved {
                    news: *news,
                    to: *to,
                })
                .collect(),
        }
    }
}

fn limit<T>(
    limit: &'static str,
    says: &'static str,
    chosen: &Chosen<T>,
    amount: impl Fn(&T) -> Amount,
) -> LimitShown {
    LimitShown {
        limit,
        says,
        value: amount(chosen),
        chosen_by: chosen.by(),
    }
}

fn part_chosen_by<T: PartialEq + ?Sized>(whole: ChosenBy, part: &T, wfs: &T) -> Option<ChosenBy> {
    match whole {
        ChosenBy::Factory if part == wfs => None,
        whole => Some(whole),
    }
}

pub(super) fn what_it_takes(lane: &lane::LaneKind) -> String {
    match (lane.issue_queue(), lane.unit_kinds()) {
        (Some(queue), _) => format!(
            "GitHub issues labelled {:?}, as units of kind {}",
            queue.label, queue.kind
        ),
        (None, Some(kinds)) => format!("queued units of kind {}", kinds.join(", ")),
        (None, None) if lane.work_is_listed() => String::from("queued units of every kind"),
        (None, None) => LANE_OF_ITS_OWN_TAKE.to_owned(),
    }
}

pub(super) fn plain_provider(provider: &str) -> String {
    provider
        .rsplit("::")
        .next()
        .unwrap_or(provider)
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests;
