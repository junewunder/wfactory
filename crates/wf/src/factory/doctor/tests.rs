use std::path::{Path, PathBuf};
use std::sync::Arc;

use os::{JobRunner, SERVICE_MANAGER};
use strum::IntoEnumIterator;
use test_services::Scripted;

use super::fix::{Command, Fix, OwnCommand, PackageManager};
use super::{Diagnosis, FINDINGS, Finding, Here, Stands};
use crate::commands::{DATABASE_FILE, open_store};
use crate::factory::Factory;
use crate::no_state::{ChosenBy, StateDirFound};
use crate::output::Render;

const MANIFEST: &str = "f/Cargo.toml";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.top().join("f")).unwrap();
        world.git(&["init", "-q"]);
        std::fs::write(world.top().join(MANIFEST), "").unwrap();
        for program in ["claude", "lint"] {
            os::write_program(world.bin().join(program), "#!/bin/sh\n").unwrap();
        }
        world.has_git("2.40.0");
        world
    }

    fn has_git(&self, version: &str) {
        let answers = format!("#!/bin/sh\necho git version {version}\n");
        os::write_program(self.bin().join("git"), answers).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ran = std::process::Command::new("git")
            .args(args)
            .current_dir(self.top())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn top(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn bin(&self) -> PathBuf {
        self.dir.path().join("bin")
    }

    fn state_dir(&self) -> PathBuf {
        self.top().join(".wf")
    }

    fn factory(&self, check: &[&str]) -> Factory {
        Factory::new("x")
            .built_from(MANIFEST, "x")
            .env("PATH", &self.bin().display().to_string())
            .operator_check(lane::RunCheck {
                name: String::from("lint"),
                command: check.iter().map(|word| (*word).to_owned()).collect(),
                time_limit: jiff::SignedDuration::from_mins(1),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                keyed: None,
                red_at_base: None,
                must_run_tests: lane::MustRunTests::OnATarget,
            })
    }

    fn write_the_server(&self) {
        let install = self.factory(&["lint"]).install().unwrap();
        install.write_mcp_json(&self.top()).unwrap();
    }

    fn here<'a>(&self, factory: &'a Factory) -> Here<'a> {
        self.here_with(factory, Scripted::called(SERVICE_MANAGER))
    }

    fn here_with<'a>(&self, factory: &'a Factory, runner: Scripted) -> Here<'a> {
        runner.find_programs_with(os::find_program_from);
        let runner: JobRunner = Arc::new(runner);
        Here {
            factory,
            top: Some(self.top()),
            folder: self.top(),
            state_dir: Ok(StateDirFound {
                dir: self.state_dir(),
                chosen_by: ChosenBy::MainCheckout,
            }),
            runner: Ok(runner),
            machine_file: self.dir.path().join("machine.toml"),
            path: Some(self.bin().display().to_string()),
            apps: Vec::new(),
        }
    }

    fn diagnosis(&self, check: &[&str]) -> Diagnosis {
        Diagnosis::by(FINDINGS, &self.here(&self.factory(check)))
    }

    fn state(&self, factory: &Factory) -> Stands {
        only(&super::state::StateDirectory, &self.here(factory))
    }

    fn every_file(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn into(folder: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    files.push((path.clone(), Vec::new()));
                    into(&path, files);
                } else {
                    let held = std::fs::read(&path).unwrap();
                    files.push((path, held));
                }
            }
        }
        let mut files = Vec::new();
        into(self.dir.path(), &mut files);
        files.sort();
        files
    }
}

fn only(finding: &dyn Finding, here: &Here<'_>) -> Stands {
    let mut seen = finding.look(here);
    assert_eq!(seen.len(), 1, "{seen:?}");
    seen.remove(0)
}

fn fix_of(stands: Stands) -> (String, String) {
    match stands {
        Stands::Broken {
            evidence,
            fix: Fix::Run(command),
        } => (evidence, command.to_string()),
        other => panic!("{other:?}"),
    }
}

fn evidence_of_unknown(stands: Stands) -> String {
    match stands {
        Stands::Unknown { evidence } => evidence,
        other => panic!("{other:?}"),
    }
}

fn run(line: &str) {
    let ran = std::process::Command::new("sh")
        .args(["-c", line])
        .output()
        .unwrap();
    assert!(ran.status.success(), "{line}: {ran:?}");
}

