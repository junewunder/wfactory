#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use os::write_program;
use serde_json::Value;
use test_services::command_in_world;

const SSH: &str = r#"#!/bin/sh
printf '%s\n' "$@" > "$HOME/ssh-was-given"
for line; do :; done
HOME="$HOME/there" exec sh -c "cd && $line"
"#;

const SSH_THAT_CANNOT_CONNECT: &str = r#"#!/bin/sh
echo 'ssh: connect to host den.example port 22: No route to host' >&2
exit 255
"#;

const RECORDS: &str = r#"#!/bin/sh
pwd > "$HOME/ran-in"
printf '%s\0' "$@" > "$HOME/arguments"
"#;

struct World {
    home: tempfile::TempDir,
}

impl World {
    fn new(ssh: &str) -> World {
        let world = World {
            home: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.home.path().join("bin")).unwrap();
        std::fs::create_dir_all(world.home.path().join("there/the checkout")).unwrap();
        write_program(world.home.path().join("bin/ssh"), ssh).unwrap();
        world
    }

    fn with_den_running(ssh: &str, program: &str) -> World {
        let world = World::new(ssh);
        write_program(world.home.path().join("there/the factory"), program).unwrap();
        let added = world.toy(&[
            "hosts",
            "add",
            "den",
            "--ssh",
            "me@den.example",
            "--checkout",
            "~/the checkout",
            "--program",
            "~/the factory",
        ]);
        assert!(added.status.success(), "{added:?}");
        world
    }

    fn command(&self, args: &[impl AsRef<OsStr>]) -> Command {
        let home = self.home.path();
        let mut command = command_in_world(env!("CARGO_BIN_EXE_toy"), home);
        command
            .args(args)
            .current_dir(home)
            .env("HOME", home)
            .env("PATH", format!("{}/bin:/usr/bin:/bin", home.display()))
            .env("WF_STATE_DIR", home.join("state"))
            .env_remove("XDG_CONFIG_HOME");
        command
    }

