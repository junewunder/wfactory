use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::{Files, Package, ROOT, Reads, directory_of, directory_shown};

pub(crate) const MANIFEST: &str = "Cargo.toml";
const TOML: &str = ".toml";
const SETTINGS_NOT_NAMED_TOML: [&str; 2] = ["rust-toolchain", ".cargo/config"];
const SOURCE: &str = ".rs";
const NAME: &str = "name";
const LIMIT: Duration = Duration::from_secs(60);
const INSTALLS_NO_TOOLCHAIN: (&str, &str) = ("RUSTUP_AUTO_INSTALL", "0");
const METADATA: [&str; 5] = [
    "metadata",
    "--no-deps",
    "--offline",
    "--format-version=1",
    "--manifest-path",
];

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Member>,
}

#[derive(Deserialize)]
struct Member {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    #[serde(default)]
    path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Target {
    src_path: PathBuf,
}

pub(crate) fn reads(path: &str) -> Reads {
    if path.ends_with(TOML) || SETTINGS_NOT_NAMED_TOML.contains(&path) {
        Reads::ItsText
    } else if path.ends_with(SOURCE) {
        Reads::ThatItIsThere
    } else {
        Reads::Nothing
    }
}

fn metadata(root: &Path) -> Result<Metadata, String> {
    let manifest = root.join(MANIFEST).into_os_string();
    let args: Vec<OsString> = METADATA
        .iter()
        .map(OsString::from)
        .chain([manifest])
        .collect();
    let mut env: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let (name, value) = INSTALLS_NO_TOOLCHAIN;
    env.insert(name.to_owned(), value.to_owned());
    let ran = os::run_given_only(&env, root, Path::new("cargo"), &args, LIMIT)
        .map_err(os::RunError::why)?;
    if !ran.succeeded() {
        let said = ran.stderr.split_whitespace().collect::<Vec<_>>().join(" ");
        let root = format!("{}/", root.display());
        return Err(format!(
            "cargo metadata failed: {}",
            said.replace(&root, "")
        ));
    }
    serde_json::from_str(&ran.stdout)
        .map_err(|error| format!("the answer of cargo metadata does not read: {error}"))
}

fn within(root: &Path, path: &Path) -> Option<String> {
    Some(path.strip_prefix(root).ok()?.to_str()?.to_owned())
}

pub(crate) fn packages(files: Files<'_>) -> Result<Vec<Package>, String> {
    let root = files
        .root
        .canonicalize()
        .map_err(|error| format!("the workspace's folder cannot be read: {error}"))?;
    let members: Vec<(String, Member)> = metadata(&root)?
        .packages
        .into_iter()
        .map(|member| {
            let manifest = within(&root, &member.manifest_path).ok_or_else(|| {
                format!("the package {} lies outside the repository", member.name)
            })?;
            Ok((directory_of(&manifest).to_owned(), member))
        })
        .collect::<Result<_, String>>()?;
    let mut by_name: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (directory, member) in &members {
        by_name.entry(&member.name).or_default().push(directory);
    }
    Ok(members
        .iter()
        .map(|(directory, member)| {
            let depends_on = member
                .dependencies
                .iter()
                .flat_map(|dependency| match &dependency.path {
                    Some(path) => within(&root, path).into_iter().collect(),
                    None => by_name
                        .get(dependency.name.as_str())
                        .into_iter()
                        .flatten()
                        .map(|directory| (*directory).to_owned())
                        .collect::<Vec<_>>(),
                })
                .collect();
            let package = Package::in_directory(member.name.clone(), directory);
            Package {
                holds: match directory.as_str() {
                    ROOT => held_by_the_root(&root, &member.targets),
                    _ => package.holds,
                },
                depends_on,
                ..package
            }
        })
        .collect())
}

fn held_by_the_root(root: &Path, targets: &[Target]) -> BTreeSet<String> {
    targets
        .iter()
        .filter_map(|target| within(root, &target.src_path))
        .map(|source| match directory_of(&source) {
            ROOT => source,
            directory => directory.to_owned(),
        })
        .collect()
}

pub(crate) fn name_in(manifest: &str, directory: &str) -> Option<String> {
    match manifest.parse::<toml::Table>() {
        Ok(read) => Some(
            read.get("package")?
                .get(NAME)
                .and_then(toml::Value::as_str)
                .map_or_else(|| directory_shown(directory), String::from),
        ),
        Err(_) => Some(name_in_a_broken(manifest).unwrap_or_else(|| directory_shown(directory))),
    }
}

fn name_in_a_broken(manifest: &str) -> Option<String> {
    manifest.lines().find_map(|line| {
        let value = line.trim().strip_prefix(NAME)?.trim_start();
        let name = value.strip_prefix('=')?.split('"').nth(1)?;
        (!name.is_empty()).then(|| name.to_owned())
    })
}
