#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use test_services::command_in_world;

const README: &str = include_str!("../../../README.md");
const SHELLS: [&str; 4] = ["bash", "sh", "shell", "console"];
const COUNTS: [&str; 11] = [
    "no", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
];
const KEPT_VARIABLES: [&str; 4] = ["PATH", "XDG_RUNTIME_DIR", "TMPDIR", "LANG"];

const RUN_ONLY_BY_WF: [(&str, &str); 2] = [
    (
        "toy-worker",
        "a lane starts it in place of a model, with the prompt and the submit command in its variables",
    ),
    (
        "toy-landing-tests",
        "wf starts it in a work tree, as the check of the functions written there",
    ),
];

type Offline = fn(&mut Stranger, &[&str]) -> Result<(), String>;

struct Entry {
    command: &'static str,
    readme_says: &'static str,
    offline: Offline,
}

const ENTRIES: &[Entry] = &[
    Entry {
        command: "cargo run --release --manifest-path harness/Cargo.toml -- install",
        readme_says: "",
        offline: a_factory_installs_its_shim,
    },
    Entry {
        command: "myfactory mcp --install",
        readme_says: "writes .mcp.json, .claude/settings.json, .codex/hooks.json and two launchers; commit all five",
        offline: a_factory_writes_its_mcp_files,
    },
    Entry {
        command: "cargo build",
        readme_says: "",
        offline: cargo_takes,
    },
    Entry {
        command: "cargo xtask check",
        readme_says: "the gate: fmt, the repo's own lints, clippy and the tests",
        offline: xtask_has_the_verb,
    },
    Entry {
        command: "cargo xtask lint",
        readme_says: "only its steps that read files, in seconds",
        offline: xtask_has_the_verb,
    },
    Entry {
        command: "cargo xtask repeat --help",
        readme_says: "run one test many times and see how often it fails",
        offline: xtask_has_the_verb,
    },
    Entry {
        command: "cargo install --path examples/toy",
        readme_says: "puts toy, toy-seed and toy-worker on the PATH",
        offline: the_built_toy_goes_on_the_path,
    },
    Entry {
        command: "toy-seed /tmp/toy",
        readme_says: "a bare origin, and a clone to work in",
        offline: the_toy_is_seeded,
    },
    Entry {
        command: "cd /tmp/toy/repo",
        readme_says: "",
        offline: the_stranger_moves,
    },
    Entry {
        command: "TOY_WORKER=toy-worker toy lane --name a",
        readme_says: "in one terminal",
        offline: the_lane_hands_off_every_function,
    },
    Entry {
        command: "toy lander",
        readme_says: "in another, also in /tmp/toy/repo",
        offline: the_lander_lands_every_function,
    },
    Entry {
        command: "toy status",
        readme_says: "units claimed, queued, done",
        offline: status_shows_every_function_done,
    },
    Entry {
        command: "toy tracker show 1",
        readme_says: "one unit's history: a failed check, the repair, the landing",
        offline: every_unit_landed_after_one_failed_check,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    number: usize,
    command: String,
    says: String,
}

fn command_lines(readme: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut fence: Option<bool> = None;
    for (at, text) in readme.lines().enumerate() {
        let text = text.trim();
        if let Some(language) = text.strip_prefix("```") {
            fence = match fence {
                Some(_) => None,
                None => Some(SHELLS.contains(&language.trim())),
            };
            continue;
        }
        if fence != Some(true) || text.is_empty() || text.starts_with('#') {
            continue;
        }
        let (command, says) = text.split_once(" #").unwrap_or((text, ""));
        lines.push(Line {
            number: at + 1,
            command: command.trim().to_owned(),
            says: says.trim().to_owned(),
        });
    }
    lines
}

fn paired<'a>(readme: &str, entries: &'a [Entry]) -> Result<Vec<(Line, &'a Entry)>, String> {
    let mut unused: Vec<&Entry> = entries.iter().collect();
    let mut pairs = Vec::new();
    let mut wrong = Vec::new();
    for line in command_lines(readme) {
        let Some(at) = unused
            .iter()
            .position(|entry| entry.command == line.command)
        else {
            wrong.push(format!(
                "README.md:{}: `{}` has no entry left in ENTRIES of examples/toy/tests/readme.rs: add one that runs it offline, or correct the line",
                line.number, line.command
            ));
            continue;
        };
        let entry = unused.remove(at);
        if entry.readme_says == line.says {
            pairs.push((line, entry));
        } else {
            wrong.push(format!(
                "README.md:{}: the README says `{}` does \"{}\", and its entry checks \"{}\": make the entry check what the README says",
                line.number, line.command, line.says, entry.readme_says
            ));
        }
    }
    wrong.extend(unused.iter().map(|entry| {
        format!(
            "the entry `{}` in examples/toy/tests/readme.rs has no command in README.md: remove it, or put the command back",
            entry.command
        )
    }));
    if wrong.is_empty() {
        Ok(pairs)
    } else {
        Err(wrong.join("\n"))
    }
}

