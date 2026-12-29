#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::process::{Command, Output};

struct Checkout {
    dir: tempfile::TempDir,
    services: test_services::StandIn,
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("bin")).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "seed",
            ],
            &["remote", "add", "origin", "."],
        ] {
            let ran = Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert!(ran.success(), "git {args:?}");
        }
        let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|at| at.join("git"))
            .find(|at| at.exists())
            .unwrap();
        std::os::unix::fs::symlink(git, dir.path().join("bin/git")).unwrap();
        let services = test_services::StandIn::install(dir.path().join("services")).unwrap();
        let checkout = Checkout { dir, services };
        checkout.installs("claude");
        checkout.installs_answering("gh", 0);
        checkout
    }

    fn at(&self) -> &Path {
        self.dir.path()
    }

    fn installs(&self, program: &str) {
        self.installs_answering(program, 1);
    }

    fn installs_answering(&self, program: &str, code: i32) {
        let script = format!("#!/bin/sh\nexit {code}\n");
        os::write_program(self.at().join("bin").join(program), script).unwrap();
    }

    fn previews_up(&self, env: &[(&str, &str)]) -> Output {
        self.says(&["up", "--lanes", "1", "--dry-run"], env)
    }

    fn sets_model_of(&self, worker: &str) -> Output {
        let of = ["--kind", "issue", "--worker", worker];
        let set = ["settings", "set", "--model", "other-model", "--note", "x"];
        self.says(
            &[&set[..], &of].concat(),
            &[("WFACTORY_CODEX_MODEL", "test-model")],
        )
    }

    fn says(&self, words: &[&str], env: &[(&str, &str)]) -> Output {
        let path =
            std::env::join_paths([self.at().join("bin").as_path(), self.services.dir()]).unwrap();
        support::wfactory(self.at())
            .args(words)
            .current_dir(self.at())
            .env("PATH", path)
            .env("WF_USAGE_FILE", self.at().join("usage.json"))
            .env("WF_GITHUB_FILE", self.at().join("github.json"))
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }
}

