#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use test_services::command_in_world;

const URL: &str = "https://example.invalid/wfactory";
const REV: &str = "0123456789abcdef0123456789abcdef01234567";
const FROM_GIT: [&str; 4] = ["--git", URL, "--rev", REV];

struct World {
    dir: tempfile::TempDir,
    repo: PathBuf,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let world = World { dir, repo };
        world.git(&["init", "-q"]);
        world
    }

    fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"GIT_") {
                command.env_remove(name);
            }
        }
        let output = command
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("XDG_CONFIG_HOME", self.dir.path())
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {}", said(&output));
        said(&output)
    }

    fn write(&self, name: &str, from: &[&str]) -> Output {
        write_factory(&self.repo, name, from)
    }

    fn written(&self, name: &str, from: &[&str]) -> String {
        let output = self.write(name, from);
        assert!(output.status.success(), "{}", said(&output));
        said(&output)
    }

    fn refused(&self, name: &str, from: &[&str]) -> String {
        let output = self.write(name, from);
        assert!(!output.status.success(), "{}", said(&output));
        said(&output)
    }

    fn harness(&self) -> PathBuf {
        self.repo.join("harness")
    }

    fn manifest(&self) -> toml::Table {
        table(&self.harness().join("Cargo.toml"))
    }
}

fn write_factory(repo: &Path, name: &str, from: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_write-factory"), repo)
        .arg(repo)
        .arg(name)
        .args(from)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap()
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn table(path: &Path) -> toml::Table {
    read(path).parse().unwrap()
}

fn starter() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn workspace() -> &'static Path {
    starter().ancestors().nth(2).unwrap()
}

fn cargo_reads(manifest: &Path) -> Output {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version=1",
            "--manifest-path",
        ])
        .arg(manifest)
        .current_dir(manifest.parent().unwrap())
        .output()
        .unwrap()
}

#[test]
fn the_source_is_the_starters_with_only_its_name_and_manifest_replaced() {
    let world = World::new();
    let told = world.written("sample", &FROM_GIT);
    let starters = read(&starter().join("src/main.rs"));
    let expected = starters
        .replace("Factory::new(\"starter\")", "Factory::new(\"sample\")")
        .replace(
            ".built_from(\"examples/starter/Cargo.toml\",",
            ".built_from(\"harness/Cargo.toml\",",
        );
    let changed = starters
        .lines()
        .zip(expected.lines())
        .filter(|(before, after)| before != after)
        .count();
    assert_eq!(changed, 2);
    assert_eq!(read(&world.harness().join("src/main.rs")), expected);
    assert!(
        told.ends_with(
            ":\n  cargo run -q --release --manifest-path harness/Cargo.toml --bin harness -- install\n  sample mcp --install\n"
        ),
        "{told}"
    );
}

#[test]
fn cargo_reads_the_manifest_under_every_kind_of_name_a_shim_can_carry() {
    for name in ["sample", "my.factory", "2nd_factory", "test"] {
        let world = World::new();
        world.written(name, &FROM_GIT);
        let read = cargo_reads(&world.harness().join("Cargo.toml"));
        assert!(read.status.success(), "{name}: {}", said(&read));
    }
}

#[test]
fn cargo_reads_the_manifest_whatever_the_repositorys_own_manifest_is() {
    let package = "[package]\nname = \"project\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    for (kind, top) in [
        ("a workspace", Some("[workspace]\nmembers = []\n")),
        ("a single package", Some(package)),
        ("no manifest", None),
    ] {
        let world = World::new();
        let project = world.repo.join("Cargo.toml");
        if let Some(top) = top {
            std::fs::write(&project, top).unwrap();
            std::fs::create_dir(world.repo.join("src")).unwrap();
            std::fs::write(world.repo.join("src/lib.rs"), "").unwrap();
        }
        world.written("sample", &FROM_GIT);
        let manifest = world.harness().join("Cargo.toml");
        let metadata = cargo_reads(&manifest);
        assert!(metadata.status.success(), "{kind}: {}", said(&metadata));
        let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
        assert_eq!(
            metadata["workspace_root"].as_str(),
            world.harness().to_str(),
            "{kind}"
        );
        assert_eq!(project.exists().then(|| read(&project)).as_deref(), top);
    }
}

#[test]
fn git_lists_what_was_written_and_the_lock_file_but_nothing_of_the_build() {
    let world = World::new();
    world.written("sample", &FROM_GIT);
    std::fs::create_dir(world.harness().join("target")).unwrap();
    std::fs::write(world.harness().join("target/built"), "").unwrap();
    std::fs::write(world.harness().join("Cargo.lock"), "").unwrap();
    assert_eq!(
        world.git(&["status", "--porcelain", "--untracked-files=all"]),
        "?? harness/.gitignore\n?? harness/Cargo.lock\n?? harness/Cargo.toml\n?? harness/src/main.rs\n"
    );
}