    fn toy(&self, args: &[impl AsRef<OsStr>]) -> Output {
        self.command(args).output().unwrap()
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.home.path().join(file)).unwrap()
    }

    fn started_ssh(&self) -> bool {
        self.home.path().join("ssh-was-given").exists()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn this_machine() -> String {
    let named = Command::new("uname").arg("-n").output().unwrap();
    text(&named.stdout).trim().to_owned()
}

#[test]
fn arguments_arrive_on_the_other_machine_as_they_were_given() {
    let world = World::with_den_running(SSH, RECORDS);
    let given = [
        "tracker",
        "note",
        "a b  c",
        r#"it's "quoted" and '"both"'"#,
        "two\nlines\n",
        "-x",
        "--note=--machine",
        "$HOME `id` $(id) \\ * ~ ! ; & |",
        "",
        "ünï",
        "--",
        "--machine",
        "attic",
    ];
    let mut args = given.to_vec();
    args.splice(2..2, ["--machine", "den"]);
    let ran = world.toy(&args);
    assert!(ran.status.success(), "{ran:?}");
    let arrived = world.read("there/arguments");
    let arrived: Vec<&str> = arrived.strip_suffix('\0').unwrap().split('\0').collect();
    assert_eq!(arrived, given);
    let ran_in = world.read("there/ran-in");
    assert!(ran_in.ends_with("/there/the checkout\n"), "{ran_in}");
    let ssh_was_given = world.read("ssh-was-given");
    assert!(
        ssh_was_given.contains("BatchMode=yes\n")
            && ssh_was_given.contains("\n--\nme@den.example\ncd "),
        "{ssh_was_given}"
    );
}

#[test]
fn input_output_and_exit_code_pass_through_as_they_are() {
    let world = World::with_den_running(
        SSH,
        "#!/bin/sh\ncat\nprintf '{\"a\":  1}\\r\\n\\377\\000no newline'\nprintf 'why' >&2\nexit 3\n",
    );
    let mut child = world
        .command(&["--machine=den", "status", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"typed here\n").unwrap();
    let ran = child.wait_with_output().unwrap();
    assert_eq!(ran.status.code(), Some(3));
    assert_eq!(ran.stdout, b"typed here\n{\"a\":  1}\r\n\xff\x00no newline");
    assert_eq!(text(&ran.stderr), "why");
}

#[test]
fn a_machine_that_ssh_cannot_reach_is_said_not_to_answer() {
    let world = World::with_den_running(SSH_THAT_CANNOT_CONNECT, RECORDS);
    let ran = world.toy(&["status", "--machine", "den"]);
    assert_eq!(ran.status.code(), Some(255));
    let said = text(&ran.stderr);
    assert!(said.contains("No route to host"), "{said}");
    assert!(said.contains("den did not answer"), "{said}");
}

#[test]
fn the_name_of_this_machine_runs_the_command_here_without_ssh() {
    let world = World::new(SSH);
    let name = this_machine();
    let here = world.toy(&["state-dir", "--machine", &name]);
    assert!(here.status.success(), "{here:?}");
    assert_eq!(here.stdout, world.toy(&["state-dir"]).stdout);
    assert!(!world.started_ssh());
    let refused = world.toy(&[
        "hosts",
        "add",
        &name,
        "--checkout",
        "/a",
        "--program",
        "toy",
    ]);
    assert!(!refused.status.success());
    assert!(
        text(&refused.stderr).contains("is this machine"),
        "{refused:?}"
    );
}

#[test]
fn an_option_the_wf_there_does_not_know_gets_that_ones_own_message() {
    let program = format!("#!/bin/sh\nexec '{}' \"$@\"\n", env!("CARGO_BIN_EXE_toy"));
    let world = World::with_den_running(SSH, &program);
    let there = world.toy(&["status", "--from-the-future", "--machine", "den"]);
    let own = world.toy(&["status", "--from-the-future"]);
    assert!(world.started_ssh());
    assert_eq!(there.status.code(), Some(2));
    assert!(
        text(&there.stderr).contains("--from-the-future"),
        "{there:?}"
    );
    assert_eq!(there.stderr, own.stderr);
}

#[test]
fn a_machine_named_twice_or_not_known_runs_nothing() {
    let world = World::with_den_running(SSH, RECORDS);
    for (args, why) in [
        (
            &["--machine", "den", "state-dir", "--machine", "attic"][..],
            "give --machine once",
        ),
        (&["state-dir", "--machine", "attic"], "no machine is named"),
        (&["state-dir", "--machine"], "a value is required"),
    ] {
        let refused = world.toy(args);
        assert!(!refused.status.success(), "{args:?}");
        assert!(refused.stdout.is_empty(), "{refused:?}");
        assert!(text(&refused.stderr).contains(why), "{refused:?}");
    }
    assert!(!world.started_ssh());
}

#[test]
fn hosts_lists_what_was_added_and_forgets_what_was_removed() {
    let world = World::with_den_running(SSH, RECORDS);
    let listed = |world: &World| -> Value {
        let listed = world.toy(&["hosts", "list", "--json"]);
        assert!(listed.status.success(), "{listed:?}");
        serde_json::from_slice(&listed.stdout).unwrap()
    };
    let before = listed(&world);
    assert_eq!(before["this_machine"], this_machine());
    assert_eq!(
        before["machines"],
        serde_json::json!([{
            "name": "den",
            "ssh": "me@den.example",
            "checkout": "~/the checkout",
            "program": "~/the factory",
        }])
    );
    assert!(Path::new(&world.home.path().join(".config/wf/hosts.toml")).is_file());
    let removed = world.toy(&["hosts", "remove", "den"]);
    assert!(removed.status.success(), "{removed:?}");
    assert_eq!(listed(&world)["machines"], serde_json::json!([]));
}