fn refusal(output: &Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const SHOW_USAGE: &str = "WF_PERSONAL_SHOW_PR_USAGE";
const PERSONAL: &[&str] = &["settings", "personal"];

#[test]
fn personal_settings_name_each_winning_source_and_pass_the_same_value_to_lanes() {
    let checkout = Checkout::new();
    let config = tempfile::tempdir().unwrap();
    let path = config.path().join("wf/personal.toml");
    std::fs::create_dir(config.path().join("wf")).unwrap();
    let home = ("XDG_CONFIG_HOME", config.path().to_str().unwrap());
    let shown = |env: &[(&str, &str)], value: bool, source: &str| {
        let out = checkout.says(&["--json", "settings", "personal"], env);
        assert!(out.status.success(), "{out:?}");
        let list: wf::Value = serde_json::from_slice(&out.stdout).unwrap();
        let row = &list["settings"][0];
        assert_eq!(row["name"], "show_pr_usage");
        assert_eq!(row["variable"], SHOW_USAGE);
        assert_eq!(row["value"], value);
        assert_eq!(row["source"], source);
        assert!(row["help"].as_str().unwrap().contains("tokens"));
    };
    shown(&[home], true, "default");
    let all = "[all]\nshow_pr_usage = false\n";
    std::fs::write(
        &path,
        format!("{all}[repo.\"another/project\"]\nshow_pr_usage = true"),
    )
    .unwrap();
    shown(&[home], false, "all projects");
    let seen = checkout.at().join("given-to-lanes");
    os::write_program(
        checkout.at().join("bin/gh"),
        format!("#!/bin/sh\necho \"${SHOW_USAGE}\" > '{}'\n", seen.display()),
    )
    .unwrap();
    let up = checkout.previews_up(&[home]);
    assert!(up.status.success(), "{up:?}");
    assert_eq!(std::fs::read_to_string(seen).unwrap(), "false\n");
    support::git(
        checkout.at(),
        &["remote", "set-url", "origin", "https://github.com/o/r.git"],
    );
    shown(&[home], false, "all projects");
    std::fs::write(&path, format!("{all}[repo.\"O/R\"]\nshow_pr_usage = true")).unwrap();
    shown(&[home], true, "this repository");
    shown(&[home, (SHOW_USAGE, "false")], false, "environment");
    let human = checkout.says(PERSONAL, &[home]);
    assert!(
        String::from_utf8_lossy(&human.stdout)
            .contains("show_pr_usage = true (from this repository"),
        "{human:?}"
    );
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "the command lists plans against the real clock"
)]
fn a_runs_members_and_existing_plans_survive_changes_to_personal_settings() {
    let checkout = Checkout::new();
    let config = tempfile::tempdir().unwrap();
    std::fs::create_dir(config.path().join("wf")).unwrap();
    let file = config.path().join("wf/personal.toml");
    std::fs::write(&file, "[all]\nshow_pr_usage = false").unwrap();
    let home = ("XDG_CONFIG_HOME", config.path().to_str().unwrap());
    let state = checkout.at().join(".wf");
    std::fs::create_dir_all(&state).unwrap();
    let mut store =
        store::Store::open(&state.join(wf::DATABASE_FILE), uuid::Uuid::now_v7()).unwrap();
    let now = jiff::Timestamp::now();
    let plan = tracker::PlannedCommands::new(&mut store)
        .plan(
            &["up".into(), "--lanes".into(), "1".into()],
            now + jiff::SignedDuration::from_hours(8),
            now,
        )
        .unwrap();
    let run = tracker::Runs::new(&mut store)
        .up(
            &tracker::Up {
                lanes: Some(1),
                ..Default::default()
            },
            now,
        )
        .unwrap()
        .run;
    drop(store);
    std::fs::write(file, "[broken").unwrap();
    let inherited = [home, (SHOW_USAGE, "false")];
    for words in [
        &["at", "8h", "--", "up", "--lanes", "1"][..],
        &["lander", "--once"],
    ] {
        assert!(refusal(&checkout.says(words, &inherited)).contains("personal.toml"));
    }
    let lander = checkout.says(
        &["lander", "--once", "--run", &run.id.to_string()],
        &inherited,
    );
    assert!(lander.status.success(), "{lander:?}");
    let listed = || {
        let out = checkout.says(&["--json", "at", "list"], &[home]);
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<wf::Value>(&out.stdout).unwrap()
    };
    assert_eq!(listed()[0]["state"], "planned");
    let cancelled = checkout.says(&["at", "cancel", &plan.id.to_string()], &[home]);
    assert!(cancelled.status.success(), "{cancelled:?}");
    assert_eq!(listed()[0]["state"], "cancelled");
    let extra = ("WF_PERSONAL_SECOND", "true");
    let lane = checkout.says(
        &[
            "lane",
            "--name",
            "lane-1",
            "--once",
            "--run",
            &run.id.to_string(),
        ],
        &[home, (SHOW_USAGE, "false"), extra],
    );
    assert!(lane.status.success(), "{lane:?}");
}

#[test]
fn a_broken_personal_file_spares_rollback_and_planning_down_or_rollback() {
    let checkout = Checkout::new();
    let config = tempfile::tempdir().unwrap();
    let home = ("XDG_CONFIG_HOME", config.path().to_str().unwrap());
    std::fs::create_dir(config.path().join("wf")).unwrap();
    std::fs::write(config.path().join("wf/personal.toml"), "[broken").unwrap();
    std::fs::create_dir_all(checkout.at().join(".wf")).unwrap();
    let back = refusal(&checkout.says(&["up", "--back"], &[home]));
    assert!(back.contains("no wf build and store are kept"), "{back}");
    let manager = checkout.services.systemctl();
    os::write_program(
        checkout.at().join("bin").join(manager.file_name().unwrap()),
        format!(
            "#!/bin/sh\ncase \"$*\" in *.timer) exit 0;; esac\nexec {} \"$@\"\n",
            lane::shell_join(&[manager.to_string_lossy().into_owned()])
        ),
    )
    .unwrap();
    for command in [&["up", "--back"][..], &["down"]] {
        let planned = checkout.says(&[&["at", "8h", "--"], command].concat(), &[home]);
        assert!(planned.status.success(), "{command:?}: {planned:?}");
    }
}

