use std::collections::{BTreeMap, BTreeSet};

use jiff::SignedDuration;

use super::{Chosen, ChosenBy, Factory};
use crate::describe::{
    Amount, BuiltFrom, CheckShown, Description, FunctionShown, Functions, Group, JobShown,
    KindShown, Kinds, Landing, LaneShown, LimitShown, NewsMoved, OwnersSession, PROGRAMS_CHOOSE,
    ScopeShown, Setup, StackLanderShown, ToolShown, Tools, Unprinted, WorkerShown, first_sentence,
    wf_tools,
};
use crate::schedule::Runs;

const LANE_OF_ITS_OWN_TAKE: &str = "what its own function claims";

impl Factory {
    pub(super) fn describe(&self, only: Option<Group>) -> Description {
        let unprinted = Unprinted::new(self.env_not_to_print());
        let wants = |group: Group| only.is_none_or(|only| only == group);
        Description {
            factory: self.name.clone(),
            kinds: wants(Group::Kinds).then(|| self.kinds_shown()),
            checks: wants(Group::Checks).then(|| self.checks_shown(&unprinted)),
            jobs: wants(Group::Jobs).then(|| self.jobs_shown(&unprinted)),
            tools: wants(Group::Tools).then(|| self.tools_shown(&unprinted)),
            functions: wants(Group::Functions).then(|| self.functions_shown()),
            workers: wants(Group::Workers).then(|| self.workers_shown()),
            limits: wants(Group::Limits).then(|| self.limits_shown()),
            landing: wants(Group::Landing).then(|| self.landing_shown(&unprinted)),
            setup: wants(Group::Setup).then(|| self.setup_shown(&unprinted)),
            not_listed: only
                .is_none_or(Group::leaves_something_to_programs)
                .then_some(PROGRAMS_CHOOSE),
        }
    }

