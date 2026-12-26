#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use packages::{BothEnds, BuiltFrom, Files, Reads, Workspace};

const LOCKED: &str = "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n";

struct Repository {
    files: Vec<(String, String)>,
}

impl Repository {
    fn of_crates(crates: &[(&str, &str)]) -> Repository {
        let mut files = vec![("Cargo.toml", LOCKED).into_strings()];
        for (name, more) in crates {
            files.push((
                format!("crates/{name}/Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{more}"),
            ));
            files.push((format!("crates/{name}/src/lib.rs"), String::new()));
        }
        Repository { files }
    }

    fn of(files: &[(&str, &str)]) -> Repository {
        Repository {
            files: files.iter().map(|file| (*file).into_strings()).collect(),
        }
    }

    fn written<T>(&self, read: impl FnOnce(Files<'_>) -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in &self.files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let paths: Vec<String> = self.files.iter().map(|(path, _)| path.clone()).collect();
        read(Files {
            root: dir.path(),
            paths: &paths,
        })
    }
}

trait IntoStrings {
    fn into_strings(self) -> (String, String);
}

impl IntoStrings for (&str, &str) {
    fn into_strings(self) -> (String, String) {
        (self.0.to_owned(), self.1.to_owned())
    }
}

fn ends(workspace: Workspace, before: &Repository, after: &Repository) -> BothEnds {
    before.written(|before| after.written(|after| BothEnds::read(workspace, before, after)))
}

fn reached(ends: &BothEnds, changed: &[&str]) -> Vec<String> {
    reached_with(ends, changed, |_| true)
}

fn reached_with(ends: &BothEnds, changed: &[&str], outside: fn(&str) -> bool) -> Vec<String> {
    let changed: Vec<String> = changed.iter().map(|path| (*path).to_owned()).collect();
    let mut names: Vec<String> = ends
        .reached_by(&changed, outside)
        .into_iter()
        .map(|reached| reached.package.name.clone())
        .collect();
    names.sort();
    names
}

const ON_A: &str = "[dependencies]\na = { path = \"../a\" }\n";
const TESTED_WITH_A: &str = "[dev-dependencies]\na = { path = \"../a\" }\n";
const TESTED_WITH_B: &str = "[dev-dependencies]\nb = { path = \"../b\" }\n";

#[test]
fn a_change_reaches_its_package_and_all_that_depend_on_it_and_the_lockfile_reaches_all() {
    let here = Repository::of_crates(&[("a", ""), ("b", ON_A), ("c", "")]);
    let ends = ends(Workspace::Cargo, &here, &here);
    assert_eq!(ends.unread(), None);
    assert_eq!(reached(&ends, &["crates/a/src/lib.rs"]), ["a", "b"]);
    assert_eq!(reached(&ends, &["crates/b/README.md"]), ["b"]);
    assert_eq!(reached(&ends, &["Cargo.lock"]), ["a", "b", "c"]);
    assert_eq!(reached(&ends, &["crates/ab/x"]), ["a", "b", "c"]);
    assert_eq!(
        reached_with(&ends, &["docs/x.md"], |path| path == "Cargo.lock"),
        [""; 0]
    );
}

#[test]
fn a_dependency_from_a_registry_named_in_the_repositorys_settings_reads() {
    let from_company = "[dependencies]\nserde = { version = \"1\", registry = \"company\" }\n";
    let company = "[registries.company]\nindex = \"sparse+https://registry.invalid/\"\n";
    for settings in [".cargo/config.toml", ".cargo/config"] {
        assert_eq!(Workspace::Cargo.reads(settings), Reads::ItsText);
        let mut here = Repository::of_crates(&[("a", ""), ("b", ON_A), ("c", from_company)]);
        here.files.push((settings, company).into_strings());
        let ends = ends(Workspace::Cargo, &here, &here);
        assert_eq!(ends.unread(), None);
        assert_eq!(reached(&ends, &["crates/a/src/lib.rs"]), ["a", "b"]);
    }
}

#[test]
fn packages_that_need_each_other_in_tests_reach_each_other_and_end() {
    let here = Repository::of_crates(&[
        ("a", TESTED_WITH_B),
        ("b", TESTED_WITH_A),
        ("c", "[dependencies]\nb = { path = \"../b\" }\n"),
        ("d", ""),
    ]);
    let ends = ends(Workspace::Cargo, &here, &here);
    assert_eq!(ends.unread(), None);
    for changed in ["crates/a/src/lib.rs", "crates/b/src/lib.rs"] {
        assert_eq!(reached(&ends, &[changed]), ["a", "b", "c"], "{changed}");
    }
}

#[test]
fn a_deleted_package_still_reaches_those_that_depended_on_it() {
    let before = Repository::of_crates(&[
        ("a", ""),
        ("b", ON_A),
        ("c", "[dependencies]\nb = { path = \"../b\" }\n"),
        ("d", ""),
    ]);
    let after = Repository::of_crates(&[
        ("b", ""),
        ("c", "[dependencies]\nb = { path = \"../b\" }\n"),
        ("d", ""),
    ]);
    let read = ends(Workspace::Cargo, &before, &after);
    assert_eq!(read.unread(), None);
    assert_eq!(reached(&read, &["crates/a/src/lib.rs"]), ["b", "c"]);

    let still_asked_for = Repository::of_crates(&[("b", ON_A), ("d", "")]);
    let read = ends(Workspace::Cargo, &before, &still_asked_for);
    let why = read.unread().unwrap();
    assert!(why.contains("crates/a/Cargo.toml"), "{why}");
    assert_eq!(reached(&read, &["crates/a/src/lib.rs"]), ["b", "d"]);
}

#[test]
fn a_workspace_that_does_not_read_reaches_every_package_of_it_and_says_why() {
    let mut before = Repository::of_crates(&[("a", ""), ("b", ON_A), ("c", "")]);
    before
        .files
        .push(("fixtures/x/Cargo.toml", "[package]\nname = \"no-member\"\n").into_strings());
    let mut after =
        Repository::of_crates(&[("a", "nonsense"), ("b", ON_A), ("c", ""), ("new", "")]);
    after.files.push(before.files.last().unwrap().clone());
    let read = ends(Workspace::Cargo, &before, &after);
    let why = read.unread().unwrap();
    assert!(
        why.contains("cargo metadata failed") && why.contains("nonsense"),
        "{why}"
    );
    assert_eq!(
        reached(&read, &["crates/c/src/lib.rs"]),
        ["a", "b", "c", "new"]
    );

    let read = ends(Workspace::Cargo, &after, &before);
    assert!(
        read.unread()
            .unwrap()
            .starts_with("where this branch began, ")
    );
    assert_eq!(reached(&read, &["crates/c/src/lib.rs"]), ["a", "b", "c"]);
}

#[test]
fn the_package_at_the_top_holds_its_sources_and_nothing_else_beside_the_workspace() {
    let mut here = Repository::of_crates(&[("a", ""), ("b", "")]);
    here.files[0].1.push_str(
        "[package]\nname = \"top\"\nversion = \"0.1.0\"\n[dependencies]\na = { path = \"crates/a\" }\n",
    );
    here.files.push(("src/lib.rs", "").into_strings());
    let ends = ends(Workspace::Cargo, &here, &here);
    assert_eq!(ends.unread(), None);
    assert_eq!(reached(&ends, &["src/deep/x.rs"]), ["top"]);
    assert_eq!(reached(&ends, &["crates/a/src/lib.rs"]), ["a", "top"]);
    assert_eq!(reached(&ends, &["Cargo.toml"]), ["a", "b", "top"]);
}

fn of_scripts(top: &[(&str, &str)]) -> Repository {
    let mut files = top.to_vec();
    files.extend([
        ("packages/a/package.json", r#"{"name": "@s/a"}"#),
        (
            "packages/b/package.json",
            r#"{"name": "@s/b", "devDependencies": {"@s/a": "workspace:*"}}"#,
        ),
        (
            "packages/by-folder/package.json",
            r#"{"name": "@s/by-folder", "dependencies": {"x": "file:../a"}}"#,
        ),
        (
            "packages/by-alias/package.json",
            r#"{"name": "@s/by-alias", "peerDependencies": {"x": "workspace:@s/a@^1"}}"#,
        ),
        ("packages/c/package.json", "{}"),
        ("packages/c/node_modules/@s/z/package.json", "broken"),
        (
            "packages/left-out/package.json",
            r#"{"name": "@s/left-out"}"#,
        ),
        ("fixtures/broken/package.json", "broken"),
    ]);
    Repository::of(&files)
}

#[test]
fn npm_yarn_and_pnpm_workspaces_read_alike() {
    let manifest = |workspaces: &str| format!(r#"{{"name": "top", "private": true{workspaces}}}"#);
    let listed = manifest(r#", "workspaces": ["./packages/*/", "!packages/left-out"]"#);
    let within = manifest(r#", "workspaces": {"packages": ["packages/**", "!packages/left-out"]}"#);
    let plain = manifest("");
    let block = "# ours\nonlyBuiltDependencies:\n  - x\npackages:\n  # all\n  - 'packages/*' # here\n  - \"!packages/left-out\"\ncatalog:\n  x: 1\n";
    let flow = "packages: ['packages/*', '!packages/left-out'] # here\n";
    let pnpm = "pnpm-workspace.yaml";
    for top in [
        vec![("package.json", listed.as_str())],
        vec![("package.json", within.as_str())],
        vec![("package.json", plain.as_str()), (pnpm, block)],
        vec![("package.json", plain.as_str()), (pnpm, flow)],
    ] {
        let here = of_scripts(&top);
        let ends = ends(Workspace::JavaScript, &here, &here);
        assert_eq!(ends.unread(), None, "{top:?}");
        assert_eq!(
            reached(&ends, &["packages/a/index.js"]),
            ["@s/a", "@s/b", "@s/by-alias", "@s/by-folder"],
            "{top:?}"
        );
        assert_eq!(
            reached(&ends, &["package-lock.json"]),
            ["@s/a", "@s/b", "@s/by-alias", "@s/by-folder", "packages/c"],
            "{top:?}"
        );
    }
}

#[test]
fn a_javascript_workspace_that_does_not_read_reaches_every_package_and_says_why() {
    let pnpm = "pnpm-workspace.yaml";
    for (top, reason) in [
        (vec![("package.json", "{}")], "names the packages"),
        (vec![("package.json", "{,")], "package.json does not read"),
        (
            vec![("package.json", "{}"), (pnpm, "packages:\n  a: b\n")],
            "pnpm-workspace.yaml do not read",
        ),
        (
            vec![("package.json", r#"{"workspaces": ["packages/{a"]}"#)],
            "does not parse",
        ),
        (vec![], "there is no package.json at the top"),
    ] {
        let here = of_scripts(&top);
        let ends = ends(Workspace::JavaScript, &here, &here);
        let why = ends.unread().unwrap_or_else(|| panic!("read {top:?}"));
        assert!(why.contains(reason), "{why}");
        let names = reached(&ends, &["packages/c/index.js"]);
        assert!(
            ["@s/a", "@s/b", "packages/c"]
                .iter()
                .all(|name| names.iter().any(|reached| reached == name)),
            "{names:?}"
        );
    }
}

#[test]
fn a_nested_package_is_named_by_its_folder_from_the_top() {
    let here = Repository::of_crates(&[("a", "")]);
    here.written(|files| {
        let packages = Workspace::Cargo.packages(files).unwrap();
        assert_eq!(packages[0].directory(), "crates/a");
    });
}

fn kept_for<'p>(here: &Repository, package: &str, paths: &[&'p str]) -> Option<Vec<&'p str>> {
    let packages = here
        .written(|files| Workspace::Cargo.packages(files))
        .unwrap();
    let package = packages.iter().find(|one| one.name == package).unwrap();
    let built_from = BuiltFrom::of(package, &packages)?;
    let kept = paths
        .iter()
        .copied()
        .filter(|path| built_from.or_no_package_holds(path));
    Some(kept.collect())
}

#[test]
fn a_package_is_built_from_itself_what_it_depends_on_and_the_files_of_no_package() {
    let here = Repository::of_crates(&[("a", ""), ("b", ON_A), ("c", TESTED_WITH_B)]);
    let paths = ["Cargo.lock", "crates/a/x", "crates/b/x", "crates/c/x"];
    assert_eq!(kept_for(&here, "a", &paths).unwrap(), paths[..2]);
    assert_eq!(kept_for(&here, "b", &paths).unwrap(), paths[..3]);
    assert_eq!(kept_for(&here, "c", &paths).unwrap(), paths);
}

#[test]
fn a_package_that_depends_on_a_folder_that_is_no_member_is_built_from_nobody_knows_what() {
    let mut here = Repository::of_crates(&[
        ("b", "[dependencies]\nleft = { path = \"../c/left\" }\n"),
        ("c", ""),
    ]);
    here.files[0].1 = LOCKED.replace(
        "[\"crates/*\"]",
        "[\"crates/*\"]\nexclude = [\"crates/c/left\"]",
    );
    here.files.push(
        (
            "crates/c/left/Cargo.toml",
            "[package]\nname = \"left\"\nversion = \"0.1.0\"\n",
        )
            .into_strings(),
    );
    here.files
        .push(("crates/c/left/src/lib.rs", "").into_strings());
    assert_eq!(kept_for(&here, "b", &["Cargo.lock"]), None);
    assert!(kept_for(&here, "c", &["Cargo.lock"]).is_some());
}
