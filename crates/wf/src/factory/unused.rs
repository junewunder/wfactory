use anyhow::Context;
use change_notes::calls::{CallNote, GIVES, SHORTEST_CALL, WORTH_IT_FOR, is_listed};
use serde::Serialize;

use super::extension::Extension;
use super::remote_branches::REMOTE_BRANCHES_FUNCTION;
use super::{Chosen, ChosenBy, Factory, OwnRun};
use crate::checks::short;
use crate::hook::{
    checked_line, hidden_by_a_pipe, job_ended, left_unchecked, made_by_hand, missing_tools,
    still_held,
};
use crate::output::Render;
use crate::update::Earlier;

const CANNOT_TELL: &str =
    "Listed for every factory: wf cannot tell from a running factory whether you make this call.";

const EXTENSIONS: &str = "This factory extends wf with these. Where wf has one by now, move to wf's and take the extension out. Where it does not and the extension has proved itself, offer it to wfactory.";

const NOTES: &[CallNote<'static>] = include!(concat!(env!("OUT_DIR"), "/call_notes.rs"));

#[derive(Debug, Serialize)]
pub(super) struct Unused {
    since: Option<String>,
    notes: Vec<Shown>,
    extensions: Vec<Extension>,
}

#[derive(Debug, Serialize)]
struct Shown {
    number: u32,
    method: String,
    gives: String,
    worth_it_for: String,
    shortest_call: String,
    cannot_tell: bool,
}

impl Render for Unused {
    fn human(&self) -> String {
        if self.extensions.is_empty() {
            return self.notes_in_words();
        }
        let listed = self
            .extensions
            .iter()
            .map(|extension| format!("- {}: wf lacks {}", extension.name, extension.wf_lacks))
            .collect::<Vec<_>>()
            .join("\n");
        format!("{}\n{EXTENSIONS}\n{listed}\n", self.notes_in_words())
    }
}

impl Unused {
    fn notes_in_words(&self) -> String {
        if self.notes.is_empty() {
            let added = self
                .since
                .as_deref()
                .map(|since| format!(" and was added after wf {}", short(since)))
                .unwrap_or_default();
            return format!("This factory makes every call on Factory that has a note{added}.");
        }
        self.notes
            .iter()
            .map(|note| {
                let cannot_tell = if note.cannot_tell {
                    format!("{CANNOT_TELL}\n")
                } else {
                    String::new()
                };
                format!(
                    "Factory::{}\n{GIVES} {}\n{WORTH_IT_FOR} {}\n{SHORTEST_CALL} {}\n{cannot_tell}",
                    note.method, note.gives, note.worth_it_for, note.shortest_call
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn by_factory<T>(setting: &Chosen<T>) -> bool {
    setting.by() == ChosenBy::Factory
}

impl Factory {
    pub(super) fn unused(&self, since: Option<&str>) -> anyhow::Result<Unused> {
        let earlier = since
            .map(|revision| {
                let manifest = self.install()?.manifest;
                let top = crate::logging::git_toplevel().context(
                    "unused --since reads where wf comes from in the manifest of the checkout it runs in, and this directory is not in one",
                )?;
                Earlier::wf(&top, &manifest, revision)
            })
            .transpose()?;
        Ok(self.unused_of(NOTES, earlier.as_ref()))
    }

    fn unused_of(&self, notes: &[CallNote<'_>], earlier: Option<&Earlier>) -> Unused {
        let had =
            |method: &str| earlier.is_some_and(|earlier| is_listed(method, &earlier.api_listing));
        Unused {
            since: earlier.map(|earlier| earlier.commit.clone()),
            extensions: self.extensions.clone(),
            notes: notes
                .iter()
                .rev()
                .filter(|note| !had(note.method))
                .map(|note| (note, self.makes_the_call(note.method)))
                .filter(|(_, makes)| *makes != Some(true))
                .map(|(note, makes)| Shown {
                    number: note.number,
                    method: note.method.to_owned(),
                    gives: note.gives.to_owned(),
                    worth_it_for: note.worth_it_for.to_owned(),
                    shortest_call: note.shortest_call.to_owned(),
                    cannot_tell: makes.is_none(),
                })
                .collect(),
        }
    }

    fn makes_the_call(&self, method: &str) -> Option<bool> {
        Some(match method {
            "checks_merge_method" => self.merge_method.is_some(),
            "check_by_eye" => !self.checks_by_eye.is_empty(),
            "checkout_job" => !self.checkout_jobs.is_empty(),
            "operator_check" => !self.owner_checks.is_empty(),
            "operator_job" => self
                .owner_jobs
                .iter()
                .any(|job| !self.checkout_jobs.contains(&job.name)),
            "operator_lease" => by_factory(&self.owner_lease),
            "personal" => !self.personal.is_empty(),
            "job_variables" => !self.job_variables.is_empty(),
            "dev_server" => !self.dev_servers.is_empty(),
            "lands_in_stacks_of" => by_factory(&self.lands_in_stacks_of),
            "installed_as" => self.installed_program().is_some(),
            "slot" => !self.slot_limits.is_empty(),
            "extends_wf" => !self.extensions.is_empty(),
            "left_to_ci" => !self.left_to_ci.is_empty(),
            "deciding_files" => self.deciding_files.is_some(),
            "builds_make_again" => self.builds_make_again.is_some(),
            "deletes_landed_remote_branches_every" => self
                .scheduled
                .iter()
                .any(|function| function.name == REMOTE_BRANCHES_FUNCTION),
            "drops_guard" => self.guards.drops_any(),
            "explains_failures" => !self.explains_failures.is_empty(),
            "fetches_the_branch_every" => by_factory(&self.fetches_the_branch_every),
            "giving_guides_with" => self.gives_guides.is_some(),
            "past_answers_search_sessions" => self.searches_sessions.is_some(),
            "why_tells_of_lines" => self.tells_of_lines.is_some(),
            "guard_pack" => self.guards.has_a_pack(),
            "holds_messages_in" => self.quiet_hours.is_some(),
            "job_outputs_at_most" => by_factory(&self.job_outputs_at_most),
            "keeps_its_build_current" => by_factory(&self.keeps_its_build_current),
            "keeps_the_choice_of_worker" => by_factory(&self.keeps_the_choice_of_worker),
            "max_session_time" => by_factory(&self.max_session_time),
            "max_sessions" => by_factory(&self.max_sessions),
            "max_tokens" => by_factory(&self.max_tokens),
            "on_hook_where" => self.hooks.iter().any(|hooked| {
                hooked.concerns.is_some()
                    && ![
                        missing_tools::NAME,
                        still_held::NAME,
                        left_unchecked::NAME,
                        hidden_by_a_pipe::NAME,
                        job_ended::NAME,
                        made_by_hand::NAME,
                    ]
                    .contains(&hooked.name.as_str())
            }),
            "commits_as_operator" => self.operator_sign_off.is_some(),
            "code_also_on" => !self.code_also_on.is_empty(),
            "pushes_to_fork" => self.fork.is_some(),
            "posts_questions_every" => self.posts_questions(),
            "questions_take_defaults_after" => by_factory(&self.questions_take_defaults_after),
            "reads_replies_with" => self.reads_replies_with.is_some(),
            "reads_wf_toml" => self.harness_file.is_some(),
            "starts_without_a_draft" => self.starts_without_a_draft,
            "takes_wishes" => self.takes_wishes.is_some(),
            "refuses_commits_left_unchecked" => self.refuses_commits_left_unchecked,
            "refuses_up_when" => !self.refuses_up_when.is_empty(),
            "softens_guard" => self.guards.softens_any(),
            "tells_a_session_of_a_failure_a_pipe_hid" => self
                .hooks
                .iter()
                .any(|hooked| hooked.name == hidden_by_a_pipe::NAME),
            "tells_a_session_what_it_still_holds" => self
                .hooks
                .iter()
                .any(|hooked| hooked.name == still_held::NAME),
            "tells_a_session_what_it_left_unchecked" => self
                .hooks
                .iter()
                .any(|hooked| hooked.name == left_unchecked::NAME),
            "tells_a_session_when_its_job_ended" => self
                .hooks
                .iter()
                .any(|hooked| hooked.name == job_ended::NAME),
            "tells_the_person_when_tools_are_missing" => self
                .hooks
                .iter()
                .any(|hooked| hooked.name == missing_tools::NAME),
            "updates_with" => self.updates_with.is_some(),
            "checks_run_again" => by_factory(&self.checks_run_again),
            "command" => !self.commands.is_empty(),
            "tool" => !self.tools.is_empty(),
            "job_target" => !self.job_targets.is_empty(),
            "command_with_subcommands" => self.commands.iter().any(|own| {
                matches!(
                    own.run,
                    OwnRun::Subcommands {
                        with_none: Some(_),
                        ..
                    }
                )
            }),
            "command_with_exit_code" => self
                .commands
                .iter()
                .any(|own| matches!(own.run, OwnRun::Exits { .. })),
            "guard" => self
                .guards
                .all()
                .iter()
                .any(|declared| !declared.is_of_a_pack()),
            "hook_limits" => by_factory(&self.hook_limits),
            "refuses_a_stop_at_most" => by_factory(&self.refuses_a_stop_at_most),
            "drops_hook" => !self.has_hook(made_by_hand::NAME),
            "program_with_lander" => !self.programs_with_lander.is_empty(),
            "prepare" => self.prepare.is_some(),
            "proves_new_tests" => self.proves_new_tests,
            "offers_reviews" => self.fresh_reviewer.is_some(),
            "sends_messages_with" => self.sends_messages_with.is_some(),
            "script_tools" => !self.script_sources().are_none(),
            "stack_lander_checks_reused_conflicts_with" => {
                self.stack_lander_checks_reused_with.is_some()
            }
            "stack_lander_keeps_at_most" => by_factory(&self.stack_lander_keeps),
            "stack_lander_quick_check" => self.stack_lander_quick_check.is_some(),
            "stack_lander_takes_passes_of" => !self.stack_lander_same_check.is_empty(),
            "stack_lander_waits_for_company" => by_factory(&self.stack_lander_waits_for_company),
            "start_line" => !self.start_lines.is_empty(),
            "test_files" => self.test_files.is_some(),
            "tells_of_named_issues" => self.tells_of_named_issues,
            "tells_the_person_what_was_checked" => self
                .hooks
                .iter()
                .any(|hooked| hooked.name == checked_line::NAME),
            "watches_guard" => self.guards.watches_any(),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;
    use crate::hook::{Answer, Handler};

    const TWO: [CallNote<'static>; 2] = [
        CallNote {
            number: 1,
            method: "max_sessions",
            gives: "A bound.",
            worth_it_for: "long nights.",
            shortest_call: ".max_sessions(3)",
        },
        CallNote {
            number: 2,
            method: "max_tokens",
            gives: "Another bound.",
            worth_it_for: "small budgets.",
            shortest_call: ".max_tokens(9, CachedInput::Counts)",
        },
    ];

    fn methods(unused: &Unused) -> Vec<&str> {
        let notes = unused.notes.iter();
        notes.map(|note| note.method.as_str()).collect()
    }

    #[test]
    fn a_factory_sees_the_notes_of_the_calls_it_does_not_make_newest_first() {
        let unused = Factory::new("f").unused_of(&TWO, None);
        assert_eq!(
            unused.human(),
            "Factory::max_tokens\nWhat it gives: Another bound.\nWorth it for: small budgets.\nShortest call: .max_tokens(9, CachedInput::Counts)\n\nFactory::max_sessions\nWhat it gives: A bound.\nWorth it for: long nights.\nShortest call: .max_sessions(3)\n"
        );
        let sets_it = Factory::new("f").max_sessions(3);
        assert_eq!(methods(&sets_it.unused_of(&TWO, None)), ["max_tokens"]);
        let sets_both = sets_it.max_tokens(9, lane::CachedInput::Counts);
        let unused = sets_both.unused_of(&TWO, None);
        assert!(unused.human().contains("makes every call"), "{unused:?}");
    }

    #[test]
    fn a_call_the_earlier_wf_had_is_left_out_and_one_that_listed_no_method_had_none() {
        let earlier = |listing: &str| Earlier {
            commit: String::from("aaaa"),
            api_listing: listing.to_owned(),
        };
        let f = Factory::new("f");
        let had_one = earlier("fn Factory::max_sessions(self, u32) -> Factory\n");
        assert_eq!(methods(&f.unused_of(&TWO, Some(&had_one))), ["max_tokens"]);
        let had_none = f.unused_of(&TWO, Some(&earlier("")));
        assert_eq!(methods(&had_none), ["max_tokens", "max_sessions"]);
    }

    type Makes = fn(Factory) -> Factory;

    const CALLS: &[(&str, Makes)] = &[
        ("checks_merge_method", |f| {
            f.checks_merge_method(lane::MergeMethod::Squash)
        }),
        ("check_by_eye", |f| f.check_by_eye(by_eye())),
        ("deletes_landed_remote_branches_every", |f| {
            f.deletes_landed_remote_branches_every(SignedDuration::from_hours(1))
        }),
        ("checkout_job", |f| {
            f.checkout_job(lane::Run::from(&check()))
        }),
        ("operator_check", |f| f.operator_check(check())),
        ("operator_job", |f| {
            f.operator_job(lane::Run::from(&check()))
        }),
        ("operator_lease", |f| {
            f.operator_lease(SignedDuration::from_mins(30))
        }),
        ("personal", |f| {
            f.personal(crate::Personal {
                name: "fold",
                default: true,
                help: "Fold the map.",
            })
        }),
        ("job_variables", |f| {
            f.job_variables(crate::JobVariables::of("fold").needs(["TOKEN"]))
        }),
        ("dev_server", |f| {
            f.dev_server(lane::DevServer::new("web", ["serve"], 1))
        }),
        ("lands_in_stacks_of", |f| f.lands_in_stacks_of(8)),
        ("installed_as", |f| f.installed_as("fold")),
        ("slot", |f| f.slot("kiln", 1)),
        ("extends_wf", |f| f.extends_wf("lamp", "a lamp", |f| f)),
        ("left_to_ci", |f| {
            f.left_to_ci(lane::LeftToCi::new("glow", "It needs a dark room.").unwrap())
        }),
        ("builds_make_again", |f| {
            f.builds_make_again(lane::MadeAgain::new(["fold"]).unwrap())
        }),
        ("deciding_files", |f| {
            f.deciding_files(lane::DecidingFiles::new(["fold/**"]).unwrap())
        }),
        ("script_tools", |f| f.script_tools("tools")),
        ("drops_guard", |f| f.drops_guard("no-fold")),
        ("explains_failures", |f| {
            f.explains_failures(|_, _| Ok(None))
        }),
        ("past_answers_search_sessions", |f| {
            f.past_answers_search_sessions(|_, _| Ok(Vec::new()))
        }),
        ("why_tells_of_lines", |f| {
            f.why_tells_of_lines(|_, _| Ok(()))
        }),
        ("fetches_the_branch_every", |f| {
            f.fetches_the_branch_every(SignedDuration::from_hours(1))
        }),
        ("giving_guides_with", |f| {
            f.giving_guides_with(Some(std::convert::identity))
        }),
        ("guard_pack", |f| {
            f.guard_pack(crate::guard::Pack {
                name: String::from("office"),
                guards: Vec::new(),
            })
        }),
        ("holds_messages_in", |f| f.holds_messages_in(|| None)),
        ("job_outputs_at_most", |f| f.job_outputs_at_most(1)),
        ("keeps_its_build_current", |f| {
            f.keeps_its_build_current(crate::KeepsCurrent {
                memory_needed: 1,
                time_limit: SignedDuration::from_hours(1),
            })
        }),
        ("keeps_the_choice_of_worker", |f| {
            f.keeps_the_choice_of_worker("ask")
        }),
        ("commits_as_operator", |f| f.commits_as_operator(false)),
        ("code_also_on", |f| f.code_also_on("origin")),
        ("pushes_to_fork", |f| f.pushes_to_fork("mine")),
        ("max_session_time", |f| {
            f.max_session_time(SignedDuration::from_hours(1))
        }),
        ("max_tokens", |f| f.max_tokens(1, lane::CachedInput::Counts)),
        ("on_hook_where", |f| {
            let handler = Handler::WithoutStore(|_, _| Ok(Answer::Nothing));
            f.on_hook_where("lamp", |_, _| false, handler)
        }),
        ("posts_questions_every", |f| {
            f.posts_questions_every(SignedDuration::from_mins(5))
        }),
        ("questions_take_defaults_after", |f| {
            f.questions_take_defaults_after(SignedDuration::from_hours(1))
        }),
        ("reads_replies_with", |f| {
            f.reads_replies_with(|_| Ok(tracker::Replies::default()))
        }),
        ("reads_wf_toml", Factory::reads_wf_toml),
        ("refuses_up_when", |f| f.refuses_up_when(|| None)),
        ("refuses_a_stop_at_most", |f| f.refuses_a_stop_at_most(3)),
        ("drops_hook", |f| f.drops_hook(made_by_hand::NAME)),
        ("softens_guard", |f| f.softens_guard("no-fold")),
        ("starts_without_a_draft", Factory::starts_without_a_draft),
        ("takes_wishes", |f| {
            f.takes_wishes(crate::Wishes {
                already_open: |_, _| Err(String::new()),
                file: |_, _| Err(String::new()),
            })
        }),
        ("watches_guard", |f| f.watches_guard("no-fold")),
        (
            "tells_a_session_of_a_failure_a_pipe_hid",
            Factory::tells_a_session_of_a_failure_a_pipe_hid,
        ),
        (
            "tells_a_session_what_it_still_holds",
            Factory::tells_a_session_what_it_still_holds,
        ),
        (
            "tells_a_session_what_it_left_unchecked",
            Factory::tells_a_session_what_it_left_unchecked,
        ),
        (
            "tells_a_session_when_its_job_ended",
            Factory::tells_a_session_when_its_job_ended,
        ),
        (
            "tells_the_person_when_tools_are_missing",
            Factory::tells_the_person_when_tools_are_missing,
        ),
        ("updates_with", |f| f.updates_with("mend")),
        ("checks_run_again", |f| f.checks_run_again(1)),
        ("command", |f| {
            f.command(clap::Command::new("lamp"), |_, _| Ok(()))
        }),
        ("tool", |f| f.tool(look_up())),
        ("job_target", |f| f.job_target(one_lamp())),
        ("command_with_exit_code", |f| {
            f.command_with_exit_code(clap::Command::new("lamp"), 75, |_, _| {
                Ok(std::process::ExitCode::SUCCESS)
            })
        }),
        ("command_with_subcommands", |f| {
            let answers =
                || crate::Handler::WithoutStore(|_, _| Ok(std::process::ExitCode::SUCCESS));
            let sub = (clap::Command::new("shade"), answers());
            f.command_with_subcommands(clap::Command::new("lamp"), 1, answers(), [sub])
        }),
        ("guard", |f| {
            f.guard(crate::guard::Guard {
                name: String::from("lamp"),
                stops: crate::guard::Pattern::Runs(Vec::new()),
                answer: crate::guard::Answer::Refuse,
                advice: crate::guard::Advice {
                    reason: String::new(),
                    instead: String::new(),
                },
                examples: crate::guard::Examples::default(),
                looks_again: None,
                follows_commands: None,
                after_the_call: None,
                at_git: None,
            })
        }),
        ("hook_limits", |f| {
            f.hook_limits(crate::hook::Limits::default())
        }),
        ("program_with_lander", |f| {
            f.program_with_lander("unit", |_, _| Ok(lane::Outcome::finished("done")))
        }),
        ("prepare", |f| f.prepare(|_| Ok(()))),
        ("proves_new_tests", Factory::proves_new_tests),
        ("test_files", |f| {
            f.test_files(proof::TestFiles::new(["fold/**"]).unwrap())
        }),
        ("offers_reviews", |f| {
            f.offers_reviews(crate::FreshReviewer::new("Look for lamps."))
        }),
        (
            "refuses_commits_left_unchecked",
            Factory::refuses_commits_left_unchecked,
        ),
        ("sends_messages_with", |f| f.sends_messages_with(|_| Ok(()))),
        ("stack_lander_checks_reused_conflicts_with", |f| {
            f.stack_lander_checks_reused_conflicts_with(check())
        }),
        ("stack_lander_keeps_at_most", |f| {
            f.stack_lander_keeps_at_most(1)
        }),
        ("stack_lander_quick_check", |f| {
            f.stack_lander_quick_check(check())
        }),
        ("stack_lander_takes_passes_of", |f| {
            f.stack_lander_takes_passes_of(check())
        }),
        ("stack_lander_waits_for_company", |f| {
            f.stack_lander_waits_for_company(SignedDuration::from_mins(10))
        }),
        ("start_line", |f| f.start_line(crate::start::BRANCH)),
        ("tells_of_named_issues", Factory::tells_of_named_issues),
        (
            "tells_the_person_what_was_checked",
            Factory::tells_the_person_what_was_checked,
        ),
    ];

    const HIDES_THE_BASIC_CALL_TOO: &[(&str, &str)] = &[
        ("command_with_exit_code", "command"),
        ("command_with_subcommands", "command"),
    ];

    fn look_up() -> crate::SessionTool {
        crate::SessionTool {
            name: String::from("look_up"),
            description: String::from("Look a lamp up"),
            input_schema: serde_json::json!({ "type": "object" }),
            call: crate::ToolFn::Anywhere(|_, _| Ok(String::new())),
        }
    }

    fn one_lamp() -> crate::JobTarget {
        crate::JobTarget {
            job: String::from("lamp"),
            description: String::from("one lamp"),
            args: |_, _| Ok(Vec::new()),
        }
    }

    fn by_eye() -> lane::CheckByEye {
        let look = lane::WhatToLookAt {
            do_this: String::from("Switch the lamp on."),
            should_see: String::from("It glows."),
        };
        lane::CheckByEye::new("glow", look, ["lamp/**"]).unwrap()
    }

    fn check() -> lane::RunCheck {
        lane::RunCheck {
            name: String::from("lamp"),
            command: vec![String::from("true")],
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: lane::MustRunTests::OnATarget,
        }
    }

    const LEAVES_NO_TRACE: &[&str] = &["has_hook", "rehearsed", "set_up"];

    #[test]
    fn a_call_that_leaves_no_trace_in_the_factory_is_listed_and_said_to_be_unknown() {
        let rehearsed = CallNote {
            number: 3,
            method: "rehearsed",
            gives: "A rehearsal.",
            worth_it_for: "programs.",
            shortest_call: ".rehearsed()",
        };
        let both = [TWO[0].clone(), rehearsed];
        let unused = Factory::new("f").unused_of(&both, None);
        let unknown: Vec<bool> = unused.notes.iter().map(|note| note.cannot_tell).collect();
        assert_eq!(unknown, [true, false]);
        let said = unused.human();
        assert!(
            said.contains(&format!("Shortest call: .rehearsed()\n{CANNOT_TELL}\n\n")),
            "{said}"
        );
        assert_eq!(said.matches(CANNOT_TELL).count(), 1, "{said}");
    }

    #[test]
    fn making_a_call_hides_its_note_and_no_other() {
        for note in NOTES {
            if LEAVES_NO_TRACE.contains(&note.method) {
                assert_eq!(Factory::new("f").makes_the_call(note.method), None);
                continue;
            }
            let method = note.method;
            let (_, make) = CALLS.iter().find(|(name, _)| *name == method).unwrap_or_else(|| {
                panic!(
                    "the note on {method} is shown to factories that make the call: give {method} an arm in Factory::makes_the_call and a line in CALLS, or name it in LEAVES_NO_TRACE if no Factory value can show the call, all in crates/wf/src/factory/unused.rs"
                )
            });
            let all_but_it: Vec<&str> = NOTES
                .iter()
                .rev()
                .map(|note| note.method)
                .filter(|other| {
                    *other != method && !HIDES_THE_BASIC_CALL_TOO.contains(&(method, *other))
                })
                .collect();
            let unused = make(Factory::new("f")).unused_of(NOTES, None);
            assert_eq!(methods(&unused), all_but_it, "{method}");
        }
    }

    #[test]
    fn an_extension_is_registered_and_listed_with_what_wf_lacks() {
        let factory = Factory::new("f").extends_wf("lamps", "a lamp for each lane", |factory| {
            factory.tool(look_up())
        });
        assert_eq!(factory.makes_the_call("tool"), Some(true));
        let said = crate::output::Render::human(&factory.unused_of(NOTES, None));
        assert!(
            said.ends_with("offer it to wfactory.\n- lamps: wf lacks a lamp for each lane\n"),
            "{said}"
        );
        let without = crate::output::Render::human(&Factory::new("f").unused_of(NOTES, None));
        assert!(!without.contains("extends wf with these"), "{without}");
    }

    #[test]
    #[should_panic(expected = "say what wf lacks")]
    fn an_extension_that_does_not_say_what_wf_lacks_is_refused() {
        let _ = Factory::new("f").extends_wf("lamps", " ", |factory| factory);
    }

    #[test]
    fn the_basic_ways_to_add_an_ability_are_shown_until_the_factory_or_a_helper_adds_it() {
        fn helper(factory: Factory) -> Factory {
            factory
                .command(clap::Command::new("lamp"), |_, _| Ok(()))
                .tool(look_up())
                .job_target(one_lamp())
        }
        let basic_shown = |factory: Factory| -> Vec<String> {
            let unused = factory.unused_of(NOTES, None);
            methods(&unused)
                .into_iter()
                .filter(|method| ["command", "tool", "job_target"].contains(method))
                .map(str::to_owned)
                .collect()
        };
        assert_eq!(
            basic_shown(Factory::new("f")),
            ["command", "tool", "job_target"]
        );
        assert!(basic_shown(helper(Factory::new("f"))).is_empty());
    }
}