    fn env_not_to_print(&self) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .filter(|(name, _)| crate::up::is_secret(name))
            .collect();
        env.extend(self.passed_env());
        env
    }

    fn kinds_shown(&self) -> Kinds {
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
            .collect();
        let lanes_where = |takes: &dyn Fn(&lane::LaneKind) -> bool| -> Vec<String> {
            lanes
                .iter()
                .filter(|lane| takes(lane))
                .map(|lane| lane.name().to_owned())
                .collect()
        };
        Kinds {
            kinds: kinds
                .into_iter()
                .map(|kind| KindShown {
                    kind: kind.to_owned(),
                    has_program: programs.contains(kind),
                    lanes: lanes_where(&|lane| match lane.unit_kinds() {
                        Some(taken) => taken.iter().any(|taken| taken == kind),
                        None => lane.work_is_listed(),
                    }),
                    lanes_that_may_take_it: lanes_where(&|lane| {
                        lane.unit_kinds().is_none() && !lane.work_is_listed()
                    }),
                    expected_to_take: self.expects.get(kind).map(in_words),
                })
                .collect(),
            lanes: lanes
                .iter()
                .map(|lane| LaneShown {
                    lane: lane.name().to_owned(),
                    takes: what_it_takes(lane),
                    chosen_by: if self.kinds.is_empty() {
                        ChosenBy::Wf
                    } else {
                        ChosenBy::Factory
                    },
                })
                .collect(),
        }
    }

    fn checks_shown(&self, unprinted: &Unprinted) -> Vec<CheckShown> {
        let shown = |check: &lane::RunCheck, run_by: String| CheckShown {
            check: check.name.clone(),
            command: unprinted.command(&check.command),
            time_limit: in_words(&check.time_limit),
            run_by,
        };
        let owners = self
            .owner_checks
            .iter()
            .map(|check| shown(check, String::from("an owner's session")));
        let of_scopes = self.scopes.iter().flat_map(|scope| {
            scope
                .checks()
                .iter()
                .map(|check| shown(check, format!("a landing in scope {}", scope.name())))
        });
        let of_stacks = self
            .stack_lander
            .iter()
            .map(|(gate, _)| shown(gate, String::from("the stack lander")));
        owners.chain(of_scopes).chain(of_stacks).collect()
    }

    fn jobs_shown(&self, unprinted: &Unprinted) -> Vec<JobShown> {
        let target_of = |job: &str| {
            self.job_targets
                .iter()
                .find(|target| target.job == job)
                .map(|target| first_sentence(&unprinted.text(&target.description)))
        };
        let owners = self.owner_jobs.iter().map(|run| JobShown {
            job: run.name.clone(),
            command: Some(unprinted.command(&run.command)),
            time_limit: Some(in_words(&run.time_limit)),
            target: target_of(&run.name),
        });
        let only_in_programs = self
            .job_targets
            .iter()
            .filter(|target| !self.owner_jobs.iter().any(|run| run.name == target.job))
            .map(|target| JobShown {
                job: target.job.clone(),
                command: None,
                time_limit: None,
                target: target_of(&target.job),
            });
        owners.chain(only_in_programs).collect()
    }

    fn tools_shown(&self, unprinted: &Unprinted) -> Tools {
        let takes_units = self.programs.kinds().next().is_some();
        let served_to_lanes = *self.session_tools;
        let own = self.tools.iter().map(|tool| ToolShown {
            tool: tool.name.clone(),
            says: first_sentence(&unprinted.text(&tool.description)),
            chosen_by: ChosenBy::Factory,
            lanes_sessions: served_to_lanes,
            owners_sessions: takes_units || !tool.call.needs_a_unit(),
        });
        let of_wf = wf_tools(&OwnersSession {
            takes_units,
            has_checks: !self.owner_checks.is_empty(),
            has_jobs: !self.owner_jobs.is_empty(),
        })
        .into_iter()
        .map(|tool| ToolShown {
            tool: tool.name.to_owned(),
            says: tool.says.to_owned(),
            chosen_by: ChosenBy::Wf,
            lanes_sessions: served_to_lanes && tool.lanes_sessions,
            owners_sessions: tool.owners_sessions,
        });
        Tools {
            served_to_lanes,
            served_to_lanes_chosen_by: self.session_tools.by(),
            list: own.chain(of_wf).collect(),
        }
    }

    fn functions_shown(&self) -> Functions {
        Functions {
            functions: self
                .scheduled
                .iter()
                .map(|function| FunctionShown {
                    name: function.name.clone(),
                    every: in_words(&function.interval),
                    chosen_by: match function.run {
                        Runs::Own(_) => ChosenBy::Factory,
                        Runs::Probes(_) => ChosenBy::Wf,
                    },
                })
                .collect(),
            probes: self
                .all_probes()
                .iter()
                .map(|probe| FunctionShown {
                    name: probe.name.clone(),
                    every: in_words(&probe.every),
                    chosen_by: ChosenBy::Factory,
                })
                .collect(),
            runs_a_function_when_a_run_ends: self.on_down.is_some(),
        }
    }

    fn workers_shown(&self) -> Vec<WorkerShown> {
        let choice = lane::WorkerChoice::default();
        let shown = |name: Option<&String>, worker: &dyn lane::Worker, chosen_by| WorkerShown {
            worker: name.cloned(),
            provider: plain_provider(worker.provider()),
            model: worker.asked_model(&choice).map(str::to_owned),
            effort: worker.asked_effort().map(lane::Effort::name),
            permission_mode: worker
                .asked_permission_mode(&choice)
                .map(lane::PermissionMode::name),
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
        let time = |time: &SignedDuration| Amount::Time(in_words(time));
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
                "lease",
                "how long a lane's claim holds unless renewed",
                &self.lease,
                time,
            ),
            limit(
                "owner_lease",
                "how long the claim of an owner's session holds unless renewed",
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
                "holds_takes_while_paused",
                "whether an owner's session waits out that pause too before it takes a unit",
                &self.holds_takes_while_paused,
                |holds| Amount::Whether(*holds),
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
                "stack_lander_keeps_at_most",
                "ignored files the stack lander's tree keeps between gates",
                &self.stack_lander_keeps,
                bytes,
            ),
        ]
    }

    fn landing_shown(&self, unprinted: &Unprinted) -> Landing {
        Landing {
            remote: unprinted.text(&self.remote),
            branch: self.branch.clone(),
            branch_chosen_by: self.branch.by(),
            lander_chosen_by: self.lander.by(),
            names_each_units_scope: self.scope_of.is_some(),
            scopes: self
                .scopes
                .iter()
                .map(|scope| ScopeShown {
                    scope: scope.name().to_owned(),
                    may_change: scope.may_change().patterns().to_vec(),
                    checks: scope
                        .checks()
                        .iter()
                        .map(|check| check.name.clone())
                        .collect(),
                })
                .collect(),
            stack_lander: self
                .stack_lander
                .as_ref()
                .map(|(gate, status)| StackLanderShown {
                    gate: gate.name.clone(),
                    commit_status: status.clone(),
                }),
            stack_lander_resolvers: self
                .stack_lander_resolvers
                .iter()
                .map(|resolver| {
                    format!("{} for {}", resolver.name(), resolver.patterns().join(" "))
                })
                .collect(),
        }
    }

    fn setup_shown(&self, unprinted: &Unprinted) -> Setup {
        let env: BTreeSet<&String> = self.env.iter().map(|(name, _)| name).collect();
        Setup {
            built_from: self
                .built_from
                .as_ref()
                .map(|(manifest, binary)| BuiltFrom {
                    manifest: unprinted.text(manifest),
                    binary: binary.clone(),
                }),
            requires: self
                .requires
                .iter()
                .map(|command| unprinted.text(command))
                .collect(),
            needs_github_sign_in: self.needs_github_sign_in,
            gh: unprinted.text(&self.gh.program.to_string_lossy()),
            reads_github_words_from: match self.gh.words_from {
                lane::WordsFrom::SignedInAccount => String::from("the signed-in account"),
                lane::WordsFrom::SignedInAccountAnd(others) => {
                    format!("the signed-in account and {}", others.join(", "))
                }
                lane::WordsFrom::Everyone => String::from("everyone"),
                lane::WordsFrom::Nobody => String::from("nobody"),
            },
            gh_chosen_by: self.gh.by(),
            env: env.into_iter().cloned().collect(),
            prepares_work_trees: self.prepare.is_some(),
            ground_rules: self
                .ground_rules
                .iter()
                .map(|rules| first_sentence(&unprinted.text(rules)))
                .collect(),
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

fn in_words(time: &SignedDuration) -> String {
    format!("{time:#}")
}

fn what_it_takes(lane: &lane::LaneKind) -> String {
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

fn plain_provider(provider: &str) -> String {
    provider
        .rsplit("::")
        .next()
        .unwrap_or(provider)
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests;