#[test]
fn a_planned_up_accepts_a_removed_setting_but_still_checks_the_rest_of_the_shell() {
    let checkout = Checkout::new();
    let planned = ("WF_PLANNED_VARIABLES", "PATH WF_PERSONAL_SHOW_TITLE HOME");
    let removed = ("WF_PERSONAL_SHOW_TITLE", "true");
    let up = checkout.previews_up(&[planned, removed]);
    assert!(
        up.status.success(),
        "accept the timer's old settings: {up:?}"
    );

    let typo = ("WF_PERSONAL_SHOW_TITL", "true");
    let error = refusal(&checkout.previews_up(&[planned, removed, typo]));
    assert!(
        error.contains(typo.0) && error.contains("show_pr_usage"),
        "{error}"
    );
    let error = refusal(&checkout.previews_up(&[planned, removed, (SHOW_USAGE, "no")]));
    assert!(
        error.contains(SHOW_USAGE) && error.contains("true or false"),
        "{error}"
    );
}

#[test]
fn keeping_a_removed_personal_setting_names_the_change_that_lets_up_proceed() {
    let checkout = Checkout::new();
    let state = checkout.at().join(".wf");
    std::fs::create_dir_all(&state).unwrap();
    let mut store =
        store::Store::open(&state.join(wf::DATABASE_FILE), uuid::Uuid::from_u128(1)).unwrap();
    tracker::Runs::new(&mut store)
        .up(
            &tracker::Up {
                lanes: Some(1),
                ..Default::default()
            },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .unwrap();
    drop(store);
    let removed = "WF_PERSONAL_SHOW_TITLE";
    std::fs::write(
        state.join("wf-keeper-00000001.service"),
        format!("[Service]\nEnvironment=\"{removed}=true\"\n"),
    )
    .unwrap();
    let service_dir = ("WF_SERVICE_DIR", state.to_str().unwrap());
    let up = ["up", "--keep-settings", "--dry-run"];
    let error = refusal(&checkout.says(&up, &[service_dir]));
    assert!(
        error.contains(&format!("--change-setting {removed}")),
        "let up explain how to drop the removed setting: {error}"
    );
    let dropped = [&up[..], &["--change-setting", removed]].concat();
    let said = checkout.says(&dropped, &[service_dir]);
    let said = String::from_utf8_lossy(&said.stderr);
    assert!(!said.contains(removed), "take the advice: {said}");
    let error = refusal(&checkout.says(&up, &[service_dir, (removed, "true")]));
    assert!(
        error.contains(&format!("unknown personal setting {removed}")),
        "{error}"
    );
}

#[test]
fn a_persons_commands_refuse_a_personal_variable_unknown_to_this_build() {
    let checkout = Checkout::new();
    for command in [
        PERSONAL,
        &["up", "--lanes", "1", "--dry-run"],
        &["at", "8h", "--", "up", "--lanes", "1"],
        &["lane", "--name", "lane-1", "--once"],
    ] {
        let error = refusal(&checkout.says(command, &[("WF_PERSONAL_SECOND", "true")]));
        assert!(
            error.contains("WF_PERSONAL_SECOND") && error.contains("show_pr_usage"),
            "{command:?}: {error}"
        );
    }
}

#[test]
fn a_misspelling_or_bad_type_is_refused_even_under_an_override() {
    let checkout = Checkout::new();
    let config = tempfile::tempdir().unwrap();
    std::fs::create_dir(config.path().join("wf")).unwrap();
    let home = ("XDG_CONFIG_HOME", config.path().to_str().unwrap());
    let bad = refusal(&checkout.says(PERSONAL, &[home, (SHOW_USAGE, "no")]));
    assert!(
        bad.contains(SHOW_USAGE) && bad.contains("true or false"),
        "{bad}"
    );
    for (line, why) in [
        ("show_price = true", "show_price"),
        ("show_pr_usage = \"false\"", "boolean"),
    ] {
        std::fs::write(
            config.path().join("wf/personal.toml"),
            format!("[all]\n{line}"),
        )
        .unwrap();
        let error = refusal(&checkout.says(PERSONAL, &[home, (SHOW_USAGE, "true")]));
        assert!(
            error.contains(why) && error.contains("show_pr_usage"),
            "{error}"
        );
        assert!(refusal(&checkout.previews_up(&[home])).contains("show_pr_usage"));
    }
}

#[test]
fn a_committed_personal_file_cannot_supply_settings_even_through_a_symlink() {
    let checkout = Checkout::new();
    let config = tempfile::tempdir().unwrap();
    let home = ("XDG_CONFIG_HOME", config.path().to_str().unwrap());
    let folder = checkout.at().join("wf");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("personal.toml"), "[all]\nshow_pr_usage = false").unwrap();
    support::git(checkout.at(), &["add", "wf/personal.toml"]);
    support::git(checkout.at(), &["commit", "-qm", "fixture"]);
    let out = checkout.says(PERSONAL, &[home]);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("show_pr_usage = true (from default"),
        "{out:?}"
    );
    std::os::unix::fs::symlink(folder, config.path().join("wf")).unwrap();
    assert!(refusal(&checkout.says(PERSONAL, &[home])).contains("outside the checkout"));
    let linked = config.path().join("linked");
    support::git(
        checkout.at(),
        &["worktree", "add", "--detach", linked.to_str().unwrap()],
    );
    let home = ("XDG_CONFIG_HOME", linked.to_str().unwrap());
    assert!(refusal(&checkout.says(PERSONAL, &[home])).contains("outside the checkout"));
}