struct Stranger {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    factory_repo: PathBuf,
    here: PathBuf,
}

impl Stranger {
    fn new() -> Stranger {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let factory_repo = root.join("factory");
        for made in [&home, &factory_repo.join("examples/toy")] {
            std::fs::create_dir_all(made).unwrap();
        }
        std::fs::write(factory_repo.join("examples/toy/Cargo.toml"), "").unwrap();
        git(&factory_repo, &["init", "-q"]).unwrap();
        Stranger {
            _dir: dir,
            home,
            factory_repo,
            here: root.clone(),
            root,
        }
    }

    fn bin(&self) -> PathBuf {
        self.home.join(".cargo/bin")
    }

    fn in_place_of_tmp(&self, word: &str) -> PathBuf {
        word.strip_prefix("/tmp/")
            .map_or_else(|| PathBuf::from(word), |below| self.root.join(below))
    }

    fn run(
        &self,
        program: &Path,
        args: &[&str],
        dir: &Path,
        set: &[(&str, &str)],
    ) -> Result<String, String> {
        let mut path = vec![self.bin()];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let mut command = command_in_world("timeout", &self.root);
        command
            .args(["--kill-after=10", "240"])
            .arg(program)
            .args(args.iter().map(|word| self.in_place_of_tmp(word)))
            .current_dir(dir)
            .env_clear()
            .envs(
                KEPT_VARIABLES
                    .iter()
                    .filter_map(|name| Some((name, std::env::var_os(name)?))),
            )
            .env(os::ADMISSION_DIR_ENV, &self.root)
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("HOME", &self.home)
            .env(toy::POLL_MS_ENV, "100")
            .env(toy::IDLE_MS_ENV, "100")
            .envs(set.iter().copied());
        printed(&mut command)
    }

    fn run_installed(&self, words: &[&str], added: &[&str]) -> Result<String, String> {
        let set: Vec<(&str, &str)> = words
            .iter()
            .map_while(|word| word.split_once('='))
            .collect();
        let words = &words[set.len()..];
        let program = self.bin().join(words[0]);
        if !program.exists() {
            return Err(format!(
                "cargo install puts no binary named {} on the PATH",
                words[0]
            ));
        }
        self.run(&program, &[&words[1..], added].concat(), &self.here, &set)
    }

    fn run_as_the_factory(&self, args: &[&str]) -> Result<String, String> {
        self.run(
            Path::new(env!("CARGO_BIN_EXE_toy")),
            args,
            &self.factory_repo,
            &[],
        )
    }
}

