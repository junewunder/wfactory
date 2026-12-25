use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, bail};
use serde::Deserialize;

pub const HOLDS_THE_FEATURES: &str = "same-features";
const BUILDS_AT_ONCE: usize = 8;

pub const MESSAGE: &str = "a package tested on its own would build these dependencies with other features than the whole workspace does, so cargo compiles them again, with every package above them. Give the package the dev-dependency same-features.workspace = true, and name each dependency in crates/same-features/Cargo.toml with the features the whole workspace builds it with. A feature of a package of this workspace goes in the dev-dependencies of the package that is tested";
pub const RUNS_IN_A_BUILD: &str = "runs while other packages are built, so its dev-dependencies change the features those builds use: take same-features out of its Cargo.toml";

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

fn said_by_cargo(root: &Path, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let output = crate::start(
        crate::cargo(root, args)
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

fn tree(root: &Path, of: &[&str]) -> anyhow::Result<String> {
    let mut args = vec!["tree", "--locked"];
    args.extend(of);
    args.extend(["--edges", "normal,build,dev"]);
    args.extend(["--prefix", "none", "--format", "{p}|{f}"]);
    String::from_utf8(said_by_cargo(root, &args)?).context("cargo tree prints no UTF-8")
}

fn each_alone(root: &Path, tested: &[&str]) -> anyhow::Result<BTreeMap<String, String>> {
    let mut trees = BTreeMap::new();
    for some in tested.chunks(BUILDS_AT_ONCE) {
        let read = std::thread::scope(|scope| {
            let asked: Vec<_> = some
                .iter()
                .map(|name| (*name, scope.spawn(|| tree(root, &["--package", name]))))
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

pub fn check(root: &Path) -> anyhow::Result<()> {
    let metadata = said_by_cargo(
        root,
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
    let found = built_otherwise(&tree(root, &["--workspace"])?, &each_alone(root, &tested)?);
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

    use super::{Metadata, built_otherwise, run_in_a_build};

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
