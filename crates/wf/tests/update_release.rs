#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use test_services::command_in_world;

const WF: &str = env!("CARGO_BIN_EXE_wf-without-guides");
const THIS_VERSION: &str = env!("CARGO_PKG_VERSION");
const SYSTEMS: [&str; 4] = [
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-musl",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-musl",
];
const LINT: &str =
    "format = 1 # ours\n\n# fast\n[check.lint]\ncommand = \"touch ran\"\ntime = \"1m\"\n";
const PASSES_ON: &str = "exec \"$WF\" \"$@\"";

fn this_system() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        other => panic!("wf is packed for no system such as {other:?}"),
    }
}

fn said_by_this_wf(after: &str) -> i64 {
    let world = tempfile::tempdir().unwrap();
    let said = command_in_world(WF, world.path())
        .arg("--version")
        .output()
        .unwrap();
    let said = String::from_utf8(said.stdout).unwrap();
    let (_, number) = said.split_once(after).unwrap();
    let digits: String = number.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap()
}

fn latest_note() -> i64 {
    said_by_this_wf(", change note ")
}

fn newest_schema() -> i64 {
    said_by_this_wf("(store schema ")
}

struct Released {
    version: &'static str,
    note: i64,
    schema: i64,
    answers: String,
}

impl Released {
    fn new(version: &'static str) -> Released {
        Released {
            version,
            note: latest_note(),
            schema: newest_schema(),
            answers: String::from(PASSES_ON),
        }
    }

    fn program(&self) -> String {
        format!(
            "#!/bin/sh\nWF='{WF}'\nif [ \"$1\" = --version ]; then\n  echo 'wf wfactory {} abc (store schema {}), change note {}'\n  exit 0\nfi\n{}\n",
            self.version, self.schema, self.note, self.answers
        )
    }
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn with_the_old_wf_pinned() -> World {
        World::with_a_wf_pinned("0.1.0")
    }

    fn with_a_wf_pinned(version: &'static str) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        let made = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.repo())
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::write(world.file(), LINT).unwrap();
        let sums = world.releases(&Released {
            note: latest_note() - 2,
            ..Released::new(version)
        });
        let written = world.wf(&["write-launcher", sums.to_str().unwrap()]);
        assert!(written.status.success(), "{written:?}");
        let script = world.launcher().replace(
            "https://github.com/junewunder/wfactory/releases/download",
            &format!("file://{}", world.page().join("download").display()),
        );
        std::fs::write(world.repo().join("wf.sh"), script).unwrap();
        world
    }

