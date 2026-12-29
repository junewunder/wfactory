use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, bail};
use serde::Deserialize;

use crate::mac_check;

pub const HOLDS_THE_FEATURES: &str = "same-features";
const BUILDS_AT_ONCE: usize = 8;

pub const MESSAGE: &str = "a package tested on its own would build these dependencies with other features than the whole workspace does, so cargo compiles them again, with every package above them. Give the package the dev-dependency same-features.workspace = true, and name each dependency in crates/same-features/Cargo.toml with the features the whole workspace builds it with. What differs only on a mac goes there under target.'cfg(target_os = \"macos\")', in its build-dependencies where only build scripts and macros use it. A feature of a package of this workspace goes in the dev-dependencies of the package that is tested";
pub const RUNS_IN_A_BUILD: &str = "runs while other packages are built, so its dev-dependencies change the features those builds use: take same-features out of its Cargo.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltOn {
    ThisMachine,
    AMac,
}

impl BuiltOn {
    const EACH: &[BuiltOn] = if cfg!(target_vendor = "apple") {
        &[BuiltOn::ThisMachine]
    } else {
        &[BuiltOn::ThisMachine, BuiltOn::AMac]
    };

    fn told(self, found: &str) -> String {
        match self {
            BuiltOn::ThisMachine => found.to_owned(),
            BuiltOn::AMac => format!("on a mac {found}"),
        }
    }
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    targets: Vec<Target>,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Built {
    package: String,
    features: String,
}

fn built(tree: &str) -> BTreeSet<Built> {
    tree.lines()
        .filter_map(|line| line.trim_end_matches(" (*)").split_once('|'))
        .map(|(package, features)| Built {
            package: package.split(' ').take(2).collect::<Vec<_>>().join(" "),
            features: features.to_owned(),
        })
        .collect()
}

fn run_in_a_build(packages: &[Package]) -> BTreeSet<&str> {
    let macros = packages
        .iter()
        .filter(|package| {
            package
                .targets
                .iter()
                .any(|target| target.kind.iter().any(|kind| kind == "proc-macro"))
        })
        .map(|package| package.name.as_str());
    let of_build_scripts = packages
        .iter()
        .flat_map(|package| &package.dependencies)
        .filter(|dependency| dependency.kind.as_deref() == Some("build"))
        .map(|dependency| dependency.name.as_str());
    macros.chain(of_build_scripts).collect()
}

fn built_otherwise(whole: &str, alone: &BTreeMap<String, String>) -> Vec<String> {
    let whole = built(whole);
    alone
        .iter()
        .flat_map(|(tested, tree)| {
            built(tree)
                .difference(&whole)
                .map(|other| {
                    let usual: Vec<&str> = whole
                        .iter()
                        .filter(|built| built.package == other.package)
                        .map(|built| built.features.as_str())
                        .collect();
                    format!(
                        "{tested} alone builds {} with [{}], the workspace with [{}]",
                        other.package,
                        other.features,
                        usual.join("] and [")
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn said_by_cargo(root: &Path, on: BuiltOn, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut cargo = crate::cargo(root, args);
    if on == BuiltOn::AMac {
        cargo.envs(mac_check::compiler_that_says_it_runs_on_a_mac()?);
    }
    let output = crate::start(
        cargo
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
        crate::CARGO_REMEDY,
    )?
    .wait_with_output()?;
    if !output.status.success() {
        bail!(
            "cargo {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

fn tree(root: &Path, on: BuiltOn, of: &[&str]) -> anyhow::Result<String> {
    let mut args = vec!["tree", "--locked", "--color", "never"];
    args.extend(of);
    args.extend(["--edges", "normal,build,dev"]);
    args.extend(["--prefix", "none", "--format", "{p}|{f}"]);
    String::from_utf8(said_by_cargo(root, on, &args)?).context("cargo tree prints no UTF-8")
}

fn each_alone(
    root: &Path,
    on: BuiltOn,
    tested: &[&str],
) -> anyhow::Result<BTreeMap<String, String>> {
    let mut trees = BTreeMap::new();
    for some in tested.chunks(BUILDS_AT_ONCE) {
        let read = std::thread::scope(|scope| {
            let asked: Vec<_> = some
                .iter()
                .map(|name| (*name, scope.spawn(|| tree(root, on, &["--package", name]))))
                .collect();
            asked
                .into_iter()
                .map(|(name, asked)| {
                    let read = asked
                        .join()
                        .unwrap_or_else(|panicked| std::panic::resume_unwind(panicked))?;
                    Ok((name.to_owned(), read))
                })
                .collect::<anyhow::Result<Vec<_>>>()
        })?;
        trees.extend(read);
    }
    Ok(trees)
}

fn built_otherwise_on_each(root: &Path, tested: &[&str]) -> anyhow::Result<Vec<String>> {
    let mut found = Vec::new();
    for &on in BuiltOn::EACH {
        let whole = tree(root, on, &["--workspace"])?;
        let otherwise = built_otherwise(&whole, &each_alone(root, on, tested)?);
        found.extend(otherwise.iter().map(|line| on.told(line)));
    }
    Ok(found)
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let metadata = said_by_cargo(
        root,
        BuiltOn::ThisMachine,
        &["metadata", "--locked", "--no-deps", "--format-version", "1"],
    )?;
    let Metadata { packages } = serde_json::from_slice(&metadata)
        .context("cargo metadata prints what xtask cannot read, so its format may have changed")?;
    let run_in_a_build = run_in_a_build(&packages);
    if let Some(package) = packages.iter().find(|package| {
        run_in_a_build.contains(package.name.as_str())
            && package
                .dependencies
                .iter()
                .any(|dependency| dependency.name == HOLDS_THE_FEATURES)
    }) {
        bail!("{} {RUNS_IN_A_BUILD}", package.name);
    }
    let tested: Vec<&str> = packages
        .iter()
        .map(|package| package.name.as_str())
        .filter(|name| !run_in_a_build.contains(name))
        .collect();
    let found = built_otherwise_on_each(root, &tested)?;
    if found.is_empty() {
        return Ok(());
    }
    for line in &found {
        eprintln!("{line}");
    }
    bail!(MESSAGE)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{
        BuiltOn, Metadata, built_otherwise, built_otherwise_on_each, run_in_a_build, said_by_cargo,
        tree,
    };

    const WHOLE: &str =
        "pens v0.1.0 (/pens)|\nink v1.2.0|blue,red\nnib v2.0.0|\nnib v2.0.0|steel (*)";

    fn found(alone: &str) -> Vec<String> {
        let alone = BTreeMap::from([(String::from("pens"), String::from(alone))]);
        built_otherwise(WHOLE, &alone)
    }

    #[test]
    fn a_dependency_with_fewer_features_than_the_workspace_gives_it_is_named_with_both() {
        assert_eq!(
            found("pens v0.1.0 (/pens)|\nink v1.2.0|red"),
            ["pens alone builds ink v1.2.0 with [red], the workspace with [blue,red]"]
        );
    }

    #[test]
    fn a_dependency_built_in_one_of_the_ways_the_workspace_builds_it_is_fine() {
        assert_eq!(
            found("ink v1.2.0|blue,red (*)\nnib v2.0.0|steel\nnib v2.0.0|"),
            [""; 0]
        );
    }

    fn workspace(members: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"*\"]\nexclude = [\".cargo\"]\n",
        );
        for (name, rest) in members {
            write(
                &format!("{name}/Cargo.toml"),
                &format!(
                    "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{rest}"
                ),
            );
            write(&format!("{name}/src/lib.rs"), "");
        }
        write(".cargo/config.toml", "[term]\ncolor = \"always\"\n");
        let locks = ["generate-lockfile", "--offline"];
        said_by_cargo(root.path(), BuiltOn::ThisMachine, &locks).unwrap();
        root
    }

    #[test]
    fn features_that_only_a_mac_adds_for_a_dependency_or_a_build_script_are_found_on_any_machine() {
        const ON_A_MAC: &str = "[target.'cfg(target_os = \"macos\")'.dependencies]\n";
        let root = workspace(&[
            ("ink", "[features]\nred = []\n"),
            ("nib", "[features]\nsteel = []\ngold = []\n"),
            (
                "forge",
                &format!("{ON_A_MAC}nib = {{ path = \"../nib\", features = [\"gold\"] }}\n"),
            ),
            (
                "desk",
                "[dependencies]\nink.path = \"../ink\"\n[build-dependencies]\nnib = { path = \"../nib\", features = [\"steel\"] }\n",
            ),
            (
                "pens",
                &format!(
                    "{ON_A_MAC}ink = {{ path = \"../ink\", features = [\"red\"] }}\n[build-dependencies]\nforge.path = \"../forge\"\n"
                ),
            ),
        ]);
        let on_a_mac = BuiltOn::EACH.last().unwrap();
        let found = built_otherwise_on_each(root.path(), &["desk"]).unwrap();
        let of = |package: &str| found.iter().find(|line| line.contains(package)).cloned();
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(
            of(" ink "),
            Some(on_a_mac.told("desk alone builds ink v0.1.0 with [], the workspace with [red]"))
        );
        assert!(
            of(" nib ").is_some_and(|line| line.contains("with [steel], the workspace with")
                && line.contains("[gold,steel]")),
            "{found:?}"
        );
    }

    #[test]
    fn a_tree_is_read_without_the_colors_a_ci_runner_asks_cargo_for() {
        let root = workspace(&[
            ("ink", ""),
            ("nib", "[dependencies]\nink.path = \"../ink\"\n"),
            ("desk", "[dependencies]\nnib.path = \"../nib\"\n"),
            ("pens", "[dependencies]\nnib.path = \"../nib\"\n"),
        ]);
        let tree = tree(root.path(), BuiltOn::ThisMachine, &["--workspace"]).unwrap();
        assert!(
            tree.contains(" (*)\n") && !tree.contains('\u{1b}'),
            "{tree:?}"
        );
    }

    #[test]
    fn macros_and_what_build_scripts_use_are_the_packages_that_run_in_a_build() {
        let metadata: Metadata = serde_json::from_str(
            r#"{"packages": [
                {"name": "stamp", "targets": [{"kind": ["proc-macro"]}], "dependencies": []},
                {"name": "pens", "targets": [{"kind": ["lib"]}], "dependencies": [
                    {"name": "notes", "kind": "build"},
                    {"name": "ink", "kind": null},
                    {"name": "nib", "kind": "dev"}
                ]}
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            run_in_a_build(&metadata.packages),
            BTreeSet::from(["notes", "stamp"])
        );
    }
}