fn printed(command: &mut Command) -> Result<String, String> {
    let Output {
        status,
        stdout,
        stderr,
    } = command.output().unwrap();
    if status.success() {
        Ok(String::from_utf8(stdout).unwrap())
    } else {
        Err(format!(
            "{command:?} failed ({status}):\n{}{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        ))
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    printed(Command::new("git").args(args).current_dir(dir)).map(|said| said.trim().to_owned())
}

fn ensure(holds: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if holds { Ok(()) } else { Err(why()) }
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn cargo(args: &[&str]) -> Result<String, String> {
    printed(
        Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .args(args)
            .current_dir(workspace()),
    )
}

fn value_of<'a>(flag: &str, words: &[&'a str]) -> Result<&'a str, String> {
    words
        .iter()
        .position(|word| *word == flag)
        .and_then(|at| words.get(at + 1))
        .copied()
        .ok_or_else(|| format!("{flag} is not given a value"))
}

fn cargo_takes(_: &mut Stranger, words: &[&str]) -> Result<(), String> {
    ensure(words[0] == "cargo", || format!("{} is not cargo", words[0]))?;
    let help = cargo(&[words[1], "-h"])?;
    let known: Vec<&str> = help
        .split_whitespace()
        .map(|word| word.trim_end_matches(','))
        .collect();
    for flag in words[2..]
        .iter()
        .take_while(|word| **word != "--")
        .filter(|word| word.starts_with('-'))
    {
        ensure(known.contains(flag), || {
            format!("cargo {} has no flag {flag}", words[1])
        })?;
    }
    Ok(())
}

fn a_factory_installs_its_shim(stranger: &mut Stranger, words: &[&str]) -> Result<(), String> {
    cargo_takes(stranger, words)?;
    let manifest = value_of("--manifest-path", words)?;
    ensure(
        README.contains(&format!(".built_from(\"{manifest}\"")),
        || format!("the README's factory is not built from {manifest}"),
    )?;
    let to_the_factory = words
        .iter()
        .position(|word| *word == "--")
        .map(|at| &words[at + 1..])
        .ok_or("nothing is passed to the factory after --")?;
    stranger.run_as_the_factory(to_the_factory)?;
    let shim = stranger.home.join(".local/bin/toy");
    ensure(shim.is_file(), || {
        format!("it left no shim at {}", shim.display())
    })
}

fn a_factory_writes_its_mcp_files(stranger: &mut Stranger, words: &[&str]) -> Result<(), String> {
    ensure(
        README.contains(&format!("Factory::new(\"{}\")", words[0])),
        || format!("the README's factory is not named {}", words[0]),
    )?;
    stranger.run_as_the_factory(&words[1..])?;
    let written = std::fs::read_to_string(stranger.factory_repo.join(".mcp.json"))
        .map_err(|error| format!(".mcp.json: {error}"))?;
    let written: Value = serde_json::from_str(&written).unwrap();
    let launcher = written["mcpServers"]["wf"]["args"][1]
        .as_str()
        .and_then(|start| start.split_once("exec sh \"$top/")?.1.strip_suffix('"'))
        .ok_or_else(|| format!(".mcp.json starts no launcher: {written}"))?;
    let hook_launcher = Path::new(launcher).with_file_name("hook.sh");
    let hook_launcher = hook_launcher.display().to_string();
    for hooks in [".claude/settings.json", ".codex/hooks.json"] {
        let set = std::fs::read_to_string(stranger.factory_repo.join(hooks))
            .map_err(|error| format!("{hooks}: {error}"))?;
        ensure(set.contains(&hook_launcher), || {
            format!("{hooks} starts no {hook_launcher}: {set}")
        })?;
    }
    for launcher in [launcher, &hook_launcher] {
        ensure(stranger.factory_repo.join(launcher).is_file(), || {
            format!("it wrote no launcher at {launcher}")
        })?;
    }
    Ok(())
}

fn xtask_has_the_verb(_: &mut Stranger, words: &[&str]) -> Result<(), String> {
    let ([_, alias, verb] | [_, alias, verb, "--help"]) = words else {
        return Err(String::from(
            "it is not cargo, an alias and a verb, with at most --help after them",
        ));
    };
    let listed = cargo(&["--list"])?;
    ensure(
        listed.lines().any(|line| {
            let mut words = line.split_whitespace();
            words.next() == Some(alias) && words.next() == Some("alias:")
        }),
        || format!("cargo has no alias {alias}"),
    )?;
    let source = workspace().join(alias).join("src/main.rs");
    let source = std::fs::read_to_string(&source)
        .map_err(|error| format!("{}: {error}", source.display()))?;
    ensure(source.contains(&format!("Verb::new(\"{verb}\",")), || {
        format!("cargo {alias} has no verb {verb}")
    })
}

fn binaries_of(path: &str) -> Result<Vec<String>, String> {
    let manifest = workspace().join(path).join("Cargo.toml");
    let metadata: Value = serde_json::from_str(&cargo(&[
        "metadata",
        "--no-deps",
        "--offline",
        "--format-version=1",
    ])?)
    .unwrap();
    let package = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["manifest_path"].as_str().map(Path::new) == Some(&manifest))
        .ok_or_else(|| format!("the workspace has no package at {path}"))?;
    Ok(package["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|target| target["kind"][0] == "bin")
        .map(|target| target["name"].as_str().unwrap().to_owned())
        .collect())
}

fn the_built_toy_goes_on_the_path(stranger: &mut Stranger, words: &[&str]) -> Result<(), String> {
    cargo_takes(stranger, words)?;
    let path = value_of("--path", words)?;
    let binaries = binaries_of(path)?;
    let built = Path::new(env!("CARGO_BIN_EXE_toy")).parent().unwrap();
    std::fs::create_dir_all(stranger.bin()).unwrap();
    for name in binaries {
        symlink(built.join(&name), stranger.bin().join(&name)).unwrap();
    }
    for name in ["toy", "toy-seed", "toy-worker"] {
        ensure(stranger.bin().join(name).is_file(), || {
            format!("{path} installs no {name}")
        })?;
    }
    Ok(())
}

fn the_toy_is_seeded(stranger: &mut Stranger, words: &[&str]) -> Result<(), String> {
    stranger.run_installed(words, &[])?;
    let dir = stranger.in_place_of_tmp(words[1]);
    let origin = dir.join("origin.git");
    let bare = git(&origin, &["rev-parse", "--is-bare-repository"])?;
    ensure(bare == "true", || {
        format!("{} is not bare", origin.display())
    })?;
    let from = git(&dir.join("repo"), &["remote", "get-url", "origin"])?;
    ensure(Path::new(&from) == origin, || {
        format!("the clone's origin is {from}")
    })?;
    let unwritten = toy::unwritten_on_remote(&dir.join("repo")).unwrap();
    ensure(
        unwritten == toy::FUNCTIONS.map(|function| function.name),
        || format!("the seeded functions are {unwritten:?}"),
    )
}

fn the_stranger_moves(stranger: &mut Stranger, words: &[&str]) -> Result<(), String> {
    let ["cd", dir] = words else {
        return Err(String::from("it is not cd and a directory"));
    };
    let there = stranger.in_place_of_tmp(dir);
    ensure(there.is_dir(), || {
        format!("no command before it made {dir}")
    })?;
    stranger.here = there;
    Ok(())
}

fn the_lane_hands_off_every_function(
    stranger: &mut Stranger,
    words: &[&str],
) -> Result<(), String> {
    let worker = words
        .iter()
        .find_map(|word| word.strip_prefix("TOY_WORKER="))
        .ok_or("it names no TOY_WORKER, so its sessions would need a model")?;
    ensure(stranger.bin().join(worker).is_file(), || {
        format!("cargo install puts no binary named {worker} on the PATH")
    })?;
    let said = stranger.run_installed(words, &["--until-empty"])?;
    let handed_off = said.matches(": handed off candidate ").count();
    ensure(handed_off == toy::FUNCTIONS.len(), || {
        format!("the lane handed off {handed_off} units:\n{said}")
    })
}

fn the_lander_lands_every_function(stranger: &mut Stranger, words: &[&str]) -> Result<(), String> {
    let said = stranger.run_installed(words, &["--until-empty"])?;
    let landed = said.matches(": landed ").count();
    ensure(landed == toy::FUNCTIONS.len(), || {
        format!("the lander landed {landed} units:\n{said}")
    })?;
    let fresh = stranger.root.join("fresh");
    let origin = git(&stranger.here, &["remote", "get-url", "origin"])?;
    git(
        &stranger.root,
        &["clone", "-q", "-b", "main", &origin, "fresh"],
    )?;
    let mut written: Vec<String> = toy::function_files(&fresh)
        .unwrap()
        .into_iter()
        .filter(toy::FunctionFile::is_written)
        .map(|file| file.name)
        .collect();
    let mut every = toy::FUNCTIONS.map(|function| function.name);
    written.sort();
    every.sort();
    ensure(written == every, || {
        format!("the origin's main has only {written:?} written")
    })
}

fn status_shows_every_function_done(stranger: &mut Stranger, words: &[&str]) -> Result<(), String> {
    let said = stranger.run_installed(words, &[])?;
    let expected = format!("units: {} done", toy::FUNCTIONS.len());
    ensure(said.lines().any(|line| line == expected), || {
        format!("status does not say \"{expected}\":\n{said}")
    })
}

fn every_unit_landed_after_one_failed_check(
    stranger: &mut Stranger,
    words: &[&str],
) -> Result<(), String> {
    let shown = stranger.run_installed(words, &[])?;
    ensure(
        shown.contains("check tests: fail") && shown.contains("landing --land--> done"),
        || format!("it shows no failed check and landing:\n{shown}"),
    )?;
    for unit in 1..=toy::FUNCTIONS.len() {
        let unit = unit.to_string();
        let shown = stranger.run_installed(&["toy", "--json", "tracker", "show", &unit], &[])?;
        let shown: Value = serde_json::from_str(&shown).unwrap();
        let judged: Vec<&str> = shown["last_attempt"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|step| step["check"] == "tests")
            .map(|step| step["ended"].as_str().unwrap())
            .collect();
        let events: Vec<&str> = shown["transitions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|transition| transition["event"].as_str().unwrap())
            .collect();
        ensure(
            judged == ["fail", "pass"] && events == ["claim", "hand_off", "take", "land"],
            || {
                format!(
                    "unit {unit} is to fail its tests once, pass them and land, and they said {judged:?} and it went through {events:?}"
                )
            },
        )?;
    }
    Ok(())
}

fn split(command: &str) -> Vec<&str> {
    command.split_whitespace().collect()
}

#[test]
fn every_command_in_the_readme_does_what_it_says_for_a_stranger_offline() {
    let pairs = paired(README, ENTRIES).unwrap_or_else(|wrong| panic!("{wrong}"));
    let mut stranger = Stranger::new();
    for (line, entry) in pairs {
        if let Err(why) = (entry.offline)(&mut stranger, &split(&line.command)) {
            panic!("README.md:{}: `{}`: {why}", line.number, line.command);
        }
    }
}

fn everything_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut unread = vec![dir.to_path_buf()];
    while let Some(dir) = unread.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                unread.push(entry.path());
            }
            found.push(entry.path());
        }
    }
    found.sort();
    found
}