#[test]
fn a_working_harness_is_one_line_and_looking_changes_no_file_with_or_without_a_store() {
    let world = World::new();
    world.write_the_server();
    os::write_program(
        world.top().join("target/release/x"),
        r#"#!/bin/sh
[ "$1" = mcp ] || exit 0
read -r init
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}'
read -r ready
read -r list
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"run_check"}]}}'
"#,
    )
    .unwrap();
    for has_a_store in [false, true] {
        if has_a_store {
            std::fs::create_dir(world.state_dir()).unwrap();
            drop(open_store(&world.state_dir(), crate::now()).unwrap());
        }
        let before = world.every_file();
        let found = world.diagnosis(&["lint"]);
        let said = found.human();
        assert_eq!(said.lines().count(), 1, "{said}");
        assert!(said.starts_with("x: this harness works here: checkout, server, hooks, state directory, programs, git (2.40.0), jobs, agent apps, session ("), "{found:?}");
        assert!(said.contains("run_check"), "{said}");
        assert!(found.works);
        assert!(world.every_file() == before, "a file changed");
        assert_eq!(world.state_dir().exists(), has_a_store);
    }
}

#[test]
fn a_damaged_store_a_file_that_is_not_json_and_a_missing_program_are_all_told_at_once() {
    let world = World::new();
    world.write_the_server();
    std::fs::create_dir(world.state_dir()).unwrap();
    std::fs::write(
        world.state_dir().join(DATABASE_FILE),
        "no store ".repeat(999),
    )
    .unwrap();
    std::fs::write(world.top().join(".mcp.json"), "{,").unwrap();
    let before = world.every_file();
    let found = world.diagnosis(&["no-such-lint"]);
    let broken: Vec<&str> = found
        .findings
        .iter()
        .filter(|shown| matches!(shown.stands, Stands::Broken { .. }))
        .map(|shown| shown.about)
        .collect();
    assert_eq!(broken, ["server", "state directory", "programs"]);
    assert!(!found.works);
    assert_eq!(found.exit_code(), std::process::ExitCode::FAILURE);
    let said = found.human();
    for part in [
        "is not JSON",
        "is damaged",
        "the check lint starts no-such-lint",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(world.every_file() == before, "a file changed");
}

#[test]
fn the_fix_of_a_damaged_store_leaves_a_place_where_a_new_one_opens() {
    let world = World::new();
    std::fs::create_dir(world.state_dir()).unwrap();
    let database = world.state_dir().join(DATABASE_FILE);
    let factory = world.factory(&["lint"]);
    for _ in 0..2 {
        std::fs::write(&database, "no store ".repeat(999)).unwrap();
        let (evidence, fix) = fix_of(world.state(&factory));
        assert!(
            evidence.contains("x restore BACKUP --replace"),
            "{evidence}"
        );
        run(&fix);
        assert!(!database.exists(), "{fix}");
    }
    drop(open_store(&world.state_dir(), crate::now()).unwrap());
    assert!(matches!(world.state(&factory), Stands::Working { .. }));
}

#[test]
fn a_store_damaged_past_its_first_page_is_found_too() {
    let world = World::new();
    std::fs::create_dir(world.state_dir()).unwrap();
    drop(open_store(&world.state_dir(), crate::now()).unwrap());
    let database = world.state_dir().join(DATABASE_FILE);
    store::write_back(&database).unwrap();
    let mut held = std::fs::read(&database).unwrap();
    let half = held.len() / 2;
    held[half..].fill(0xa5);
    std::fs::write(&database, held).unwrap();
    let (evidence, _) = fix_of(world.state(&world.factory(&["lint"])));
    assert!(evidence.contains("is damaged"), "{evidence}");
}

#[test]
fn a_store_of_a_newer_wf_says_which_schema_it_needs_and_pulls_the_code_that_made_it() {
    let world = World::new();
    std::fs::create_dir(world.state_dir()).unwrap();
    drop(open_store(&world.state_dir(), crate::now()).unwrap());
    let newer = store::SCHEMA_VERSION + 1;
    let conn = rusqlite::Connection::open(world.state_dir().join(DATABASE_FILE)).unwrap();
    conn.pragma_update(None, "user_version", newer).unwrap();
    drop(conn);
    let (evidence, fix) = fix_of(world.state(&world.factory(&["lint"])));
    assert!(
        evidence.contains(&format!("at schema {newer}")),
        "{evidence}"
    );
    assert!(fix.ends_with("pull origin main"), "{fix}");
}

fn another_build() -> String {
    "0".repeat(os::Build::running().unwrap().hex().len())
}

fn with_a_run_on_another_build_at(world: &World, schema: i64) -> tracker::RunId {
    std::fs::create_dir(world.state_dir()).unwrap();
    let mut store = open_store(&world.state_dir(), crate::now()).unwrap();
    let up = tracker::Up {
        lanes: Some(1),
        ..tracker::Up::default()
    };
    let run = tracker::Runs::new(&mut store)
        .up(&up, crate::now())
        .unwrap();
    drop(store);
    let database = world.state_dir().join(DATABASE_FILE);
    if schema < store::SCHEMA_VERSION {
        store::rewrite_as_of(&database, store::newest_migration_but_one()).unwrap();
    }
    let conn = rusqlite::Connection::open(&database).unwrap();
    conn.pragma_update(None, "user_version", schema).unwrap();
    conn.execute(
        "UPDATE run SET build = ?1, build_schema = ?2, build_at = started_at",
        rusqlite::params![another_build(), schema],
    )
    .unwrap();
    run.run.id
}

fn keep_the_other_build(world: &World) {
    let copy = world.state_dir().join("run").join(another_build());
    os::write_program(copy.join("x"), "#!/bin/sh\n").unwrap();
}

#[test]
fn a_store_a_run_holds_for_another_build_works_only_while_that_build_can_answer() {
    let newer = store::SCHEMA_VERSION + 1;
    for (schema, said_when_gone, fix_when_gone) in [
        (store::SCHEMA_VERSION - 1, "is gone", "x up"),
        (newer, "needs a newer wf", "pull origin main"),
    ] {
        let world = World::new();
        let run = with_a_run_on_another_build_at(&world, schema);
        let factory = world.factory(&["lint"]);
        let (evidence, fix) = fix_of(world.state(&factory));
        assert!(evidence.contains(said_when_gone), "{evidence}");
        assert!(fix.ends_with(fix_when_gone), "{fix}");
        keep_the_other_build(&world);
        let before = world.every_file();
        match world.state(&factory) {
            Stands::Working { evidence } => {
                for part in [
                    format!("at schema {schema}"),
                    format!("Run {run} is open"),
                    String::from("which answers in place of this one"),
                ] {
                    assert!(evidence.contains(&part), "{part}: {evidence}");
                }
            }
            seen => panic!("{schema}: {seen:?}"),
        }
        assert!(world.every_file() == before, "a file changed");
    }
}

#[test]
fn a_state_directory_that_cannot_be_made_is_made_alone_and_the_folder_above_stays_as_it_is() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let world = World::new();
    let factory = world.factory(&["lint"]);
    let state = |dir: &Path| {
        let mut here = world.here(&factory);
        here.state_dir = Ok(StateDirFound {
            dir: dir.to_path_buf(),
            chosen_by: ChosenBy::Flag,
        });
        only(&super::state::StateDirectory, &here)
    };
    let user = rustix::process::geteuid().as_raw();
    let closed = world.dir.path().join("closed");
    std::fs::create_dir(&closed).unwrap();
    run(&format!("chmod 555 '{}'", closed.display()));
    let missing_below_the_root = Path::new("/no-such-folder-of-wf/state");
    for dir in [missing_below_the_root, &closed.join("state")] {
        match state(dir) {
            Stands::Broken {
                fix: Fix::Run(command),
                ..
            } => assert_eq!(
                command.to_string(),
                format!("sudo install -d -o {user} -- {}", dir.display())
            ),
            Stands::Broken {
                evidence,
                fix: Fix::ByHand(what),
            } => {
                assert!(evidence.contains("read-only"), "{evidence}");
                assert!(what.contains("WF_STATE_DIR"), "{what}");
            }
            seen => panic!("{seen:?}"),
        }
    }
    run(&format!("chmod 600 '{}'", closed.display()));
    let file = world.bin().join("lint");
    for dir in [closed.join("state"), file.join("state")] {
        let seen = state(&dir);
        assert!(
            matches!(&seen, Stands::Broken { fix: Fix::ByHand(what), .. } if what.contains("WF_STATE_DIR")),
            "{seen:?}"
        );
    }
    run(&format!("chmod 700 '{}'", closed.display()));
}

