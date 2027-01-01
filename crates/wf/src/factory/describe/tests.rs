use std::cell::RefCell;
use std::collections::BTreeSet;

use jiff::SignedDuration;
use serde_json::{Value, json};

use super::Factory;
use crate::describe::Group;
use crate::guard::{self, Advice, Examples, Guard, Pattern};
use crate::hook::{Answer, Handler, Limits};
use crate::mcp::{Checkout, JobTarget, SessionTool, ToolFn};
use crate::output::Render;

type Sets = fn(Factory) -> Factory;

const EXAMPLES: &[(&str, Sets)] = &[
    ("name", |f| Factory {
        name: String::from("other"),
        ..f
    }),
    ("programs", |f| f.program("fold", works_nothing)),
    ("programs_with_lander", |f| {
        f.program_with_lander("fold", works_nothing)
    }),
    ("named_workers", |f| {
        f.named_worker("second", lane::Codex::new("m"))
    }),
    ("worker", |f| f.worker(lane::Codex::new("m"))),
    ("remote", |f| f.remote("upstream", "main")),
    ("branch", |f| f.remote("origin", "trunk")),
    ("operator_sign_off", |f| f.commits_as_operator(true)),
    ("code_also_on", |f| f.code_also_on("shelf")),
    ("fork", |f| f.pushes_to_fork("mine")),
    ("max_attempts", |f| f.max_attempts(71)),
    ("max_sessions", |f| f.max_sessions(72)),
    ("max_tokens", |f| {
        f.max_tokens(90, lane::CachedInput::LeftOut)
    }),
    ("max_session_time", |f| {
        f.max_session_time(SignedDuration::from_secs(91))
    }),
    ("max_refusals", |f| f.max_refusals(73)),
    ("checks_run_again", |f| f.checks_run_again(74)),
    ("queue_cap", |f| f.queue_cap(75)),
    ("questions_take_defaults_after", |f| {
        f.questions_take_defaults_after(SignedDuration::from_secs(90))
    }),
    ("lease", |f| f.lease(SignedDuration::from_secs(76))),
    ("owner_lease", |f| {
        f.operator_lease(SignedDuration::from_secs(77))
    }),
    ("lander", |f| f.lander(lane::serial)),
    ("session_tools", |f| f.session_tools(false)),
    ("tools", |f| f.tool(tool("fold_map", "Fold a map."))),
    ("script_folders", |f| f.script_tools("no-such-folder")),
    ("explains_failures", |f| {
        f.explains_failures(|_, _| Ok(None))
    }),
    ("searches_sessions", |f| {
        f.past_answers_search_sessions(|_, _| Ok(Vec::new()))
    }),
    ("tells_of_lines", |f| f.why_tells_of_lines(|_, _| Ok(()))),
    ("ground_rules", |f| f.ground_rules("Fold by hand.")),
    ("hooks", |f| f.on_hook("greets", greets())),
    ("guards", |f| f.guard(guard("no-fold"))),
    ("refuses_a_stop_at_most", |f| f.refuses_a_stop_at_most(3)),
    ("hook_limits", |f| {
        f.hook_limits(Limits {
            stops: SignedDuration::from_secs(88),
            ..Limits::default()
        })
    }),
    ("start_lines", |f| f.start_line(crate::start::BRANCH)),
    ("start_text_bytes", |f| f.start_text_bytes(88)),
    ("tells_of_named_issues", Factory::tells_of_named_issues),
    ("fetches_the_branch_every", |f| {
        f.fetches_the_branch_every(SignedDuration::from_secs(92))
    }),
    ("owner_jobs", |f| {
        f.operator_job(lane::Run::from(&check("fold")))
    }),
    ("checkout_jobs", |f| {
        f.checkout_job(lane::Run::from(&check("fold")))
    }),
    ("dev_servers", |f| {
        f.dev_server(lane::DevServer::new("fold", ["fold"], 1 << 30).port("FOLD_PORT", 4000..=4099))
    }),
    ("owner_checks", |f| f.operator_check(check("folded"))),
    ("builds_make_again", |f| {
        f.builds_make_again(lane::MadeAgain::new(["fold"]).unwrap())
    }),
    ("deciding_files", |f| {
        f.deciding_files(lane::DecidingFiles::new(["fold/**"]).unwrap())
    }),
    ("checks_by_eye", |f| f.check_by_eye(by_eye("unfolded"))),
    ("slot_limits", |f| f.slot("kiln", 2)),
    ("extensions", |f| {
        f.extends_wf("lanterns", "a light for each lane", |f| f)
    }),
    ("left_to_ci", |f| {
        f.left_to_ci(lane::LeftToCi::new("fold it", "It needs a press.").unwrap())
    }),
    ("proves_new_tests", Factory::proves_new_tests),
    ("test_files", |f| {
        f.test_files(proof::TestFiles::new(["fold/**"]).unwrap())
    }),
    ("fresh_reviewer", |f| {
        f.offers_reviews(crate::FreshReviewer::new("Look for folds."))
    }),
    (
        "refuses_commits_left_unchecked",
        Factory::refuses_commits_left_unchecked,
    ),
    ("starts_without_a_draft", Factory::starts_without_a_draft),
    ("commands", |f| {
        f.command(own_command("fold", "Fold a map."), never_runs)
    }),
    ("job_targets", |f| f.job_target(target("fold"))),
    ("job_variables", |f| {
        f.operator_job(lane::Run::from(&check("fold")))
            .job_variables(crate::JobVariables::of("fold").needs(["FOLD_TOKEN"]))
    }),
    ("env", |f| f.env("FOLD_MODE", "tight")),
    ("prepare", |f| f.prepare(|_| Ok(()))),
    ("memory_reserve", |f| f.memory_reserve(78 << 30)),
    ("lands_in_stacks_of", |f| f.lands_in_stacks_of(76)),
    ("poll", |f| {
        f.looks_at_jobs_every(SignedDuration::from_secs(79))
    }),
    ("idle", |f| {
        f.looks_for_work_every(SignedDuration::from_secs(80))
    }),
    ("scheduled", |f| {
        f.every("sweep", SignedDuration::from_secs(81), |_| Ok(()))
    }),
    ("probes", |f| {
        f.probe("tide", SignedDuration::from_secs(82), said_nothing)
    }),
    ("expects", |f| {
        f.expects("fold", SignedDuration::from_secs(83))
    }),
    ("on_down", |f| f.on_down(|_| Ok(()))),
    ("pause_below", |f| f.pause_below(84)),
    ("keeps_the_choice_of_worker", |f| {
        f.keeps_the_choice_of_worker("ask the folder")
    }),
    ("holds_takes_while_paused", |f| {
        f.holds_takes_while_paused(true)
    }),
    ("takes_wishes", |f| {
        f.takes_wishes(crate::Wishes {
            already_open: |_, _| Err(String::from("nothing")),
            file: |_, _| Err(String::from("nothing")),
        })
    }),
    ("kinds", |f| f.queued_lane("folds", &["fold"])),
    ("gh", |f| {
        f.gh(lane::Gh {
            words_from: lane::WordsFrom::Nobody,
            ..lane::Gh::on(crate::SystemClock)
        })
    }),
    ("merge_method", |f| {
        f.checks_merge_method(lane::MergeMethod::Rebase)
    }),
    ("pull_requests_every", |f| Factory {
        pull_requests_every: Some(SignedDuration::from_secs(85)),
        ..f
    }),
    ("news_tiers", |f| {
        f.news_tier(tracker::NewsKind::Landed, tracker::Tier::Wake)
    }),
    ("sends_messages_with", |f| f.sends_messages_with(|_| Ok(()))),
    ("quiet_hours", |f| f.holds_messages_in(|| None)),
    ("reads_replies_with", |f| {
        f.reads_replies_with(|_| Ok(tracker::Replies::default()))
    }),
    ("builds_kept_unused", |f| {
        f.builds_kept_unused(SignedDuration::from_secs(86))
    }),
    ("job_outputs_whole_for", |f| {
        f.job_outputs_whole_for(SignedDuration::from_secs(88))
    }),
    ("job_outputs_at_most", |f| f.job_outputs_at_most(89 << 30)),
    ("scopes", |f| {
        f.scope(
            lane::Scope::shared(["src/**"])
                .unwrap()
                .check(check("shared")),
        )
    }),
    ("scope_of", |f| {
        f.scope_of(|_| String::from(lane::SHARED_SCOPE))
    }),
    ("built", |f| f.built_from("fold/Cargo.toml", "fold")),
    ("keeps_its_build_current", |f| {
        f.keeps_its_build_current(crate::own_build::KeepsCurrent {
            memory_needed: 92 << 30,
            time_limit: SignedDuration::from_mins(93),
        })
    }),
    ("requires", |f| f.requires("folder")),
    ("needs_github_sign_in", Factory::needs_github_sign_in),
    ("stack_lander", |f| f.stack_lander(check("stacked"), "gate")),
    ("stack_lander_quick_check", |f| {
        f.stack_lander_quick_check(check("quick"))
    }),
    ("stack_lander_named_tests", |f| {
        let failed = lane::FailureNames::new("^failed: (.+)$").unwrap();
        f.stack_lander_sorts_by_tests(failed, check("tests"))
    }),
    ("stack_lander_same_check", |f| {
        f.stack_lander_takes_passes_of(check("unit"))
    }),
    ("stack_lander_toolchain", |f| {
        f.stack_lander_toolchain(&["compiler", "--version"])
    }),
    ("stack_lander_keeps", |f| {
        f.stack_lander_keeps_at_most(87 << 30)
    }),
    ("stack_lander_waits_for_company", |f| {
        f.stack_lander_waits_for_company(SignedDuration::from_mins(94))
    }),
    ("stack_lander_resolvers", |f| {
        f.stack_lander_resolves_with(vec![
            lane::Resolver::new("list", ["list.txt"], |_, _| Ok(())).unwrap(),
        ])
    }),
    ("stack_lander_settles_with", |f| {
        f.stack_lander_settles_conflicts_with(check("settles"))
    }),
    ("stack_lander_checks_reused_with", |f| {
        f.stack_lander_checks_reused_conflicts_with(check("reused"))
    }),
    ("undoes_with", |f| f.undoes_with("unfold")),
    ("updates_with", |f| f.updates_with("mend")),
];