#[test]
fn a_personal_file_linked_into_an_unrelated_repository_is_read() {
    let checkout = Checkout::new();
    let config = tempfile::tempdir().unwrap();
    let private = tempfile::tempdir().unwrap();
    support::git(private.path(), &["init", "-q"]);
    let file = private.path().join("personal.toml");
    std::fs::write(&file, "[all]\nshow_pr_usage = false").unwrap();
    support::git(private.path(), &["add", "personal.toml"]);
    support::git(private.path(), &["commit", "-qm", "fixture"]);
    std::fs::create_dir(config.path().join("wf")).unwrap();
    std::os::unix::fs::symlink(file, config.path().join("wf/personal.toml")).unwrap();
    let home = ("XDG_CONFIG_HOME", config.path().to_str().unwrap());
    let out = checkout.says(PERSONAL, &[home]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("show_pr_usage = false (from all projects"),
        "{out:?}"
    );
}

#[test]
fn codex_is_required_only_once_its_model_is_set() {
    let checkout = Checkout::new();
    let alone = checkout.previews_up(&[]);
    assert!(alone.status.success(), "{alone:?}");
    let model = [("WFACTORY_CODEX_MODEL", "test-model")];
    let missing = refusal(&checkout.previews_up(&model));
    assert!(missing.contains("requires codex"), "{missing}");
    checkout.installs("codex");
    let both = checkout.previews_up(&model);
    assert!(both.status.success(), "{both:?}");
}

#[test]
fn a_missing_or_signed_out_gh_is_refused_at_startup() {
    let checkout = Checkout::new();
    checkout.installs_answering("gh", 1);
    let signed_out = refusal(&checkout.previews_up(&[]));
    assert!(signed_out.contains("gh auth login"), "{signed_out}");
    std::fs::remove_file(checkout.at().join("bin/gh")).unwrap();
    let missing = refusal(&checkout.previews_up(&[]));
    assert!(missing.contains("requires gh"), "{missing}");
}