#[test]
fn every_installed_command_a_person_runs_answers_help_and_creates_nothing() {
    assert!(
        split(README)
            .join(" ")
            .contains("Every command has `--help`"),
        "README.md no longer says that every command has `--help`: remove this test, or put the sentence back"
    );
    let installs: Vec<Line> = command_lines(README)
        .into_iter()
        .filter(|line| line.command.starts_with("cargo install "))
        .collect();
    assert!(!installs.is_empty(), "README.md installs no crate");
    let mut installed = Vec::new();
    for install in installs {
        let words = split(&install.command);
        let mut stranger = Stranger::new();
        the_built_toy_goes_on_the_path(&mut stranger, &words).unwrap();
        let binaries = binaries_of(value_of("--path", &words).unwrap()).unwrap();
        let before = everything_under(&stranger.root);
        for name in &binaries {
            if RUN_ONLY_BY_WF.iter().any(|(left_out, _)| left_out == name) {
                continue;
            }
            let said = stranger
                .run_installed(&[name, "--help"], &[])
                .unwrap_or_else(|why| {
                    panic!("README.md says every command has `--help`: parse the arguments of {name} with wf::clap, or, if only wf runs it, add it to RUN_ONLY_BY_WF with the reason: {why}")
                });
            assert!(
                said.contains(&format!("Usage: {name}")),
                "`{name} --help` prints no usage:\n{said}"
            );
            assert_eq!(
                everything_under(&stranger.root),
                before,
                "`{name} --help` is to create nothing"
            );
        }
        installed.extend(binaries);
    }
    for (name, why) in RUN_ONLY_BY_WF {
        assert!(
            installed.iter().any(|installed| installed == name),
            "no install in README.md puts {name} on the PATH: take it out of RUN_ONLY_BY_WF, where it stands because {why}"
        );
    }
}