const NOT_SHOWN: &[(&str, &str)] = &[
    (
        "personal",
        "settings personal lists every declaration with its value and source",
    ),
    (
        "session_token_command",
        "the operator names it in a private file on this machine and describe never prints the command",
    ),
    (
        "planned_env",
        "main reads it from the timer of a planned command, never from the factory's code",
    ),
    (
        "runs_ended_with_the_session",
        "it holds what a session has running, and nothing the factory's code declares",
    ),
    (
        "scoped",
        "main makes it from scopes and scope_of, which are shown",
    ),
    (
        "refuses_up_when",
        "up prints why it refuses, and a function has nothing to list before that",
    ),
    (
        "names_within",
        "job room shows the names it gives where such a factory's job runs",
    ),
    (
        "places",
        "verify and the refusal of a name given twice say where the factory declares it",
    ),
    (
        "harness_file",
        "the checks, jobs, tools and guards read from it are listed with the factory's own, and without it describe ends with what is wrong with the file",
    ),
    (
        "private_file",
        "its checks, jobs, tools and guards are listed with the factory's own, and status says which they are",
    ),
    (
        "gives_guides",
        "the plain wf program sets it for guides = true in a wf.toml, and the guides it gives are listed as hooks and commands",
    ),
    (
        "from_files",
        "status says what is wrong with the guards of a wf.toml, and those in force are listed with the factory's own",
    ),
];