#[test]
fn a_share_without_a_model_or_outside_a_percentage_is_refused_at_startup() {
    let checkout = Checkout::new();
    let without = refusal(&checkout.previews_up(&[("WFACTORY_CODEX_SHARE", "70")]));
    assert!(without.contains("set WFACTORY_CODEX_MODEL"), "{without}");
    let outside = refusal(&checkout.previews_up(&[
        ("WFACTORY_CODEX_MODEL", "test-model"),
        ("WFACTORY_CODEX_SHARE", "101"),
    ]));
    assert!(
        outside.contains("a whole number from 0 to 100"),
        "{outside}"
    );
}

#[test]
fn a_red_base_setting_that_is_neither_strict_nor_compare_is_refused_at_startup() {
    let checkout = Checkout::new();
    for known in ["strict", "compare"] {
        let up = checkout.previews_up(&[("WFACTORY_RED_BASE", known)]);
        assert!(up.status.success(), "{up:?}");
    }
    let other = refusal(&checkout.previews_up(&[("WFACTORY_RED_BASE", "lenient")]));
    assert!(
        other.contains("set it to strict") && other.contains("or compare"),
        "{other}"
    );
}

#[test]
fn the_red_base_mode_the_factory_starts_with_is_the_one_its_lanes_are_given() {
    let checkout = Checkout::new();
    let seen = checkout.at().join("given-to-lanes");
    let tells = format!(
        "#!/bin/sh\necho \"$WFACTORY_RED_BASE\" > '{}'\n",
        seen.display()
    );
    os::write_program(checkout.at().join("bin/gh"), tells).unwrap();
    for (env, given) in [
        (&[][..], "strict\n"),
        (&[("WFACTORY_RED_BASE", "strict")], "strict\n"),
        (&[("WFACTORY_RED_BASE", "compare")], "compare\n"),
    ] {
        let up = checkout.previews_up(env);
        assert!(up.status.success(), "{up:?}");
        assert_eq!(
            std::fs::read_to_string(&seen).unwrap(),
            given,
            "gh is asked for the sign-in with the lanes' own environment"
        );
    }
}

#[test]
fn a_chosen_tests_setting_the_factory_does_not_know_is_refused_and_a_known_one_reaches_its_lanes() {
    let checkout = Checkout::new();
    let unknown = refusal(&checkout.previews_up(&[("WFACTORY_CHOSEN_TESTS", "some")]));
    assert!(
        unknown.contains("WFACTORY_CHOSEN_TESTS") && unknown.contains("half for units"),
        "{unknown}"
    );
    let seen = checkout.at().join("given-to-lanes");
    let tells = format!(
        "#!/bin/sh\necho \"$WFACTORY_CHOSEN_TESTS\" > '{}'\n",
        seen.display()
    );
    os::write_program(checkout.at().join("bin/gh"), tells).unwrap();
    for (env, given) in [
        (&[][..], "off\n"),
        (&[("WFACTORY_CHOSEN_TESTS", "half")], "half\n"),
    ] {
        let up = checkout.previews_up(env);
        assert!(up.status.success(), "{up:?}");
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), given);
    }
}

#[test]
fn a_second_arm_the_factory_cannot_compare_is_refused_and_a_known_one_reaches_its_lanes() {
    let checkout = Checkout::new();
    for (env, says) in [
        (&[("WFACTORY_SECOND_ARM", "curent")][..], "names no arm"),
        (&[("WFACTORY_SECOND_ARM", "current")], "nothing would be"),
        (&[("WFACTORY_SECOND_ARM_SHARE", "50")], "is set without"),
    ] {
        let refused = refusal(&checkout.previews_up(env));
        assert!(refused.contains(says), "{refused}");
    }
    let seen = checkout.at().join("given-to-lanes");
    let tells = format!(
        "#!/bin/sh\necho \"${{WFACTORY_SECOND_ARM-unset}} ${{WFACTORY_SECOND_ARM_SHARE-unset}}\" > '{}'\n",
        seen.display()
    );
    os::write_program(checkout.at().join("bin/gh"), tells).unwrap();
    let minimal = ("WFACTORY_SECOND_ARM", "minimal");
    for (env, given) in [
        (&[][..], "unset unset\n"),
        (&[minimal], "minimal 50\n"),
        (
            &[minimal, ("WFACTORY_SECOND_ARM_SHARE", "20")],
            "minimal 20\n",
        ),
    ] {
        let up = checkout.previews_up(env);
        assert!(up.status.success(), "{up:?}");
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), given);
    }
}