#[test]
fn the_readme_counts_the_functions_the_toy_has() {
    let prose = split(README).join(" ");
    let count = COUNTS[toy::FUNCTIONS.len()];
    for claim in [
        format!("writes {count} functions"),
        format!("all {count} have landed"),
    ] {
        assert!(
            prose.contains(&claim),
            "toy::FUNCTIONS holds {count}, and README.md does not say \"{claim}\""
        );
    }
}

#[test]
fn a_readme_paragraph_that_starts_a_lane_starts_a_lander_too() {
    let starting_a_lane: Vec<&str> = README
        .split("\n\n")
        .filter(|paragraph| paragraph.contains("`toy lane "))
        .collect();
    assert!(
        !starting_a_lane.is_empty(),
        "no paragraph of README.md starts `toy lane`: remove this test if the live walkthrough is gone"
    );
    for paragraph in starting_a_lane {
        assert!(
            paragraph.contains("`toy lander`"),
            "a lane only hands units off, so nothing lands here: say to start `toy lander` in the same repo in\n{paragraph}"
        );
    }
}

#[test]
fn an_edited_added_or_removed_readme_command_is_named() {
    for line in command_lines(README) {
        let edited = README.replacen(&line.command, &format!("{} --gone", line.command), 1);
        let wrong = paired(&edited, ENTRIES).err().unwrap();
        assert!(
            wrong.contains(&format!(
                "README.md:{}: `{} --gone` has no entry",
                line.number, line.command
            )) && wrong.contains(&format!("the entry `{}` in", line.command)),
            "{wrong}"
        );
    }
    let added = format!("{README}\n```sh\ntoy down\n```\n");
    let wrong = paired(&added, ENTRIES).err().unwrap();
    assert!(
        wrong.contains("`toy down` has no entry") && !wrong.contains("the entry `"),
        "{wrong}"
    );
    let promised = README.replacen("# in one terminal", "# in the background", 1);
    let wrong = paired(&promised, ENTRIES).err().unwrap();
    assert!(wrong.contains("does \"in the background\""), "{wrong}");
}