fn works_nothing(_: &mut lane::Cx<'_>, _: &tracker::Unit) -> Result<lane::Outcome, lane::Stop> {
    Ok(lane::Outcome::Cant { why: String::new() })
}

fn said_nothing(_: &str) -> Result<tracker::Probing, String> {
    Err(String::from("nothing"))
}

fn greets() -> Handler {
    Handler::WithoutStore(|_, _| Ok(Answer::Nothing))
}

fn guard(name: &str) -> Guard {
    Guard {
        name: name.to_owned(),
        stops: Pattern::Runs(Vec::new()),
        answer: guard::Answer::Refuse,
        advice: Advice {
            reason: String::from("Folding is for hands."),
            instead: String::from("Fold by hand."),
        },
        examples: Examples::default(),
        looks_again: None,
        follows_commands: None,
        after_the_call: None,
        at_git: None,
    }
}

fn by_eye(name: &str) -> lane::CheckByEye {
    let look = lane::WhatToLookAt {
        do_this: String::from("Unfold the map."),
        should_see: String::from("No crease shows."),
    };
    lane::CheckByEye::new(name, look, ["maps/**"]).unwrap()
}

thread_local! {
    static CHECKS_MADE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn check(name: &str) -> lane::RunCheck {
    CHECKS_MADE.with_borrow_mut(|made| made.push(name.to_owned()));
    lane::RunCheck {
        name: name.to_owned(),
        command: vec![format!("run-{name}")],
        time_limit: SignedDuration::from_mins(7),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: lane::MustRunTests::OnATarget,
    }
}

fn tool(name: &str, description: &str) -> SessionTool {
    fn answers(_: &Checkout<'_>, _: &Value) -> Result<String, String> {
        Ok(String::new())
    }
    SessionTool {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: json!({ "type": "object" }),
        call: ToolFn::Anywhere(answers),
    }
}

fn own_command(name: &'static str, about: &'static str) -> clap::Command {
    clap::Command::new(name).about(about)
}

fn never_runs(_: &clap::ArgMatches, _: &mut crate::Hand<'_>) -> anyhow::Result<()> {
    panic!("describe ran the handler of a command")
}

fn target(job: &str) -> JobTarget {
    JobTarget {
        job: job.to_owned(),
        description: String::from("a map. Any map does."),
        args: |_, _| Ok(Vec::new()),
    }
}

fn fields_of_factory() -> BTreeSet<String> {
    let source = syn::parse_file(include_str!("../../factory.rs")).unwrap();
    source
        .items
        .into_iter()
        .find_map(|item| match item {
            syn::Item::Struct(found) if found.ident == "Factory" => Some(found.fields),
            _ => None,
        })
        .unwrap()
        .into_iter()
        .map(|field| field.ident.unwrap().to_string())
        .collect()
}

fn json_of(factory: &Factory) -> Value {
    serde_json::to_value(factory.describe(None)).unwrap()
}

fn human_of(factory: &Factory) -> String {
    factory.describe(None).human()
}

#[test]
fn the_old_calls_warn_and_declare_the_same_factory() {
    use crate::cli::FactoryCli;
    use clap::CommandFactory;

    let job = || crate::Run::from(&check("press"));
    let ttl = SignedDuration::from_mins(12);
    #[expect(deprecated, reason = "the old check type must point to OperatorCheck")]
    let old_check = crate::OwnerCheck::from(check("fold"));
    #[expect(deprecated, reason = "the old job call must point to operator_job")]
    let old = Factory::new("paper").owner_job(job());
    #[expect(deprecated, reason = "the old check call must point to operator_check")]
    let old = old.owner_check(old_check);
    #[expect(deprecated, reason = "the old lease call must point to operator_lease")]
    let old = old.owner_lease(ttl);
    #[expect(
        deprecated,
        reason = "old factories can import the news variant directly"
    )]
    use crate::NewsKind::AllWaitOnTheOwner;
    #[expect(
        deprecated,
        reason = "the old news kind must point to AllWaitOnTheOperator"
    )]
    let old = old.news_tier(AllWaitOnTheOwner, crate::Tier::Summary);
    let new = Factory::new("paper")
        .operator_job(job())
        .operator_check(crate::OperatorCheck::from(check("fold")))
        .operator_lease(ttl)
        .news_tier(crate::NewsKind::AllWaitOnTheOperator, crate::Tier::Summary);
    assert_eq!(json_of(&old), json_of(&new));
    let help = |factory: &Factory| {
        let help = factory
            .asked(
                FactoryCli::command(),
                FactoryCli::command,
                ["paper".into(), "--help".into()],
            )
            .unwrap_err();
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
        help.to_string()
    };
    assert_eq!(help(&old), help(&new));
    let dir = tempfile::tempdir().unwrap();
    let hand = new.hand(dir.path(), &crate::now, crate::output::Output::of(false));
    #[expect(deprecated, reason = "the old accessor must point to operator_jobs")]
    let jobs = hand.owner_jobs();
    #[expect(deprecated, reason = "the old accessor must point to operator_checks")]
    let checks = hand.owner_checks();
    assert_eq!(jobs, hand.operator_jobs());
    assert_eq!(checks, hand.operator_checks());
}

#[test]
fn operator_news_keeps_its_name_in_settings_messages_and_json() {
    use crate::{NewsKind, QuietHours};

    let kind = NewsKind::AllWaitOnTheOperator;
    let stored = "all_wait_on_the_owner";
    assert_eq!(kind.name(), stored);
    assert_eq!(kind.to_string(), stored);
    assert_eq!(json!(kind), stored);
    assert_eq!(NewsKind::named(stored), Some(kind));
    let mut quiet = QuietHours::new("22:00-07:00".parse().unwrap());
    quiet.ring_anyway.insert(kind);
    assert!(
        quiet
            .ring_anyway
            .contains(&NewsKind::named(stored).unwrap())
    );
}