#[test]
fn up_from_a_shell_that_sets_an_old_effort_variable_starts_nothing_and_names_the_command() {
    let model = ("WFACTORY_CODEX_MODEL", "test-model");
    for (name, worker) in [
        ("WFACTORY_CLAUDE_EFFORT", "default"),
        ("WFACTORY_CODEX_EFFORT", "codex"),
    ] {
        let checkout = Checkout::new();
        checkout.installs("codex");
        let env = [(name, "medium"), model];
        for up in [&["up", "--lanes", "1"][..], &["up", "--dry-run"]] {
            let refused = refusal(&checkout.says(up, &env));
            let command = format!(
                "env -u {name} wfactory up --change-setting {name} --effort medium --worker {worker} --note WHY"
            );
            assert!(refused.contains(&command), "{refused}");
        }
        let store = checkout.at().join(".wf").join(wf::DATABASE_FILE);
        assert!(!store.exists(), "up opened the store to start a run");
        let set = [
            "settings", "set", "--kind", "issue", "--effort", "medium", "--worker", worker,
            "--note", "x",
        ];
        let set = checkout.says(&set, &env);
        assert!(
            set.status.success(),
            "Refuse up alone: lanes of a run an older build started still carry {name}: {set:?}"
        );
        assert!(store.exists(), "{}", store.display());
    }
}

#[test]
fn up_back_is_not_refused_in_a_shell_that_sets_an_old_effort_variable() {
    let checkout = Checkout::new();
    let set = [
        ("WFACTORY_CLAUDE_EFFORT", "medium"),
        ("WFACTORY_CODEX_EFFORT", "medium"),
    ];
    for back in [&["up", "--back"][..], &["up", "--back", "--dry-run"]] {
        let from_a_clean_shell = refusal(&checkout.says(back, &[]));
        assert!(!from_a_clean_shell.is_empty());
        assert_eq!(refusal(&checkout.says(back, &set)), from_a_clean_shell);
    }
}

#[test]
fn the_command_up_names_is_one_it_takes_and_lanes_are_given_no_effort_variable_of_the_factory() {
    let checkout = Checkout::new();
    let seen = checkout.at().join("given-to-lanes");
    let tells = format!("#!/bin/sh\nexport -p > '{}'\n", seen.display());
    os::write_program(checkout.at().join("bin/gh"), tells).unwrap();
    let up = [
        "up",
        "--dry-run",
        "--lanes",
        "1",
        "--change-setting",
        "WFACTORY_CLAUDE_EFFORT",
        "--effort",
        "medium",
        "--worker",
        "default",
        "--note",
        "WHY",
    ];
    let of_the_callers_own_session = ("CLAUDE_EFFORT", "low");
    let up = checkout.says(&up, &[of_the_callers_own_session]);
    assert!(up.status.success(), "{up:?}");
    let given = std::fs::read_to_string(&seen).unwrap();
    let of_the_factory: Vec<&str> = given
        .lines()
        .filter_map(|line| line.strip_prefix("export ")?.split_once('='))
        .map(|(name, _)| name)
        .filter(|name| name.starts_with("WF"))
        .collect();
    assert!(of_the_factory.contains(&"WFACTORY_RED_BASE"), "{given}");
    assert!(
        !of_the_factory.iter().any(|name| name.ends_with("_EFFORT")),
        "{of_the_factory:?}"
    );
}