#[test]
fn an_entry_edited_along_with_the_readme_still_fails_on_a_flag_or_binary_that_is_gone() {
    let entry_of = |command: &str| {
        ENTRIES
            .iter()
            .find(|entry| entry.command == command)
            .unwrap()
    };
    let mut stranger = Stranger::new();
    let install = "cargo install --path examples/toy";
    (entry_of(install).offline)(&mut stranger, &split(install)).unwrap();
    for (command, edited, why) in [
        (
            "cargo run --release --manifest-path harness/Cargo.toml -- install",
            "cargo run --release --manifest-path harness/Cargo.toml -- instal",
            "instal",
        ),
        (
            "myfactory mcp --install",
            "myfactory mcp --instal",
            "--instal",
        ),
        ("cargo build", "cargo build --gone", "no flag --gone"),
        ("cargo xtask check", "cargo xtask gone", "no verb gone"),
        (
            "cargo xtask repeat --help",
            "cargo xtask gone --help",
            "no verb gone",
        ),
        (
            "cargo xtask repeat --help",
            "cargo xtask repeat --gone",
            "at most --help",
        ),
        (install, "cargo install --path examples/gone", "no package"),
        (
            "toy-seed /tmp/toy",
            "toy-sow /tmp/toy",
            "no binary named toy-sow",
        ),
        ("cd /tmp/toy/repo", "cd /tmp/gone/repo", "/tmp/gone/repo"),
        (
            "TOY_WORKER=toy-worker toy lane --name a",
            "TOY_WORKER=toy-worker toy lane --gone a",
            "--gone",
        ),
        (
            "TOY_WORKER=toy-worker toy lane --name a",
            "TOY_WORKER=toy-model toy lane --name a",
            "no binary named toy-model",
        ),
        ("toy lander", "toy lands", "lands"),
        ("toy status", "toy status --gone", "--gone"),
        ("toy tracker show 1", "toy tracker shown 1", "shown"),
    ] {
        let said = (entry_of(command).offline)(&mut stranger, &split(edited)).unwrap_err();
        assert!(said.contains(why), "`{edited}`: {said}");
    }
}