#[test]
fn cargo_refuses_the_starters_own_manifest_there_because_it_inherits_from_a_workspace() {
    let world = World::new();
    world.written("sample", &FROM_GIT);
    let manifest = world.harness().join("Cargo.toml");
    std::fs::copy(starter().join("Cargo.toml"), &manifest).unwrap();
    let read = cargo_reads(&manifest);
    assert!(!read.status.success(), "{}", said(&read));
    assert!(said(&read).contains("workspace"), "{}", said(&read));
}

#[test]
fn the_manifest_has_the_edition_and_dependencies_the_starter_is_compiled_with() {
    let world = World::new();
    world.written("sample", &FROM_GIT);
    let written = world.manifest();
    let starters = table(&starter().join("Cargo.toml"));
    let names = |manifest: &toml::Table| -> Vec<String> {
        manifest["dependencies"]
            .as_table()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    assert_eq!(
        names(&written),
        names(&starters),
        "write-factory writes other dependencies than examples/starter has: change those of its STARTER"
    );
    assert_eq!(
        written["package"]["edition"],
        table(&workspace().join("Cargo.toml"))["workspace"]["package"]["edition"],
        "write-factory writes another edition than the workspace has: change it in crates/wf/src/new_crate.rs"
    );
}

#[test]
fn wf_and_the_crates_beside_it_come_from_the_url_and_revision_given_and_no_path_of_this_machine_is_written()
 {
    let world = World::new();
    world.written("sample", &FROM_GIT);
    let from = toml::Table::from_iter([
        (String::from("git"), toml::Value::from(URL)),
        (String::from("rev"), toml::Value::from(REV)),
    ]);
    for name in ["guards", "together", "wf"] {
        assert_eq!(
            world.manifest()["dependencies"][name],
            toml::Value::Table(from.clone()),
            "{name}"
        );
    }
    let top = world.dir.path().canonicalize().unwrap();
    for file in ["Cargo.toml", "src/main.rs"] {
        let text = read(&world.harness().join(file));
        for path in [workspace(), &top] {
            assert!(!text.contains(path.to_str().unwrap()), "{file}: {text}");
        }
    }
}

#[test]
fn a_relative_wf_path_is_written_as_the_crate_it_names_and_the_crates_beside_it() {
    let world = World::new();
    world.written("sample", &["--wf-path", "../../crates/wf"]);
    for name in ["guards", "together", "wf"] {
        let there = workspace().join("crates").join(name);
        assert_eq!(
            world.manifest()["dependencies"][name]["path"].as_str(),
            there.canonicalize().unwrap().to_str()
        );
    }
    let read = cargo_reads(&world.harness().join("Cargo.toml"));
    assert!(read.status.success(), "{}", said(&read));
}

#[test]
fn a_harness_already_there_is_left_as_it_was() {
    let world = World::new();
    std::fs::create_dir(world.harness()).unwrap();
    std::fs::write(world.harness().join("notes.txt"), "kept\n").unwrap();
    let told = world.refused("sample", &FROM_GIT);
    assert!(told.contains("is already there"), "{told}");
    let held: Vec<_> = std::fs::read_dir(world.harness())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(held, ["notes.txt"]);
    assert_eq!(read(&world.harness().join("notes.txt")), "kept\n");
}

#[test]
fn what_could_not_be_installed_or_built_is_refused_before_anything_is_written() {
    let world = World::new();
    let checkout = workspace().to_str().unwrap();
    let local = format!("file://{checkout}");
    for (name, from, why) in [
        ("my factory", &FROM_GIT[..], "the factory's name"),
        ("my/factory", &FROM_GIT, "the factory's name"),
        ("", &FROM_GIT, "the factory's name"),
        ("sample", &[], "--git <URL>"),
        ("sample", &["--git", URL], "--rev <REV>"),
        (
            "sample",
            &["--git", URL, "--rev", REV, "--wf-path", "../../crates/wf"],
            "cannot be used with",
        ),
        ("sample", &["--git", &local, "--rev", REV], "--wf-path"),
        ("sample", &["--git", checkout, "--rev", REV], "--wf-path"),
        ("sample", &["--wf-path", checkout], "give crates/wf"),
    ] {
        let told = world.refused(name, from);
        assert!(told.contains(why), "{name:?} {from:?}: {told}");
        assert!(!world.harness().exists(), "{name:?} {from:?}");
    }
}

#[test]
fn a_directory_that_is_not_the_top_of_a_checkout_is_refused() {
    let world = World::new();
    let below = world.repo.join("below");
    std::fs::create_dir(&below).unwrap();
    assert_not_a_checkout(&below, write_factory(&below, "sample", &FROM_GIT));
}

#[test]
fn an_empty_git_directory_does_not_make_a_checkout() {
    let world = World::new();
    let below = world.repo.join("below");
    std::fs::create_dir_all(below.join(".git")).unwrap();
    assert_not_a_checkout(&below, write_factory(&below, "sample", &FROM_GIT));
}

#[test]
fn an_unreadable_empty_git_directory_does_not_make_a_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    assert_not_a_checkout(&repo, write_with_git_mode(&repo, 0o000));
}