#[test]
fn with_no_setting_claude_works_at_the_effort_named_in_code_and_codex_at_its_own() {
    let checkout = Checkout::new();
    let old = [
        ("WFACTORY_CODEX_MODEL", "test-model"),
        ("WFACTORY_CLAUDE_EFFORT", "low"),
        ("WFACTORY_CODEX_EFFORT", "low"),
    ];
    let said = checkout.says(&["--json", "describe", "workers"], &old);
    let said: serde_json::Value = serde_json::from_slice(&said.stdout).unwrap();
    let workers = said["workers"].as_array().unwrap();
    assert!(workers.iter().any(|worker| worker["provider"] == "codex"));
    for worker in workers {
        let effort = match worker["provider"].as_str() {
            Some("claude") => serde_json::json!("high"),
            _ => serde_json::Value::Null,
        };
        assert_eq!(worker["effort"], effort, "{worker:#}");
    }
}

#[test]
fn reviews_are_on_or_off_and_need_a_model() {
    let checkout = Checkout::new();
    checkout.installs("codex");
    let without = refusal(&checkout.previews_up(&[("WFACTORY_CODEX_REVIEWS", "off")]));
    assert!(without.contains("set WFACTORY_CODEX_MODEL"), "{without}");
    let model = ("WFACTORY_CODEX_MODEL", "test-model");
    let other = refusal(&checkout.previews_up(&[model, ("WFACTORY_CODEX_REVIEWS", "no")]));
    assert!(other.contains("set it to on"), "{other}");
    let off = checkout.previews_up(&[model, ("WFACTORY_CODEX_REVIEWS", "off")]);
    assert!(off.status.success(), "{off:?}");
}

#[test]
fn hooks_in_codex_sessions_are_off_until_set_and_then_need_a_codex_that_can_run_them() {
    let checkout = Checkout::new();
    checkout.installs("codex");
    let hooks = |value| ("WFACTORY_CODEX_HOOKS", value);
    let without = refusal(&checkout.previews_up(&[hooks("on")]));
    assert!(without.contains("set WFACTORY_CODEX_MODEL"), "{without}");
    let model = ("WFACTORY_CODEX_MODEL", "test-model");
    let other = refusal(&checkout.previews_up(&[model, hooks("yes")]));
    assert!(other.contains("set it to on"), "{other}");
    for env in [&[model][..], &[model, hooks("off")]] {
        let off = checkout.previews_up(env);
        assert!(off.status.success(), "{off:?}");
    }
    let old = refusal(&checkout.previews_up(&[model, hooks("on")]));
    assert!(
        old.contains("up started nothing") && old.contains("--dangerously-bypass-hook-trust"),
        "{old}"
    );
}

#[test]
fn the_model_of_every_claude_worker_is_pinned_and_codexs_is_the_operators() {
    let checkout = Checkout::new();
    for worker in ["default", "claude-without-ask_owner"] {
        let refused = refusal(&checkout.sets_model_of(worker));
        assert!(
            refused.contains("pull request"),
            "Build the Claude worker with pin_model(), so a change of model has a commit: {refused}"
        );
    }
    let codex = checkout.sets_model_of("codex");
    assert!(codex.status.success(), "{codex:?}");
}

#[test]
fn a_worker_is_refused_at_each_place_with_the_labels_and_the_share_that_choose_one() {
    let checkout = Checkout::new();
    for env in [&[][..], &[("WFACTORY_CODEX_MODEL", "test-model")]] {
        for place in [&[][..], &["--kind", "issue"], &["--unit", "1"]] {
            let set = ["settings", "set", "--use-worker", "codex", "--note", "x"];
            let refused = refusal(&checkout.says(&[&set[..], place].concat(), env));
            for says in ["worker-claude", "worker-codex", "WFACTORY_CODEX_SHARE"] {
                assert!(refused.contains(says), "{place:?} {says}: {refused}");
            }
        }
    }
}
