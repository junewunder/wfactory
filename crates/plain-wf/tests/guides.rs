#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use serde_json::json;
use test_services::command_in_world;

const GUIDE: &str =
    "+++\ncue = \"About the lamps\"\npaths = [\"lamps/**\"]\n+++\nMind the lamps.\n";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn holding(file: &str) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["guides", "lamps"] {
            std::fs::create_dir_all(world.repo().join(folder)).unwrap();
        }
        let made = world.command("git", &["init", "-q", "-b", "main"]).output();
        assert!(made.unwrap().status.success());
        world.put(".gitignore", ".wf\n");
        world.put("guides/lamps.md", GUIDE);
        world.put("lamps/one", "lit\n");
        world.put("wf.toml", file);
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn put(&self, file: &str, text: &str) {
        std::fs::write(self.repo().join(file), text).unwrap();
    }

    fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(program, self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.dir.path());
        let of_a_session = ["WF_STATE_DIR", "WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"];
        for name in of_a_session.iter().chain(wf::SET_BY_AN_AGENT_APP) {
            command.env_remove(name);
        }
        command
    }

    fn wf(&self, args: &[&str]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_wf"), args);
        command.stdin(Stdio::null()).output().unwrap()
    }

    fn accepts(&self) {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
        let master = openpt(flags).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let screen = || {
            let mut options = File::options();
            options.read(true).write(true);
            options.open(name.to_str().unwrap()).unwrap()
        };
        let mut person = File::from(master);
        let mut command = self.command(env!("CARGO_BIN_EXE_wf"), &["trust"]);
        command.stdin(screen()).stdout(screen()).stderr(screen());
        let mut child = command.spawn().unwrap();
        drop(command);
        writeln!(person, "yes").unwrap();
        let mut shown = Vec::new();
        let _fails_once_the_last_screen_closed = person.read_to_end(&mut shown);
        assert!(
            child.wait().unwrap().success(),
            "{}",
            String::from_utf8_lossy(&shown)
        );
    }

    fn hears_after_an_edit(&self, session: &str) -> String {
        let input = json!({
            "session_id": session,
            "cwd": self.repo(),
            "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "tool_input": {"file_path": self.repo().join("lamps/one")},
        });
        let mut command = self.command(env!("CARGO_BIN_EXE_wf"), &["hook", "claude-code"]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let ran = child.wait_with_output().unwrap();
        assert_eq!(ran.status.code(), Some(0), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }
}

#[test]
fn a_guide_reaches_a_session_of_plain_wf_where_the_accepted_file_switches_guides_on() {
    let world = World::holding("format = 1\nguides = true\n");
    assert_eq!(world.hears_after_an_edit("held-back"), "");
    world.accepts();
    let tries = Cell::new(0);
    let heard = RefCell::new(String::new());
    test_services::until("a hook to answer within its half second", || {
        tries.set(tries.get() + 1);
        heard.replace(world.hears_after_an_edit(&format!("session-{}", tries.get())));
        !heard.borrow().is_empty()
    });
    let heard = heard.into_inner();
    assert!(heard.contains("Mind the lamps."), "{heard}");
    let listed = world.wf(&["guides", "list"]);
    let listed = String::from_utf8(listed.stdout).unwrap();
    assert!(listed.contains("About the lamps"), "{listed}");
}

#[test]
fn plain_wf_gives_no_guide_without_the_line_that_switches_them_on() {
    for file in ["format = 1\n", "format = 1\nguides = false\n"] {
        let world = World::holding(file);
        world.accepts();
        assert_eq!(world.hears_after_an_edit("s1"), "");
        let listed = world.wf(&["guides", "list"]);
        assert_eq!(listed.status.code(), Some(2), "{listed:?}");
    }
}