    fn with_two_newer_released() -> World {
        let world = World::with_the_old_wf_pinned();
        world.releases(&Released {
            note: latest_note() - 1,
            ..Released::new("0.2.0")
        });
        world.releases_as_newest(&Released::new("0.3.0"));
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn page(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("releases")
    }

    fn file(&self) -> PathBuf {
        self.repo().join("wf.toml")
    }

    fn launcher(&self) -> String {
        std::fs::read_to_string(self.repo().join("wf.sh")).unwrap()
    }

    fn releases(&self, released: &Released) -> PathBuf {
        self.releases_for(released, &SYSTEMS)
    }

    fn releases_for(&self, released: &Released, systems: &[&str]) -> PathBuf {
        let version = released.version;
        let folder = self.page().join(format!("download/v{version}"));
        std::fs::create_dir_all(&folder).unwrap();
        let mut sums = String::new();
        for system in systems {
            let name = format!("wf-{version}-{system}");
            let archive = folder.join(format!("{name}.tar.gz"));
            if *system == this_system() {
                let unpacked = self.dir.path().join("unpacked");
                os::write_program(unpacked.join(&name).join("wf"), released.program()).unwrap();
                let packed = Command::new("tar")
                    .arg("-czf")
                    .arg(&archive)
                    .arg(&name)
                    .current_dir(unpacked)
                    .status()
                    .unwrap();
                assert!(packed.success());
            } else {
                std::fs::write(&archive, format!("made for {system}, {version}")).unwrap();
            }
            let checksum = Sha256::digest(std::fs::read(&archive).unwrap());
            sums.push_str(&format!("{checksum:x}  {name}.tar.gz\n"));
        }
        let listed = folder.join("SHA256SUMS");
        std::fs::write(&listed, sums).unwrap();
        listed
    }

    fn is_the_newest(&self, listed: &Path) {
        let latest = self.page().join("latest/download");
        std::fs::create_dir_all(&latest).unwrap();
        std::fs::copy(listed, latest.join("SHA256SUMS")).unwrap();
    }

    fn releases_as_newest(&self, released: &Released) {
        self.is_the_newest(&self.releases(released));
    }

    fn wf(&self, args: &[&str]) -> Output {
        command_in_world(WF, self.dir.path())
            .args(args)
            .current_dir(self.repo())
            .env("XDG_CACHE_HOME", self.dir.path().join("cache"))
            .env_remove("WF_RELEASES")
            .env_remove("WF_STATE_DIR")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn answers(&self, args: &[&str]) -> Value {
        let ran = self.wf(&[&["--json"], args].concat());
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    }

    fn assert_pins(&self, version: &str) {
        let script = self.launcher();
        let sums = self.page().join(format!("download/v{version}/SHA256SUMS"));
        let mut held = vec![
            format!("version={version}"),
            format!(
                "releases='file://{}'",
                self.page().join("download").display()
            ),
        ];
        let sums = std::fs::read_to_string(sums).unwrap();
        held.extend(sums.lines().map(|line| {
            let (checksum, archive) = line.split_once("  ").unwrap();
            let system = archive
                .strip_prefix(&format!("wf-{version}-"))
                .and_then(|rest| rest.strip_suffix(".tar.gz"))
                .unwrap();
            format!("  {system}) echo {checksum} ;;")
        }));
        assert_eq!(held.len(), 2 + SYSTEMS.len());
        for line in held {
            assert!(script.lines().any(|of| of == line), "{line}: {script}");
        }
    }

    fn assert_refuses_and_writes_nothing(&self, args: &[&str], whys: &[&str]) {
        let files = || {
            (
                self.launcher(),
                std::fs::read_to_string(self.file()).unwrap(),
            )
        };
        let before = files();
        let ran = self.wf(args);
        assert_eq!(ran.status.code(), Some(1), "{ran:?}");
        let said = [ran.stdout, ran.stderr].concat();
        let said = String::from_utf8(said).unwrap();
        for why in whys {
            assert!(said.contains(why), "{why}: {said}");
        }
        assert_eq!(files(), before);
    }
}

fn numbers(answer: &Value) -> Vec<i64> {
    let notes = answer["notes"].as_array().unwrap().iter();
    notes.map(|note| note["number"].as_i64().unwrap()).collect()
}

#[test]
fn the_newest_of_two_is_pinned_for_every_system_and_the_notes_in_between_are_shown() {
    let world = World::with_two_newer_released();
    let checked = world.answers(&["update", "--check"]);
    assert_eq!(
        checked,
        json!({"answer": "checked", "pinned": "0.1.0", "newest": "0.3.0", "stands": "behind"})
    );
    world.assert_pins("0.1.0");
    assert!(!world.dir.path().join("cache").exists());

    let moved = world.answers(&["update"]);
    assert_eq!(moved["answer"], "moved");
    assert_eq!(moved["systems"], json!(SYSTEMS));
    assert_eq!(numbers(&moved), [latest_note() - 1, latest_note()]);
    world.assert_pins("0.3.0");
    assert_eq!(std::fs::read_to_string(world.file()).unwrap(), LINT);
    assert!(!world.repo().join("ran").exists());
    assert!(!world.repo().join(".wf").exists());

    let again = world.answers(&["update"]);
    assert_eq!(again["answer"], "nothing_to_move");
    assert_eq!(
        world.answers(&["update", "--check"])["stands"],
        json!("newest")
    );
}

#[test]
fn the_release_that_is_named_is_pinned_and_update_alone_never_goes_back() {
    let world = World::with_two_newer_released();
    world.assert_refuses_and_writes_nothing(&["update", "--to", "0.9.0"], &["v0.9.0/SHA256SUMS"]);
    world.assert_refuses_and_writes_nothing(&["update", "--to", "../x"], &["no version of wf"]);
    let ran = world.wf(&["update", "--to", "v0.2.0"]);
    assert!(ran.status.success(), "{ran:?}");
    let said = String::from_utf8(ran.stdout).unwrap();
    assert!(
        said.starts_with(&format!("Change note {}\n", latest_note() - 1)),
        "{said}"
    );
    assert!(said.contains("now pins wf 0.2.0"), "{said}");
    world.assert_pins("0.2.0");

    let page = world.page();
    world.is_the_newest(&page.join("download/v0.1.0/SHA256SUMS"));
    assert_eq!(world.answers(&["update", "--check"])["stands"], "ahead");
    assert_eq!(world.answers(&["update"])["answer"], "nothing_to_move");
    world.assert_pins("0.2.0");
    world.answers(&["update", "--to", "0.1.0"]);
    world.assert_pins("0.1.0");
}

#[test]
fn a_file_the_new_wf_refuses_leaves_everything_and_its_reasons_are_printed() {
    let world = World::with_two_newer_released();
    std::fs::write(
        world.file(),
        "format = 1\n[check.lint]\ncommand = \"true\"\ntime = 5\n[job.sweep]\ntime = \"1m\"\n",
    )
    .unwrap();
    let whys = [
        "wf.toml:4: check.lint.time: ",
        "wf.toml:5: job.sweep.command: ",
        "What to do:",
        "nothing was written",
    ];
    world.assert_refuses_and_writes_nothing(&["update"], &whys);
    let refused = world.wf(&["--json", "update"]);
    let refused: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(refused["answer"], "refused");
}

#[test]
fn a_key_the_new_wf_renamed_is_changed_in_the_file() {
    let world = World::with_the_old_wf_pinned();
    let newer = LINT.replace("time =", "limit =");
    let rewritten = json!({
        "text": newer,
        "renamed": [{"from": "check.lint.time", "to": "check.lint.limit"}],
    });
    std::fs::write(world.dir.path().join("rewritten"), rewritten.to_string()).unwrap();
    let rewritten = world.dir.path().join("rewritten");
    world.releases_as_newest(&Released {
        answers: format!(
            "said=$(\"$WF\" \"$@\") || exit 1\nprintf '%s' \"${{said%null\\}}}}\"\ncat '{}'\necho '}}'",
            rewritten.display()
        ),
        ..Released::new("0.3.0")
    });
    let ran = world.wf(&["update"]);
    assert!(ran.status.success(), "{ran:?}");
    let said = String::from_utf8(ran.stdout).unwrap();
    assert!(
        said.contains("renamed check.lint.time to check.lint.limit"),
        "{said}"
    );
    assert_eq!(std::fs::read_to_string(world.file()).unwrap(), newer);
    world.assert_pins("0.3.0");
}

const WITHOUT_A_COMMAND: &str = "\n[tool.find]\ndescription = \"Find a word\"\ntime = \"1s\"\n";

#[test]
fn a_tool_only_the_new_wf_leaves_out_is_named_and_nothing_is_written() {
    let world = World::with_the_old_wf_pinned();
    let whole = format!("{LINT}{WITHOUT_A_COMMAND}command = \"./find.sh\"\n");
    std::fs::write(world.file(), whole).unwrap();
    let as_the_new_wf_reads_it = world.dir.path().join("wf.toml");
    std::fs::write(
        &as_the_new_wf_reads_it,
        format!("{LINT}{WITHOUT_A_COMMAND}"),
    )
    .unwrap();
    world.releases_as_newest(&Released {
        answers: format!(
            "exec \"$WF\" \"$1\" \"$2\" \"$3\" \"$4\" \"$5\" \"$6\" \"$7\" --harness-file '{}'",
            as_the_new_wf_reads_it.display()
        ),
        ..Released::new("0.3.0")
    });
    let whys = [
        "the tool find: wf.toml:8: tool.find.command: ",
        "would leave out",
        "nothing was written",
        "still pins wf 0.1.0",
    ];
    world.assert_refuses_and_writes_nothing(&["update"], &whys);
    let refused = world.wf(&["--json", "update"]);
    let refused: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(refused["answer"], "would_lose_tools");
    assert_eq!(refused["lost"][0]["what"], "the tool find");
}

#[test]
fn a_tool_left_out_already_does_not_hold_the_move_back_and_is_named() {
    let world = World::with_two_newer_released();
    std::fs::write(world.file(), format!("{LINT}{WITHOUT_A_COMMAND}")).unwrap();
    let ran = world.wf(&["update"]);
    assert!(ran.status.success(), "{ran:?}");
    let said = String::from_utf8(ran.stdout).unwrap();
    let told = "still left out with wf 0.3.0, as before the move:\nthe tool find: wf.toml:8: ";
    assert!(said.contains(told), "{said}");
    world.assert_pins("0.3.0");
}

#[test]
fn a_wf_that_cannot_open_this_repositorys_state_is_refused_with_the_reason() {
    let world = World::with_a_wf_pinned(THIS_VERSION);
    world.releases(&Released {
        schema: newest_schema() - 1,
        ..Released::new("0.0.9")
    });
    world.answers(&["tracker", "add", "a lamp"]);
    let needs = format!("at store schema {}", newest_schema());
    let whys = [
        needs.as_str(),
        "wf 0.0.9 opens none after",
        "nothing was written",
    ];
    world.assert_refuses_and_writes_nothing(&["update", "--to", "0.0.9"], &whys);
    std::fs::remove_dir_all(world.repo().join(".wf")).unwrap();
    world.answers(&["update", "--to", "0.0.9"]);
    world.assert_pins("0.0.9");
}

#[test]
fn a_release_that_lacks_a_system_of_the_launcher_is_refused_and_so_is_a_changed_archive() {
    let world = World::with_two_newer_released();
    let only_here = world.releases_for(&Released::new("0.4.0"), &[this_system()]);
    world.is_the_newest(&only_here);
    let missing = SYSTEMS.into_iter().find(|it| *it != this_system()).unwrap();
    world.assert_refuses_and_writes_nothing(&["update"], &[missing, "write-launcher"]);

    let archive = format!("download/v0.3.0/wf-0.3.0-{}.tar.gz", this_system());
    std::fs::write(world.page().join(archive), "another program").unwrap();
    world.assert_refuses_and_writes_nothing(&["update", "--to", "0.3.0"], &["its checksum is"]);
}

#[test]
fn without_a_launcher_of_wfs_update_says_what_to_write_and_queue_needs_a_crate() {
    let world = World::with_two_newer_released();
    world.assert_refuses_and_writes_nothing(&["update", "--queue"], &["Rust crate"]);
    let launcher = world.repo().join("wf.sh");
    os::write_program(&launcher, "#!/bin/sh\necho mine\n").unwrap();
    world.assert_refuses_and_writes_nothing(&["update"], &["wf did not write it"]);
    std::fs::remove_file(launcher).unwrap();
    let ran = world.wf(&["update"]);
    assert_eq!(ran.status.code(), Some(1), "{ran:?}");
    let why = String::from_utf8(ran.stderr).unwrap();
    assert!(why.contains("write-launcher SHA256SUMS"), "{why}");
    let help = String::from_utf8(world.wf(&["update", "--help"]).stdout).unwrap();
    assert!(
        help.contains("rewrite wf.sh") && !help.contains("--queue"),
        "{help}"
    );
}