#[test]
fn the_old_wait_methods_and_cause_warn_and_mean_the_same_thing() {
    use crate::{Cause, On, QuestionRef, Standing, Stands};

    let thing = Standing {
        on: On::Question(QuestionRef::Name("paper".into())),
        title: "Which size?".into(),
        stands: Stands::Going { now: "open".into() },
    };
    #[expect(deprecated, reason = "On must point to waits_on_the_operator")]
    let on = thing.on.waits_on_the_owner();
    #[expect(deprecated, reason = "Standing must point to waits_on_the_operator")]
    let waits = thing.waits_on_the_owner();
    #[expect(deprecated, reason = "Standing must point to for_the_operator")]
    let message = thing.for_the_owner();
    assert!(on && waits);
    assert_eq!(on, thing.on.waits_on_the_operator());
    assert_eq!(waits, thing.waits_on_the_operator());
    assert_eq!(message, thing.for_the_operator());
    #[expect(deprecated, reason = "old factories can import the cause directly")]
    use crate::Cause::NeedsOwner;
    #[expect(deprecated, reason = "the old cause must point to NeedsOperator")]
    let old = NeedsOwner;
    assert_eq!(old, Cause::NeedsOperator);
    assert_eq!(json!(Cause::NeedsOperator), "needs_owner");
    assert_eq!(
        serde_json::from_value::<Cause>(json!("needs_owner")).unwrap(),
        Cause::NeedsOperator
    );
}

#[test]
fn operator_checks_keep_the_same_result_and_json_field() {
    #[expect(
        deprecated,
        reason = "the old result must point to LatestOperatorCheck"
    )]
    let old: Vec<crate::LatestOwnerCheck> = Vec::new();
    let latest: Vec<crate::LatestOperatorCheck> = old;
    let at = crate::ChecksAt {
        asked: "HEAD".into(),
        commit: "abc".into(),
        checks: Vec::new(),
        stack_gates: Vec::new(),
        owner_checks: latest,
    };
    assert_eq!(json!(at)["owner_checks"], json!([]));
}

#[test]
fn the_project_merges_under_the_same_name_in_old_and_new_records() {
    use crate::Merges;
    #[expect(deprecated, reason = "old factories can import the variant directly")]
    use crate::Merges::Owner;
    #[expect(deprecated, reason = "the old merge policy must point to Project")]
    let old = Owner;
    assert_eq!(old, Merges::Project);
    assert_eq!(
        serde_json::from_value::<Merges>(json!("owner")).unwrap(),
        Merges::Project
    );
    assert_eq!(json!(Merges::Project), "owner");
}

#[test]
fn every_setting_of_a_factory_changes_what_describe_says_or_is_listed_with_a_reason() {
    let fields = fields_of_factory();
    let answered: BTreeSet<String> = EXAMPLES
        .iter()
        .map(|(field, _)| *field)
        .chain(NOT_SHOWN.iter().map(|(field, _)| *field))
        .map(str::to_owned)
        .collect();
    let unanswered: Vec<_> = fields.difference(&answered).collect();
    assert!(
        unanswered.is_empty(),
        "Factory has {unanswered:?}, which describe is not known to show: show each in factory/describe.rs and add to EXAMPLES a call that sets it, or add it to NOT_SHOWN with the reason"
    );
    let gone: Vec<_> = answered.difference(&fields).collect();
    assert!(
        gone.is_empty(),
        "Factory no longer has {gone:?}: take each out of EXAMPLES or NOT_SHOWN"
    );
    assert_eq!(answered.len(), EXAMPLES.len() + NOT_SHOWN.len());

    let plain = Factory::new("f");
    let (json, human) = (json_of(&plain), human_of(&plain));
    for (field, sets) in EXAMPLES {
        let set = sets(Factory::new("f"));
        assert_ne!(json_of(&set), json, "describe --json does not show {field}");
        if *field != "name" {
            assert_ne!(human_of(&set), human, "describe does not show {field}");
        }
    }
}

#[test]
fn each_check_and_job_a_factory_can_declare_is_left_out_of_the_heavy_commands() {
    let mut declared_by = BTreeSet::new();
    for (field, sets) in EXAMPLES {
        CHECKS_MADE.take();
        let offered = sets(Factory::new("f")).offers_as_a_job_or_check();
        for name in CHECKS_MADE.take() {
            assert!(
                offered.leaves_out(&name, &format!("run-{name} | tail")),
                "report heavy-commands lists the command of {field} as if it were not declared: add {field} to offers_as_a_job_or_check"
            );
            declared_by.insert(*field);
        }
    }
    assert!(
        declared_by.contains("stack_lander_checks_reused_with"),
        "{declared_by:?}"
    );
}

#[test]
fn a_limit_is_wfs_until_the_factory_sets_it_even_to_the_same_value() {
    let limits = |factory: &Factory| json_of(factory)["limits"].as_array().unwrap().clone();
    let chosen_by = |limits: &[Value], name: &str| {
        let limit = limits.iter().find(|limit| limit["limit"] == name).unwrap();
        (limit["value"].clone(), limit["chosen_by"].clone())
    };
    let plain = limits(&Factory::new("f"));
    assert!(
        plain.iter().all(|limit| limit["chosen_by"] == "wf"),
        "{plain:?}"
    );
    let default = tracker::DEFAULT_MAX_ATTEMPTS;
    let set = limits(&Factory::new("f").max_attempts(default));
    assert_eq!(
        chosen_by(&plain, "max_attempts"),
        (json!(default), json!("wf"))
    );
    assert_eq!(
        chosen_by(&set, "max_attempts"),
        (json!(default), json!("factory"))
    );
    assert_eq!(chosen_by(&set, "max_refusals").1, "wf");
}