#[test]
fn a_checkout_whose_git_directory_can_be_searched_but_not_listed_gets_a_factory() {
    assert_written_without_listing_git(&World::new());
}

#[test]
fn a_head_symlink_to_an_unborn_branch_is_recognized_without_listing_git() {
    let world = World::new();
    let head = world.repo.join(".git/HEAD");
    std::fs::remove_file(&head).unwrap();
    std::os::unix::fs::symlink("refs/heads/main", head).unwrap();
    assert_written_without_listing_git(&world);
}

fn assert_written_without_listing_git(world: &World) {
    let output = write_with_git_mode(&world.repo, 0o300);
    assert!(
        output.status.success(),
        "check the .git/HEAD entry without following symlinks: {}",
        said(&output)
    );
    assert!(world.harness().join("Cargo.toml").is_file());
}

fn write_with_git_mode(repo: &Path, mode: u32) -> Output {
    use std::os::unix::fs::PermissionsExt;

    let git = repo.join(".git");
    let original = git.metadata().unwrap().permissions();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(mode)).unwrap();
    let output = write_factory(repo, "sample", &FROM_GIT);
    std::fs::set_permissions(&git, original).unwrap();
    output
}

fn assert_not_a_checkout(folder: &Path, output: Output) {
    let told = said(&output);
    assert!(!output.status.success(), "{told}");
    assert!(told.contains("is not the top of a git checkout"), "{told}");
    assert!(told.contains("run git init"), "{told}");
    assert!(!folder.join("harness").exists());
}

#[test]
fn a_linked_worktree_gets_its_own_factory() {
    let world = World::new();
    world.git(&["commit", "--allow-empty", "-qm", "initial"]);
    world.git(&["worktree", "add", "-q", "--detach", "../linked"]);
    let linked = world.dir.path().join("linked");
    let output = write_factory(&linked, "sample", &FROM_GIT);
    assert!(output.status.success(), "{}", said(&output));
    assert!(linked.join("harness/Cargo.toml").is_file());
    assert!(!world.harness().exists());
}

#[test]
fn the_linked_worktree_fixture_leaves_the_callers_repository_alone() {
    let caller = World::new();
    caller.git(&["commit", "--allow-empty", "-qm", "initial"]);
    std::fs::write(caller.repo.join("staged"), "keep staged").unwrap();
    caller.git(&["add", "staged"]);
    let git = caller.repo.join(".git");
    let head = caller.git(&["rev-parse", "HEAD"]);
    let index = std::fs::read(git.join("index")).unwrap();
    let trees = caller.git(&["worktree", "list", "--porcelain"]);

    let output = command_in_world(os::executable().unwrap(), caller.dir.path())
        .args(["--exact", "a_linked_worktree_gets_its_own_factory"])
        .env("GIT_DIR", &git)
        .env("GIT_WORK_TREE", &caller.repo)
        .env("GIT_COMMON_DIR", &git)
        .env("GIT_INDEX_FILE", git.join("index"))
        .output()
        .unwrap();
    assert_eq!(caller.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(std::fs::read(git.join("index")).unwrap(), index);
    assert_eq!(caller.git(&["worktree", "list", "--porcelain"]), trees);
    assert!(output.status.success(), "{}", said(&output));
    assert!(said(&output).contains("1 passed"), "{}", said(&output));
}

#[test]
#[ignore = "builds wf in release for a crate outside the workspace: run cargo test -p starter --test write_factory -- --ignored the_two_commands"]
fn the_two_commands_it_prints_build_the_crate_and_set_the_repository_up() {
    let world = World::new();
    let told = world.written("sample", &["--wf-path", "../../crates/wf"]);
    let home = world.dir.path().canonicalize().unwrap().join("home");
    std::fs::create_dir(&home).unwrap();
    let real_home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let tool_home = |variable: &str, default: &str| {
        std::env::var_os(variable).map_or_else(|| real_home.join(default), PathBuf::from)
    };
    let target = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = std::env::join_paths(
        std::iter::once(home.join(".local/bin"))
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let commands: Vec<&str> = told
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .collect();
    assert_eq!(commands.len(), 2, "{told}");
    for command in commands {
        let output = command_in_world("sh", world.dir.path())
            .args(["-c", command])
            .current_dir(&world.repo)
            .env("CARGO_HOME", tool_home("CARGO_HOME", ".cargo"))
            .env("RUSTUP_HOME", tool_home("RUSTUP_HOME", ".rustup"))
            .env("CARGO_TARGET_DIR", target.path())
            .env("HOME", &home)
            .env("PATH", &path)
            .env_remove("WF_STATE_DIR")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .output()
            .unwrap();
        assert!(output.status.success(), "{command}: {}", said(&output));
    }
    let shim = read(&home.join(".local/bin/sample"));
    assert!(
        shim.contains("--manifest-path \"$top/harness/Cargo.toml\" --bin harness -- "),
        "{shim}"
    );
    assert!(read(&world.repo.join(".mcp.json")).contains("harness/mcp.sh"));
}