#[test]
fn a_state_directory_that_may_not_be_written_is_broken_and_its_fix_opens_it() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let world = World::new();
    std::fs::create_dir(world.state_dir()).unwrap();
    run(&format!("chmod u-w '{}'", world.state_dir().display()));
    let factory = world.factory(&["lint"]);
    let (_, fix) = fix_of(world.state(&factory));
    run(&fix);
    assert!(matches!(world.state(&factory), Stands::Working { .. }));
}

#[test]
fn a_server_entry_is_fixed_by_install_and_a_file_install_refuses_is_left_to_a_person() {
    let world = World::new();
    let factory = world.factory(&["lint"]);
    let server = || only(&super::server::Server, &world.here(&factory));
    assert_eq!(fix_of(server()).1, "x mcp --install");
    let file = world.top().join(".mcp.json");
    std::fs::write(&file, "{,").unwrap();
    let (_, fix) = fix_of(server());
    let (moves, installs) = fix.split_once(" && ").unwrap();
    assert_eq!(installs, "x mcp --install");
    run(moves);
    world.write_the_server();
    assert!(matches!(server(), Stands::Working { .. }));
    std::fs::write(world.top().join("f/mcp.sh"), "stale").unwrap();
    assert!(matches!(
        server(),
        Stands::Broken { fix: Fix::ByHand(what), .. } if what.contains("move it away")
    ));
    std::fs::write(&file, r#"{"mcpServers": {"wf": {"command": "another"}}}"#).unwrap();
    assert!(matches!(
        server(),
        Stands::Broken { fix: Fix::ByHand(what), .. } if what.contains("rename or remove")
    ));
}

#[test]
fn a_missing_program_is_installed_restored_or_made_runnable() {
    let world = World::new();
    let programs = |check: &[&str]| {
        only(
            &super::programs::Programs,
            &world.here(&world.factory(check)),
        )
    };
    let by_hand = |check: &[&str]| match programs(check) {
        Stands::Broken {
            fix: Fix::ByHand(what),
            ..
        } => what,
        other => panic!("{other:?}"),
    };
    assert!(by_hand(&["no-such-lint"]).contains("install no-such-lint"));
    assert!(by_hand(&["./no-such-lint"]).contains("make ./no-such-lint"));
    os::write_program(world.bin().join("apt-get"), "#!/bin/sh\n").unwrap();
    let (_, fix) = fix_of(programs(&["no-such-lint"]));
    assert!(fix.ends_with("apt-get install no-such-lint"), "{fix}");

    let script = world.top().join("lint.sh");
    os::write_program_with_mode(&script, "#!/bin/sh\n", 0o644).unwrap();
    run(&fix_of(programs(&["./lint.sh"])).1);
    assert!(matches!(programs(&["./lint.sh"]), Stands::Working { .. }));
    world.git(&["add", "lint.sh"]);
    std::fs::remove_file(&script).unwrap();
    run(&fix_of(programs(&["./lint.sh"])).1);
    assert!(matches!(programs(&["./lint.sh"]), Stands::Working { .. }));
}

#[test]
fn a_shell_line_is_broken_by_its_missing_program_and_not_by_a_word_of_the_shell() {
    let world = World::new();
    os::write_program(world.bin().join("sh"), "#!/bin/sh\nexec /bin/sh \"$@\"\n").unwrap();
    let programs = |line: &str| {
        only(
            &super::programs::Programs,
            &world.here(&world.factory(&["sh", "-c", line])),
        )
    };
    for line in [
        "test -e x",
        "if true; then lint; fi",
        "lint",
        "cd . && lint",
    ] {
        let seen = programs(line);
        assert!(matches!(seen, Stands::Working { .. }), "{line}: {seen:?}");
    }
    for line in [
        "no-such-lint --all",
        "no-such-lint; true",
        "cd . && no-such-lint",
        "if no-such-lint; then true; fi",
        "A=\"b c\" no-such-lint",
        "lint | no-such-lint",
    ] {
        match programs(line) {
            Stands::Broken { evidence, .. } => assert!(
                evidence.contains("the check lint starts no-such-lint"),
                "{evidence}"
            ),
            seen => panic!("{line}: {seen:?}"),
        }
    }
    for line in [
        "$LINT",
        "(no-such-lint)",
        "PATH=/other no-such-lint",
        "lint && ./made-by-lint",
    ] {
        let why = evidence_of_unknown(programs(line));
        assert!(why.contains("the check lint"), "{line}: {why}");
    }
}

#[test]
fn a_program_after_cd_is_looked_for_in_that_folder() {
    let world = World::new();
    let programs = |line: &str| {
        only(
            &super::programs::Programs,
            &world.here(&world.factory(&["sh", "-c", line])),
        )
    };
    os::write_program(world.bin().join("sh"), "#!/bin/sh\nexec /bin/sh \"$@\"\n").unwrap();
    os::write_program(world.top().join("f/check"), "#!/bin/sh\n").unwrap();
    let there = programs("cd f && ./check");
    assert!(matches!(there, Stands::Working { .. }), "{there:?}");
    for line in ["./check", "cd f && ./no-such-check"] {
        let seen = programs(line);
        assert!(matches!(seen, Stands::Broken { .. }), "{line}: {seen:?}");
    }
}

#[test]
fn a_script_tool_whose_interpreter_cannot_be_told_is_unknown_and_a_compiled_one_needs_none() {
    let world = World::new();
    let factory = world.factory(&["lint"]).script_tools("tools");
    let tools = world.top().join("tools");
    std::fs::create_dir(&tools).unwrap();
    let declared = "description = \"Counts\"\ntime = \"10s\"\n";
    std::fs::write(tools.join("count.toml"), declared).unwrap();
    let script = tools.join("count.sh");
    let programs = || only(&super::programs::Programs, &world.here(&factory));
    for (held, why) in [
        (&b"echo 3\n"[..], "names no interpreter in its first line"),
        (b"", "names no interpreter in its first line"),
        (
            b"#!/usr/bin/env\n",
            "names no interpreter in its first line",
        ),
        (b"#!/bin/\xff\n", "is not text"),
        (b"#!/usr/bin/env -i lint\n", "gives env -i"),
    ] {
        os::write_program(&script, held).unwrap();
        let said = evidence_of_unknown(programs());
        for part in ["the tool count", why] {
            assert!(said.contains(part), "{part}: {said}");
        }
    }
    for held in [&b"\x7fELF\x02\x01"[..], b"#!/usr/bin/env -S lint --all\n"] {
        os::write_program(&script, held).unwrap();
        let seen = programs();
        assert!(matches!(seen, Stands::Working { .. }), "{seen:?}");
    }
    if !rustix::process::geteuid().is_root() {
        os::write_program_with_mode(&script, "#!/bin/sh\n", 0o111).unwrap();
        let said = evidence_of_unknown(programs());
        assert!(said.contains("cannot be read"), "{said}");
    }
}

#[test]
fn a_script_tool_without_its_interpreter_or_left_out_is_broken() {
    let world = World::new();
    let factory = world.factory(&["lint"]).script_tools("tools");
    let tools = world.top().join("tools");
    std::fs::create_dir(&tools).unwrap();
    let declared = "description = \"Counts\"\ntime = \"10s\"\n";
    std::fs::write(tools.join("count.toml"), declared).unwrap();
    std::fs::write(tools.join("gone.toml"), declared).unwrap();
    os::write_program(
        tools.join("count.sh"),
        "#!/usr/bin/env no-such-interpreter\n",
    )
    .unwrap();
    let seen = super::programs::Programs.look(&world.here(&factory));
    let evidence: Vec<&str> = seen
        .iter()
        .map(|stands| match stands {
            Stands::Broken { evidence, .. } => evidence.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(evidence.len(), 2, "{evidence:?}");
    assert!(
        evidence[0].contains("the tool count starts no-such-interpreter"),
        "{evidence:?}"
    );
    assert!(evidence[1].contains("gone.toml"), "{evidence:?}");
}

#[test]
fn a_manager_that_refuses_breaks_jobs_and_one_that_is_silent_leaves_them_unknown() {
    let world = World::new();
    let factory = world.factory(&["lint"]);
    let jobs = |here: &Here<'_>| only(&super::jobs_start::JobsStart, here);
    let silent = Scripted::called(SERVICE_MANAGER);
    silent.unreachable("it gave no answer");
    let why = evidence_of_unknown(jobs(&world.here_with(&factory, silent)));
    assert!(why.contains("it gave no answer"), "{why}");

    let refusing = world.dir.path().join("refusing");
    os::write_program(&refusing, "#!/bin/sh\necho no bus >&2\nexit 1\n").unwrap();
    let mut here = world.here(&factory);
    here.runner = Ok(Arc::new(os::Systemd::new().with_systemctl(refusing)));
    let (evidence, fix) = fix_of(jobs(&here));
    assert!(evidence.contains("no bus"), "{evidence}");
    assert_eq!(fix, "loginctl enable-linger");

    let here = world.here(&factory);
    std::fs::write(&here.machine_file, "slots = 3").unwrap();
    run(&fix_of(jobs(&here)).1);
    assert!(matches!(jobs(&here), Stands::Working { .. }));
}

#[test]
fn a_slot_nobody_gave_a_number_is_named_until_the_factory_or_the_machine_gives_it_one() {
    let world = World::new();
    let asks = |factory: Factory| {
        let check = factory.owner_checks[0].clone();
        let mut render = lane::Run::from(&check.run);
        render.name = String::from("render");
        render.slots = vec![String::from("kiln")];
        factory.operator_job(render)
    };
    let look = |factory: &Factory| super::jobs_start::JobsStart.look(&world.here(factory));
    let unlimited = asks(world.factory(&["lint"]));
    let seen = look(&unlimited);
    assert_eq!(seen.len(), 2, "{seen:?}");
    let said = evidence_of_unknown(seen[1].clone());
    assert!(said.contains(".slot(\"kiln\", 1)"), "{said}");
    assert!(said.contains("x machine set slots.kiln 1"), "{said}");
    assert_eq!(
        look(&asks(world.factory(&["lint"]).slot("kiln", 1))).len(),
        1
    );
    std::fs::write(world.here(&unlimited).machine_file, "[slots]\nkiln = 1\n").unwrap();
    assert_eq!(look(&unlimited).len(), 1);
}

#[test]
fn hooks_that_ask_the_factory_nothing_are_told_and_half_of_them_is_broken() {
    let world = World::new();
    let factory = world.factory(&["lint"]);
    let hooks = || only(&super::hooks::Hooks, &world.here(&factory));
    let none = evidence_of_unknown(hooks());
    assert!(none.contains("mcp --install"), "{none}");
    world.write_the_server();
    assert!(matches!(hooks(), Stands::Working { .. }), "{:?}", hooks());

    let settings = world.top().join(crate::install::CLAUDE_SETTINGS);
    let launcher = world.top().join("f").join(crate::install::HOOK_LAUNCHER);
    let written = std::fs::read(&settings).unwrap();
    std::fs::remove_file(&settings).unwrap();
    let (evidence, fix) = fix_of(hooks());
    assert!(evidence.contains("does not ask it"), "{evidence}");
    assert!(fix.contains("mcp --install"), "{fix}");

    std::fs::write(&settings, written).unwrap();
    std::fs::remove_file(&launcher).unwrap();
    let (evidence, _) = fix_of(hooks());
    assert!(evidence.contains("which is missing"), "{evidence}");

    world.write_the_server();
    assert!(matches!(hooks(), Stands::Working { .. }), "{:?}", hooks());
}

#[test]
fn a_harness_on_the_path_is_judged_by_its_program_and_its_entries_alone() {
    let world = World::new();
    let factory = world.factory(&["lint"]).installed_as("lantern");
    let look = |finding: &dyn Finding| only(finding, &world.here(&factory));
    let (evidence, fix) = fix_of(look(&super::server::Server));
    assert!(evidence.contains(".mcp.json"), "{evidence}");
    assert!(fix.contains("mcp --install"), "{fix}");
    factory.set_up(&world.top()).unwrap();
    match look(&super::server::Server) {
        Stands::Broken {
            evidence,
            fix: Fix::ByHand(what),
        } => {
            assert!(evidence.contains("not on the PATH"), "{evidence}");
            assert!(what.contains("install lantern"), "{what}");
        }
        other => panic!("{other:?}"),
    }
    os::write_program(
        world.bin().join("lantern"),
        "#!/bin/sh\necho lantern was started >&2\n",
    )
    .unwrap();
    match look(&super::session::Session) {
        Stands::Broken { evidence, .. } | Stands::Unknown { evidence } => {
            assert!(evidence.contains("lantern was started"), "{evidence}");
        }
        other @ Stands::Working { .. } => panic!("{other:?}"),
    }
    match look(&super::server::Server) {
        Stands::Working { evidence } => {
            assert!(evidence.contains("not started from a shell"), "{evidence}");
        }
        other => panic!("{other:?}"),
    }
    for finding in [
        &super::server::Server as &dyn Finding,
        &super::hooks::Hooks,
        &super::checkout::Checkout,
    ] {
        assert!(
            matches!(look(finding), Stands::Working { .. }),
            "{:?}",
            look(finding)
        );
    }
}

#[test]
fn gh_is_looked_at_only_where_the_factory_uses_it() {
    let world = World::new();
    let plain = world.factory(&["lint"]);
    let github = super::github::GitHub;
    assert_eq!(github.look(&world.here(&plain)), []);
    let program = world.bin().join("gh");
    let uses = world
        .factory(&["lint"])
        .needs_github_sign_in()
        .gh(lane::Gh {
            program: program.clone(),
            ..lane::Gh::on(crate::SystemClock)
        });
    let seen = || only(&github, &world.here(&uses));
    assert!(matches!(seen(), Stands::Broken { .. }));
    os::write_program(&program, "#!/bin/sh\nexit 1\n").unwrap();
    assert_eq!(fix_of(seen()).1, "gh auth login --hostname github.com");
    os::write_program(&program, "#!/bin/sh\nexit 0\n").unwrap();
    assert!(matches!(seen(), Stands::Working { .. }));
}

#[test]
fn what_cannot_be_found_out_is_unknown_and_never_working() {
    let world = World::new();
    let factory = world.factory(&["lint"]).needs_github_sign_in();
    let mut here = world.here(&factory);
    here.top = None;
    here.state_dir = Err(String::from("git gave no answer"));
    here.path = None;
    for shown in Diagnosis::by(&FINDINGS[1..5], &here).findings {
        let why = evidence_of_unknown(shown.stands);
        assert!(!why.is_empty(), "{}", shown.about);
    }
    for shown in Diagnosis::by(&FINDINGS[7..], &here).findings {
        evidence_of_unknown(shown.stands);
    }
    let unsaid = Factory::new("x");
    let why = evidence_of_unknown(only(&super::server::Server, &world.here(&unsaid)));
    assert!(why.contains("add .built_from("), "{why}");
}

#[test]
fn a_git_too_old_for_lanes_is_broken_where_there_are_lanes_and_one_too_old_for_wf_everywhere() {
    let world = World::new();
    let path = world.bin().display().to_string();
    let with_lanes = world.factory(&["lint"]);
    let without = Factory::plain_wf().env("PATH", &path);
    let seen = |factory: &Factory, version: &str| {
        world.has_git(version);
        only(&super::git::Git, &world.here(factory))
    };
    let by_hand = |stands: Stands| match stands {
        Stands::Broken {
            evidence,
            fix: Fix::ByHand(what),
        } => (evidence, what),
        other => panic!("{other:?}"),
    };

    for version in ["2.34.1", "2.39.5"] {
        let (evidence, fix) = by_hand(seen(&with_lanes, version));
        for part in [
            &*format!("git is {version}"),
            "need git 2.40 or newer",
            "Setup, trust and checks work without it",
        ] {
            assert!(evidence.contains(part), "{part}: {evidence}");
        }
        assert_eq!(fix, "install git 2.40 or newer");
    }
    match seen(&without, "2.34.1") {
        Stands::Working { evidence } => {
            assert!(evidence.contains("need git 2.40 or newer"), "{evidence}");
            assert!(evidence.contains("has no lanes"), "{evidence}");
        }
        other => panic!("{other:?}"),
    }
    for factory in [&with_lanes, &without] {
        assert_eq!(seen(factory, "2.40.0"), Stands::working("2.40.0"));
    }
    let (evidence, fix) = by_hand(seen(&with_lanes, "2.33.8"));
    for part in [
        "git is 2.33.8",
        "merges need git 2.40 or newer",
        "Setup, trust and checks need git 2.34 or newer",
    ] {
        assert!(evidence.contains(part), "{part}: {evidence}");
    }
    assert_eq!(
        fix, "install git 2.40 or newer",
        "up still refuses a factory with lanes on git 2.34"
    );
    let (evidence, fix) = by_hand(seen(&without, "2.33.8"));
    assert!(evidence.contains("needs git 2.34 or newer"), "{evidence}");
    assert_eq!(fix, "install git 2.34 or newer");
    std::fs::remove_file(world.bin().join("git")).unwrap();
    evidence_of_unknown(only(&super::git::Git, &world.here(&with_lanes)));
}

struct Panics;

impl Finding for Panics {
    fn about(&self) -> &'static str {
        "a lamp"
    }

    fn look(&self, _: &Here<'_>) -> Vec<Stands> {
        panic!("the lamp fell")
    }
}

#[test]
fn a_finding_that_panics_is_unknown_and_the_next_is_still_looked_at() {
    let world = World::new();
    let factory = world.factory(&["lint"]);
    let found = Diagnosis::by(
        &[&Panics, &super::checkout::Checkout],
        &world.here(&factory),
    );
    assert_eq!(found.findings.len(), 2);
    assert!(!found.works);
    assert_eq!(found.exit_code(), std::process::ExitCode::SUCCESS);
    let said = found.human();
    assert!(said.contains("unknown  a lamp: "), "{said}");
    assert!(said.contains("the lamp fell"), "{said}");
    assert!(said.contains("working  checkout: "), "{said}");
}

fn filled(command: &Command, own: &[String]) -> Vec<Command> {
    let path = || PathBuf::from("/a folder/it");
    let text = || String::from("it");
    vec![match command {
        Command::Own(_) => Command::Own(own.to_vec()),
        Command::MakeARepository => Command::MakeARepository,
        Command::KeepTheUsersManagerRunning => Command::KeepTheUsersManagerRunning,
        Command::RestoreFile { .. } => Command::RestoreFile {
            top: path(),
            file: text(),
        },
        Command::Pull { .. } => Command::Pull {
            top: path(),
            remote: text(),
            branch: text(),
        },
        Command::MoveAside { .. } => Command::MoveAside {
            from: path(),
            to: path(),
            then: Some(own.to_vec()),
        },
        Command::MoveIntoANewFolder { .. } => Command::MoveIntoANewFolder {
            files: vec![path()],
            folder: path(),
        },
        Command::InstallWf { .. } => Command::InstallWf {
            install: store::install_wf(""),
        },
        Command::LetTheOwnerWrite(_) => Command::LetTheOwnerWrite(path()),
        Command::GiveTo { .. } => Command::GiveTo {
            user: 1,
            path: path(),
        },
        Command::MakeFor { .. } => Command::MakeFor {
            user: 1,
            folder: path(),
        },
        Command::MakeRunnable(_) => Command::MakeRunnable(path()),
        Command::SignInToGitHub { .. } => Command::SignInToGitHub { host: text() },
        Command::InstallProgram { .. } => {
            return PackageManager::iter()
                .flat_map(|with| {
                    [false, true].map(|as_root| Command::InstallProgram {
                        with,
                        as_root,
                        program: text(),
                    })
                })
                .collect();
        }
    }]
}

const EXIST_OUTSIDE: [&str; 17] = [
    "apk add ",
    "apt-get install ",
    "brew install ",
    "cargo install --git ",
    "chmod ",
    "chown -R ",
    "dnf install ",
    "gh auth login --hostname ",
    "git init",
    "git -C /a folder/it pull ",
    "git -C /a folder/it restore -- ",
    "install -d -o ",
    "loginctl enable-linger",
    "mkdir -- ",
    "mv -- ",
    "pacman -S ",
    "zypper install ",
];

#[test]
fn every_fix_is_a_command_that_exists_and_a_line_the_shell_reads() {
    let factory = Factory::new("x");
    for own in OwnCommand::iter() {
        let own: Vec<String> = ["x", "--state-dir", "/a folder/it"]
            .iter()
            .chain(own.words())
            .map(|word| (*word).to_owned())
            .collect();
        for command in Command::iter().flat_map(|command| filled(&command, &own)) {
            let line = command.to_string();
            run(&format!("sh -n <<'END'\n{line}\nEND"));
            for step in command.steps() {
                if step.first().is_some_and(|program| program == "x") {
                    let read = factory.read_words(&step[1..]);
                    assert!(read.is_ok(), "{line}: {}", read.unwrap_err());
                    continue;
                }
                let step = step.strip_prefix(&[String::from("sudo")]).unwrap_or(&step);
                let said = step.join(" ");
                let exists = EXIST_OUTSIDE.iter().any(|known| said.starts_with(known));
                assert!(
                    exists,
                    "{line}: name it in EXIST_OUTSIDE once you know it exists"
                );
            }
        }
    }
}