#[test]
fn defaults_say_in_words_that_they_are_wfs() {
    let line_with = |factory: &Factory, start: &str| {
        let human = human_of(factory);
        human
            .lines()
            .find(|line| line.trim_start().starts_with(start))
            .unwrap_or_else(|| panic!("no line starts with {start}:\n{human}"))
            .to_owned()
    };
    let plain = Factory::new("f");
    let set = Factory::new("f")
        .worker(lane::ClaudeCode::new("opus").permission_mode(lane::PermissionMode::default()))
        .remote("origin", "main")
        .lander(lane::serial)
        .queued_lane("queue", &["fold"])
        .session_tools(true)
        .gh(lane::Gh {
            program: "other-gh".into(),
            words_from: lane::WordsFrom::Nobody,
            ..lane::Gh::on(crate::SystemClock)
        })
        .queue_cap(10);
    for start in [
        "unless a step names one",
        "branch",
        "lander",
        "queue ",
        "queue_cap",
        "Lanes' sessions get tools",
        "GitHub",
    ] {
        let default = line_with(&plain, start);
        assert!(default.contains("wf's default"), "{default}");
        let own = line_with(&set, start);
        assert!(!own.contains("wf's default"), "{own}");
    }
}

#[test]
fn a_part_the_factory_left_alone_is_wfs_though_the_factory_gave_the_rest() {
    let factory = Factory::new("f")
        .worker(lane::ClaudeCode::new("haiku"))
        .named_worker("second", lane::Codex::new("m"))
        .named_worker(
            "third",
            lane::ClaudeCode::new("m").permission_mode(lane::PermissionMode::default()),
        )
        .gh(lane::Gh {
            words_from: lane::WordsFrom::Nobody,
            ..lane::Gh::on(crate::SystemClock)
        });
    let said = json_of(&factory);
    let workers: Vec<_> = said["workers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|worker| {
            assert_eq!(worker["permission_mode"], "accept_edits");
            (
                worker["chosen_by"].as_str().unwrap(),
                worker["permission_mode_chosen_by"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        workers,
        [("factory", "wf"), ("factory", "wf"), ("factory", "factory")]
    );
    let setup = &said["setup"];
    assert_eq!(setup["gh_chosen_by"], Value::Null);
    assert_eq!(setup["reads_github_words_from_chosen_by"], "factory");
    let human = human_of(&factory);
    for line in [
        "model haiku, permission mode accept_edits (wf's default)",
        "runs gh (the same as wf's default), reads words from nobody\n",
    ] {
        assert!(human.contains(line), "{line} not in {human}");
    }
    let plain = human_of(&Factory::new("f"));
    let both = "model opus (wf's default), permission mode accept_edits (wf's default)";
    assert!(plain.contains(both), "{plain}");
}

#[test]
fn a_text_that_describe_shows_has_a_type_that_only_unprinted_makes() {
    let never_from_a_setting = [
        "limit",
        "name",
        "not_listed",
        "says",
        "sets_without_showing",
    ];
    let raw: Vec<&str> = include_str!("../../describe.rs")
        .lines()
        .filter(|line| line.starts_with("    pub ") && !line.contains(" fn "))
        .filter(|line| {
            let field = line.trim_start().trim_start_matches("pub ");
            let (name, kind) = field.split_once(':').unwrap_or((field, ""));
            kind.contains("String")
                || (kind.contains("&'static str") && !never_from_a_setting.contains(&name))
        })
        .collect();
    assert!(
        raw.is_empty(),
        "{raw:?} could print a value of the environment or the path of a secret file: make each a Printable, from a method of Unprinted, or add a &'static str that no setting chooses to never_from_a_setting"
    );
}

#[test]
fn a_workers_effort_and_permission_mode_name_the_variable_that_holds_the_same_word() {
    let worker = |factory: Factory| {
        factory.worker(
            lane::ClaudeCode::new("m")
                .effort(lane::Effort::High)
                .permission_mode(lane::PermissionMode::AcceptEdits),
        )
    };
    let declared = worker(
        Factory::new("f")
            .env("CLAUDE_EFFORT", lane::Effort::High.name())
            .env("CLAUDE_MODE", lane::PermissionMode::AcceptEdits.name()),
    );
    let said = &json_of(&declared)["workers"][0];
    assert_eq!(said["effort"], "$CLAUDE_EFFORT");
    assert_eq!(said["permission_mode"], "$CLAUDE_MODE");
    let human = human_of(&declared);
    let named = "effort $CLAUDE_EFFORT, permission mode $CLAUDE_MODE\n";
    assert!(human.contains(named), "{human}");
    let human = human_of(&worker(Factory::new("f")));
    let fixed = "effort high, permission mode accept_edits\n";
    assert!(human.contains(fixed), "{human}");
}

#[test]
fn only_the_program_now_registered_for_a_kind_says_if_it_hands_work_to_the_lander() {
    let factory = Factory::new("f").program_with_lander("fold", works_nothing);
    let hands_off = |factory: &Factory, expected: bool| {
        assert_eq!(
            json_of(factory)["kinds"][0]["hands_off_to_lander"],
            expected
        );
        assert_eq!(
            human_of(factory).contains("hands work to the lander"),
            expected
        );
    };
    hands_off(&factory, true);
    hands_off(&factory.program("fold", works_nothing), false);
}

#[test]
fn what_a_factory_declares_is_said_with_its_command_limit_interval_and_first_sentence() {
    let factory = Factory::new("f")
        .program("fold", works_nothing)
        .program("alone", works_nothing)
        .queued_lane("folds", &["fold", "unprogrammed"])
        .lane("outside", |_| Ok(lane::Took::Nothing(tracker::Wait::Empty)))
        .operator_check(check("folded"))
        .operator_job(lane::Run::from(&check("press")))
        .checkout_job(lane::Run::from(&check("load")))
        .job_variables(
            crate::JobVariables::of("press")
                .needs(["TOKEN"])
                .takes(["DISPLAY"]),
        )
        .job_target(target("press"))
        .job_target(target("only_in_a_program"))
        .tool(tool("fold_map", "Fold a map. Use it often."))
        .every("sweep", SignedDuration::from_mins(5), |_| Ok(()));
    let said = json_of(&factory);
    let kinds = said["kinds"].as_array().unwrap();
    assert_eq!(
        kinds
            .iter()
            .map(|kind| (
                kind["kind"].as_str().unwrap(),
                kind["has_program"] == true,
                kind["lanes"].clone()
            ))
            .collect::<Vec<_>>(),
        [
            ("alone", true, json!([])),
            ("fold", true, json!(["folds"])),
            ("unprogrammed", false, json!(["folds"])),
        ]
    );
    assert_eq!(kinds[0]["lanes_that_may_take_it"], json!(["outside"]));
    assert_eq!(
        said["checks"],
        json!([{
            "check": "folded",
            "command": "run-folded",
            "time_limit": "7m",
            "do_this": null,
            "should_see": null,
            "run_by": "a session someone opened",
            "covers": null,
            "for_each_package": false,
            "only_when_ready": null,
            "pass_holds_by_its_packages_files": false,
            "on_a_copy": false,
            "target": null,
            "new_tests_target": null,
            "fix": null,
        }])
    );
    assert_eq!(
        said["jobs"],
        json!([
            {"job": "press", "command": "run-press", "time_limit": "7m", "target": "a map.", "belongs_to_the_checkout": false, "needs_variables": ["TOKEN"], "takes_variables": ["DISPLAY"]},
            {"job": "load", "command": "run-load", "time_limit": "7m", "target": null, "belongs_to_the_checkout": true, "needs_variables": [], "takes_variables": []},
            {"job": "only_in_a_program", "command": null, "time_limit": null, "target": "a map.", "belongs_to_the_checkout": false, "needs_variables": [], "takes_variables": []},
        ])
    );
    assert_eq!(said["tools"]["list"][0]["says"], "Fold a map.");
    assert_eq!(
        said["functions"],
        json!([{"name": "sweep", "every": "5m", "chosen_by": "factory"}])
    );
}

#[test]
fn the_public_commands_a_factory_registers_are_shown_whether_or_not_a_tool_shares_the_name() {
    fn never_answers(
        _: &clap::ArgMatches,
        _: &crate::Hand<'_, ()>,
    ) -> anyhow::Result<std::process::ExitCode> {
        panic!("describe ran the handler of a nested command")
    }
    let factory = Factory::new("f")
        .command(
            own_command("press", "Press a map. Use it when it is dry."),
            never_runs,
        )
        .tool(tool("fold_map", "Fold a map."))
        .command(own_command("unseen", "Answers wf.").hide(true), never_runs)
        .command(
            own_command("scraps", "Sweep the scraps.")
                .subcommand(own_command("unseen", "Answers wf.").hide(true)),
            never_runs,
        )
        .subcommands(
            own_command("maps", "The maps in the drawer"),
            2,
            [(
                own_command("list", "List them."),
                crate::Handler::WithoutStore(never_answers),
            )],
        )
        .dev_server(lane::DevServer::new("fold", ["fold"], 1 << 30));
    let shown = json!([
        {"command": "press", "says": "Press a map.", "nested_commands_listed_by": null},
        {"command": "scraps", "says": "Sweep the scraps.", "nested_commands_listed_by": null},
        {"command": "maps", "says": "The maps in the drawer", "nested_commands_listed_by": "f help maps"},
    ]);
    assert_eq!(json_of(&factory)["commands"], shown);
    let alone = factory.describe(Some(Group::Commands));
    assert_eq!(
        serde_json::to_value(&alone).unwrap(),
        json!({"factory": "f", "commands": shown})
    );
    assert_eq!(
        alone.human(),
        "Commands of the factory:\n  press   Press a map.\n  scraps  Sweep the scraps.\n  maps    The maps in the drawer; `f help maps` lists its nested commands\n"
    );
    assert_eq!(
        Factory::new("f").describe(Some(Group::Commands)).human(),
        "Commands of the factory: none\n"
    );
}

#[test]
fn the_command_shown_for_nested_commands_lists_them_even_when_help_is_disabled_below() {
    use clap::CommandFactory;

    use crate::cli::FactoryCli;
    fn never_answers(
        _: &clap::ArgMatches,
        _: &crate::Hand<'_, ()>,
    ) -> anyhow::Result<std::process::ExitCode> {
        panic!("asking for help ran the handler of a nested command")
    }
    let maps = || own_command("maps", "Manage maps");
    for command in [
        maps(),
        maps().disable_help_flag(true),
        maps().disable_help_subcommand(true),
        maps().disable_help_flag(true).disable_help_subcommand(true),
    ] {
        let factory = Factory::new("f").subcommands(
            command,
            2,
            [(
                own_command("list", "List them."),
                crate::Handler::WithoutStore(never_answers),
            )],
        );
        let shown = json_of(&factory)["commands"][0]["nested_commands_listed_by"].clone();
        let shown = shown.as_str().unwrap();
        assert!(human_of(&factory).contains(&format!("`{shown}`")));
        let answer = factory
            .asked(
                FactoryCli::command(),
                FactoryCli::command,
                shown.split(' ').map(std::ffi::OsString::from),
            )
            .unwrap_err();
        assert_eq!(
            answer.kind(),
            clap::error::ErrorKind::DisplayHelp,
            "{shown}: {answer}"
        );
        assert!(
            answer.to_string().contains("\n  list  List them."),
            "{shown}: {answer}"
        );
    }
}

#[test]
fn a_target_that_new_tests_needs_is_shown_with_its_check_and_not_as_a_job() {
    let factory = Factory::new("f")
        .operator_check(check("folded"))
        .job_target(target("folded"))
        .proves_new_tests();
    let said = json_of(&factory);
    assert_eq!(said["checks"][0]["new_tests_target"], "a map.");
    assert_eq!(said["jobs"], json!([]));
    let human = human_of(&factory);
    let line = "run-folded; new_tests needs a target: a map.\n";
    assert!(human.contains(line), "{human}");
}

#[test]
fn a_target_that_run_check_can_take_is_shown_with_its_check() {
    let folded = lane::OperatorCheck::from(check("folded")).on_a_target(lane::CheckTarget {
        description: String::from("a map. Any map does."),
        args: |_, _| Ok(Vec::new()),
    });
    let factory = Factory::new("f").operator_check(folded);
    let said = json_of(&factory);
    assert_eq!(said["checks"][0]["target"], "a map.");
    let human = human_of(&factory);
    let line = "run-folded; run_check can take a target: a map.\n";
    assert!(human.contains(line), "{human}");
}

#[test]
fn the_paths_a_check_covers_are_shown_with_it() {
    let folded = lane::OperatorCheck::from(check("folded"))
        .covers(["maps/**", "*.fold"])
        .unwrap();
    let factory = Factory::new("f").operator_check(folded);
    assert_eq!(
        json_of(&factory)["checks"][0]["covers"],
        json!(["maps/**", "*.fold"])
    );
    let human = human_of(&factory);
    let line = "run-folded; covers maps/**, *.fold\n";
    assert!(human.contains(line), "{human}");
}

#[test]
fn what_tells_that_a_check_can_run_is_shown_with_what_to_do_when_it_cannot() {
    for (remedy, job, what_to_do, said) in [
        (
            lane::Remedy::job("press"),
            json!("press"),
            Value::Null,
            "the job press",
        ),
        (
            lane::Remedy::words("Dry the paper."),
            Value::Null,
            json!("Dry the paper."),
            "Dry the paper.",
        ),
    ] {
        let folded = lane::OperatorCheck::from(check("folded"))
            .only_when_ready(lane::Readiness::told_by(["is-dry"], remedy))
            .unwrap();
        let factory = Factory::new("f").operator_check(folded);
        assert_eq!(
            json_of(&factory)["checks"][0]["only_when_ready"],
            json!({
                "command": "is-dry",
                "time_limit": "10s",
                "job": job,
                "what_to_do": what_to_do,
            })
        );
        let line = format!("run-folded; only when `is-dry` succeeds, limit 10s, or else: {said}\n");
        let human = human_of(&factory);
        assert!(human.contains(&line), "{human}");
    }
}

#[test]
fn a_check_shows_the_paths_it_does_not_cover_and_the_files_that_tell_it_can_run() {
    let folded = lane::OperatorCheck::from(check("folded"))
        .does_not_cover(["*.md"])
        .and_then(|folded| {
            folded.only_when_ready(lane::Readiness::installed_as_locked(
                "a.lock",
                "b/a.lock",
                lane::Remedy::job("press"),
            ))
        });
    let factory = Factory::new("f").operator_check(folded.unwrap());
    let shown = json_of(&factory)["checks"][0].take();
    assert_eq!(shown["does_not_cover"], json!(["*.md"]));
    assert_eq!(
        shown["only_when_ready"],
        json!({
            "lock": "a.lock",
            "installed": "b/a.lock",
            "job": "press",
            "what_to_do": null,
        })
    );
    let human = human_of(&factory);
    assert!(
        human.contains("; only when b/a.lock says that what a.lock asks for is installed, or else: the job press; does not cover *.md\n"),
        "{human}"
    );
}

#[test]
fn the_fix_of_a_check_is_shown_with_it_and_gives_an_owners_session_start_job() {
    let mut press = lane::Run::from(&check("press"));
    press.command.push(String::from("--flat"));
    let gives = |factory: &Factory, name: &str| {
        let tools = json_of(factory)["tools"]["list"].take();
        let mut tools = tools.as_array().unwrap().iter();
        tools.any(|tool| tool["tool"] == name && tool["owners_sessions"] == true)
    };
    let starts_jobs = |factory: &Factory| gives(factory, "start_job");
    assert!(!gives(&Factory::new("f"), "job"));
    let none = Factory::new("f").operator_check(check("folded"));
    assert!(!starts_jobs(&none) && gives(&none, "job"));
    let fix = lane::CheckFix::from(press)
        .on_changed_files(["*.map"])
        .unwrap();
    let factory =
        Factory::new("f").operator_check(lane::OperatorCheck::from(check("folded")).fixed_by(fix));
    assert!(starts_jobs(&factory));
    assert_eq!(
        json_of(&factory)["checks"][0]["fix"],
        json!({"job": "press", "command": "run-press --flat", "time_limit": "7m", "on_changed_files": true})
    );
    let human = human_of(&factory);
    let line = "run-folded; start_job with press fixes it: run-press --flat on the changed files, limit 7m\n";
    assert!(human.contains(line), "{human}");
}

#[test]
fn a_check_for_each_package_is_shown_as_one() {
    let mut folded = check("folded");
    folded.command.push(String::from("{package}"));
    let folded = lane::OperatorCheck::from(folded)
        .for_each_package(lane::EachPackage::of_cargo())
        .unwrap();
    let factory = Factory::new("f").operator_check(folded);
    assert_eq!(json_of(&factory)["checks"][0]["for_each_package"], true);
    let human = human_of(&factory);
    assert!(
        human.contains("run-folded '{package}'; for each package a change reaches\n"),
        "{human}"
    );
}

#[test]
fn a_check_whose_pass_holds_by_its_packages_files_says_so() {
    let mut folded = check("folded");
    folded.command.push(String::from("{package}"));
    let folded = lane::OperatorCheck::from(folded)
        .for_each_package(lane::EachPackage::of_cargo().pass_holds_by_its_files())
        .unwrap();
    let factory = Factory::new("f").operator_check(folded);
    let shown = &json_of(&factory)["checks"][0];
    assert_eq!(shown["pass_holds_by_its_packages_files"], true);
    let human = human_of(&factory);
    assert!(
        human.contains("a session's pass holds by the package's files\n"),
        "{human}"
    );
}

#[test]
fn a_check_that_runs_on_a_copy_says_so() {
    let factory =
        Factory::new("f").operator_check(lane::OperatorCheck::from(check("folded")).on_a_copy());
    assert_eq!(json_of(&factory)["checks"][0]["on_a_copy"], true);
    let human = human_of(&factory);
    assert!(
        human.contains("run-folded; on a copy of the files\n"),
        "{human}"
    );
}

#[test]
fn a_check_by_eye_is_shown_with_what_to_do_and_no_command() {
    let factory = Factory::new("f").check_by_eye(by_eye("unfolded"));
    let said = json_of(&factory);
    assert_eq!(said["checks"][0]["command"], Value::Null);
    assert_eq!(said["checks"][0]["covers"], json!(["maps/**"]));
    let human = human_of(&factory);
    let line = "to do: Unfold the map. To be seen: No crease shows.; covers maps/**\n";
    assert!(human.contains(line), "{human}");
}

#[test]
fn only_the_kind_that_undoes_landed_units_says_so() {
    let factory = Factory::new("f")
        .program("fold", works_nothing)
        .program("unfold", works_nothing)
        .undoes_with("unfold");
    let said = json_of(&factory);
    let undoes: Vec<_> = said["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kind| (kind["kind"].clone(), kind["undoes_landed_units"].clone()))
        .collect();
    assert_eq!(
        undoes,
        [
            (json!("fold"), json!(false)),
            (json!("unfold"), json!(true))
        ]
    );
    let human = human_of(&factory);
    let shown = "; tracker undo adds units of it";
    let lines: Vec<&str> = human.lines().filter(|line| line.contains(shown)).collect();
    assert!(
        matches!(lines[..], [line] if line.trim_start().starts_with("unfold ")),
        "{human}"
    );
}

#[test]
fn a_group_is_shown_alone_and_all_of_them_together_make_the_whole() {
    use clap::ValueEnum;

    let factory = Factory::new("f");
    let keys = |only: Option<Group>| -> BTreeSet<String> {
        let said = serde_json::to_value(factory.describe(only)).unwrap();
        said.as_object().unwrap().keys().cloned().collect()
    };
    let mut together = BTreeSet::new();
    for group in Group::value_variants() {
        let shown = keys(Some(*group));
        let name = group.to_possible_value().unwrap().get_name().to_owned();
        assert!(shown.contains(&name), "{name}: {shown:?}");
        let already: Vec<_> = shown
            .intersection(&together)
            .filter(|key| !["factory", "not_listed"].contains(&key.as_str()))
            .collect();
        assert!(already.is_empty(), "{name} repeats {already:?}");
        together.extend(shown);
    }
    assert_eq!(together, keys(None));
}

#[test]
fn values_of_the_environment_and_paths_of_secret_files_are_named_and_never_printed() {
    let (value, folder) = ("made-up-value", "/run/made-up-place");
    let holds = |name: &str| lane::RunCheck {
        command: vec![
            String::from("send"),
            format!("--as={value}"),
            format!("{folder}/secrets/{name}.pem"),
        ],
        ..check(name)
    };
    let sentence = format!("Send as {value} with {folder}/api-token");
    let short = "rel-7";
    let secret_file = "deploy/secrets/prod.env";
    let factory = Factory::new(&format!("f {value}"))
        .env("SENDS_AS", value)
        .env("RELEASE", short)
        .program(&format!("kind {value}"), works_nothing)
        .queued_lane(&format!("lane {value}"), &[&format!("queued {value}")])
        .every(
            &format!("every {value}"),
            SignedDuration::from_mins(5),
            |_| Ok(()),
        )
        .named_worker(&format!("worker {value}"), lane::Codex::new(value))
        .named_worker("short", lane::Codex::new(short))
        .stack_lander_resolves_with(vec![
            lane::Resolver::new("list", [secret_file], |_, _| Ok(())).unwrap(),
        ])
        .worker(lane::ClaudeCode::new("m").settings(&format!("{folder}/{value}.json")))
        .named_worker(
            "scripted",
            lane::Script {
                command: vec![format!("{folder}/{value}")],
            },
        )
        .remote(&format!("https://me:{value}@example.com/r.git"), short)
        .operator_check(holds("owners"))
        .operator_job(lane::Run::from(&holds("job")))
        .stack_lander(holds("stack"), &format!("gate {short}"))
        .stack_lander_quick_check(holds("quick"))
        .stack_lander_takes_passes_of(holds("same"))
        .stack_lander_settles_conflicts_with(holds("settles"))
        .stack_lander_checks_reused_conflicts_with(holds("reused"))
        .scope(
            lane::Scope::shared([secret_file, &format!("out/{short}/**")])
                .unwrap()
                .check(holds("scope")),
        )
        .tool(tool("send", &sentence))
        .command(
            clap::Command::new(format!("command {value}"))
                .about(sentence.clone())
                .subcommand(own_command("now", "Send now.")),
            never_runs,
        )
        .job_target(JobTarget {
            description: sentence.clone(),
            ..target("job")
        })
        .requires(&format!("{folder}/.ssh/{value}"))
        .built_from(&format!("{folder}/credentials/Cargo.toml"), "f")
        .on_hook(&format!("hook {value}"), greets())
        .guard(guard(&format!("guard {value}")))
        .ground_rules(&sentence);
    let json = json_of(&factory).to_string();
    let human = human_of(&factory);
    for said in [&json, &human] {
        for hidden in [value, folder, short, "deploy/secrets"] {
            assert!(!said.contains(hidden), "{hidden} in {said}");
        }
        for named in [
            "SENDS_AS",
            "--as=$SENDS_AS",
            "<path of owners.pem>",
            "<path of quick.pem>",
            "<path of same.pem>",
            "<path of prod.env>",
            "out/$RELEASE/**",
            "gate $RELEASE",
            "kind $SENDS_AS",
            "help command $SENDS_AS",
            "hook $SENDS_AS",
            "guard $SENDS_AS",
            "settings",
        ] {
            assert!(said.contains(named), "{named} not in {said}");
        }
    }
}
