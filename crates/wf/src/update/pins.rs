use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;
use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::install::without_a_sign_in;

const SECTIONS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
const OTHER_WAYS_TO_NAME_A_COMMIT: [&str; 2] = ["branch", "tag"];

fn shown(address: &str) -> String {
    if address.starts_with("http") {
        without_a_sign_in(address)
    } else {
        address.to_owned()
    }
}

fn as_cargo_tells_addresses_apart(address: &str) -> String {
    let address = address.trim_end_matches('/');
    let address = if address.contains("github.com") {
        address.to_lowercase()
    } else {
        address.to_owned()
    };
    address
        .strip_suffix(".git")
        .map(str::to_owned)
        .unwrap_or(address)
}

fn is_the_same_repository(one: &str, other: &str) -> bool {
    as_cargo_tells_addresses_apart(&shown(one)) == as_cargo_tells_addresses_apart(&shown(other))
}

pub fn with_pins_moved(
    texts: &BTreeMap<PathBuf, String>,
    repository: &str,
    to: &str,
) -> anyhow::Result<BTreeMap<PathBuf, String>> {
    let mut manifests = BTreeMap::new();
    for (path, text) in texts {
        let manifest: DocumentMut = text
            .parse()
            .with_context(|| format!("cannot understand {}", path.display()))?;
        manifests.insert(path, manifest);
    }
    let mut spelled = BTreeSet::new();
    for manifest in manifests.values_mut() {
        each_pin(manifest, repository, &mut |pin| {
            spelled.insert(revision_of(pin).map(str::to_owned));
        });
    }
    let all_there_and_alike = match spelled.pop_first() {
        Some(Some(revision)) => {
            spelled.is_empty()
                && !revision.is_empty()
                && to.starts_with(&revision.to_ascii_lowercase())
        }
        Some(None) => false,
        None => true,
    };
    if all_there_and_alike {
        return Ok(BTreeMap::new());
    }
    Ok(manifests
        .into_iter()
        .filter_map(|(path, mut manifest)| {
            let mut changed = false;
            each_pin(&mut manifest, repository, &mut |pin| {
                changed |= move_pin(pin, to);
            });
            changed.then(|| (path.clone(), manifest.to_string()))
        })
        .collect())
}

fn each_pin(manifest: &mut DocumentMut, repository: &str, see: &mut dyn FnMut(&mut dyn TableLike)) {
    each_pin_in(manifest.as_table_mut(), repository, see);
    if let Some(workspace) = manifest
        .get_mut("workspace")
        .and_then(Item::as_table_like_mut)
    {
        each_pin_in(workspace, repository, see);
    }
    if let Some(targets) = manifest.get_mut("target").and_then(Item::as_table_like_mut) {
        for (_, target) in targets.iter_mut() {
            if let Some(target) = target.as_table_like_mut() {
                each_pin_in(target, repository, see);
            }
        }
    }
}

fn each_pin_in(
    table: &mut dyn TableLike,
    repository: &str,
    see: &mut dyn FnMut(&mut dyn TableLike),
) {
    for section in SECTIONS {
        let Some(dependencies) = table.get_mut(section).and_then(Item::as_table_like_mut) else {
            continue;
        };
        for (_, dependency) in dependencies.iter_mut() {
            let Some(dependency) = dependency.as_table_like_mut() else {
                continue;
            };
            let from_there = dependency
                .get("git")
                .and_then(Item::as_str)
                .is_some_and(|git| is_the_same_repository(git, repository));
            if from_there {
                see(dependency);
            }
        }
    }
}

fn revision_of(pin: &dyn TableLike) -> Option<&str> {
    pin.get("rev").and_then(Item::as_str)
}

fn move_pin(pin: &mut dyn TableLike, to: &str) -> bool {
    if revision_of(pin) == Some(to) {
        return false;
    }
    for name in OTHER_WAYS_TO_NAME_A_COMMIT {
        pin.remove(name);
    }
    match pin.get_mut("rev").and_then(Item::as_value_mut) {
        Some(rev) => {
            let around = rev.decor().clone();
            *rev = Value::from(to);
            *rev.decor_mut() = around;
        }
        None => {
            pin.insert("rev", toml_edit::value(to));
        }
    }
    true
}

#[derive(Deserialize)]
struct LockFile {
    #[serde(default)]
    package: Vec<LockedPackage>,
}

#[derive(Deserialize)]
struct LockedPackage {
    name: String,
    source: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Locked {
    pub package: String,
    pub revision: String,
    address: String,
    reference: String,
}

impl Locked {
    pub fn is_at(&self, commit: &str) -> bool {
        self.revision == commit
    }

    pub fn source(&self) -> String {
        format!("{}{}", shown(&self.address), self.reference)
    }

    fn is_another_copy_of(&self, other: &Locked) -> bool {
        let source = |locked: &Locked| {
            (
                as_cargo_tells_addresses_apart(&locked.address),
                locked.reference.clone(),
            )
        };
        self.package == other.package && source(self) != source(other)
    }
}

pub fn held_more_than_once(locked: &[Locked]) -> Vec<&Locked> {
    locked
        .iter()
        .filter(|one| locked.iter().any(|other| one.is_another_copy_of(other)))
        .collect()
}

pub fn locked_from(lock_file: &Path, repository: &str) -> anyhow::Result<Vec<Locked>> {
    let cannot = || format!("cannot read {}", lock_file.display());
    let text = std::fs::read_to_string(lock_file).with_context(cannot)?;
    locked_in(&text, repository).with_context(cannot)
}

fn locked_in(text: &str, repository: &str) -> anyhow::Result<Vec<Locked>> {
    let lock: LockFile = toml::from_str(text)?;
    Ok(lock
        .package
        .into_iter()
        .filter_map(|locked| {
            let (address, revision) = locked
                .source
                .as_deref()?
                .strip_prefix("git+")?
                .rsplit_once('#')?;
            let (address, reference) = address.split_at(address.find('?').unwrap_or(address.len()));
            is_the_same_repository(address, repository).then(|| Locked {
                package: locked.name,
                revision: revision.to_owned(),
                address: address.to_owned(),
                reference: reference.to_owned(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::{held_more_than_once, locked_in, with_pins_moved};

    const REPOSITORY: &str = "https://github.com/example/wf";
    const TO: &str = "ffffffffffffffffffffffffffffffffffffffff";

    fn moved<const N: usize>(manifests: [&str; N]) -> Vec<(usize, String)> {
        let texts: BTreeMap<PathBuf, String> = (0..)
            .zip(manifests)
            .map(|(at, text): (usize, _)| (PathBuf::from(at.to_string()), text.to_owned()))
            .collect();
        with_pins_moved(&texts, REPOSITORY, TO)
            .unwrap()
            .into_iter()
            .map(|(path, text)| (path.to_str().unwrap().parse().unwrap(), text))
            .collect()
    }

    fn pinned(revisions: &[&str]) -> String {
        let pins: Vec<String> = revisions
            .iter()
            .enumerate()
            .map(|(at, revision)| {
                format!("crate{at} = {{ git = \"{REPOSITORY}\", rev = \"{revision}\" }}\n")
            })
            .collect();
        format!("[dependencies]\n{}", pins.concat())
    }

    #[test]
    fn every_dependency_on_the_repository_moves_and_all_else_stays_as_it_was_written() {
        let before = r#"# the harness
[dependencies]
wf = { git = "https://github.com/example/wf", rev = "aaaa" } # pinned
guards = { rev = "aaaa", git = "https://github.com/Example/wf.git" }
other = { git = "https://github.com/example/other", rev = "aaaa" }
clap = "4"

[dev-dependencies.test-services]
git = "https://github.com/example/wf/"
branch = "main"

[target.'cfg(unix)'.build-dependencies]
os = { git = "https://github.com/example/wf", tag = "v1" }

[workspace.dependencies]
lane = { git = "https://github.com/example/wf", rev = "aaaa" }
"#;
        let after = format!(
            r#"# the harness
[dependencies]
wf = {{ git = "https://github.com/example/wf", rev = "{TO}" }} # pinned
guards = {{ rev = "{TO}", git = "https://github.com/Example/wf.git" }}
other = {{ git = "https://github.com/example/other", rev = "aaaa" }}
clap = "4"

[dev-dependencies.test-services]
git = "https://github.com/example/wf/"
rev = "{TO}"

[target.'cfg(unix)'.build-dependencies]
os = {{ git = "https://github.com/example/wf", rev = "{TO}" }}

[workspace.dependencies]
lane = {{ git = "https://github.com/example/wf", rev = "{TO}" }}
"#
        );
        assert_eq!(moved([before]), [(0, after)]);
    }

    #[test]
    fn a_commit_spelled_in_two_ways_is_written_in_one_and_one_spelled_alike_stays() {
        let short = &TO[..7];
        let upper = short.to_uppercase();
        for alike in [TO, short, &upper] {
            let manifest = pinned(&[alike, alike]);
            assert_eq!(moved([&manifest, &manifest]), [], "{alike}");
        }
        let whole = pinned(&[TO, TO]);
        for mixed in [[short, "aaaa"], [short, TO], [TO, short], [short, &upper]] {
            assert_eq!(moved([&pinned(&mixed)]), [(0, whole.clone())], "{mixed:?}");
        }
        assert_eq!(
            moved([&pinned(&[short, short]), &whole]),
            [(0, whole.clone())],
            "two manifests of one harness are spelled alike too"
        );
    }

    #[test]
    fn the_lock_file_tells_which_commit_each_package_of_the_repository_is_at() {
        let lock = r#"version = 4
[[package]]
name = "clap"
version = "4.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "harness"
version = "0.1.0"

[[package]]
name = "wf"
version = "0.1.0"
source = "git+https://github.com/example/wf?rev=ffff#ffff0000"

[[package]]
name = "wf"
version = "0.1.0"
source = "git+https://github.com/example/wf.git?rev=aaaa#aaaa0000"

[[package]]
name = "other"
version = "0.1.0"
source = "git+https://github.com/example/other#bbbb0000"
"#;
        let locked = locked_in(lock, REPOSITORY).unwrap();
        let at: Vec<(&str, &str)> = locked
            .iter()
            .map(|locked| (locked.package.as_str(), locked.revision.as_str()))
            .collect();
        assert_eq!(at, [("wf", "ffff0000"), ("wf", "aaaa0000")]);
    }

    #[test]
    fn a_package_locked_from_two_sources_is_held_twice_though_both_are_at_one_commit() {
        let held = |sources: &[(&str, &str)]| -> Vec<String> {
            let packages: Vec<String> = sources
                .iter()
                .map(|(name, source)| {
                    format!("[[package]]\nname = \"{name}\"\nsource = \"git+{source}#{TO}\"\n")
                })
                .collect();
            held_more_than_once(&locked_in(&packages.concat(), REPOSITORY).unwrap())
                .into_iter()
                .map(|locked| format!("{} {}", locked.package, locked.source()))
                .collect()
        };
        let whole = format!("{REPOSITORY}?rev={TO}");
        for other in ["?rev=fffffff", "?branch=main", "?tag=v1", ""] {
            let other = format!("{REPOSITORY}{other}");
            assert_eq!(
                held(&[("wf", &whole), ("wf", &other), ("guards", &whole)]),
                [format!("wf {whole}"), format!("wf {other}")]
            );
        }
        let signed_in = whole.replace("https://", "https://me:a-secret@");
        assert_eq!(
            held(&[("wf", &whole), ("wf", &signed_in)]),
            [format!("wf {whole}"), format!("wf {whole}")],
            "cargo takes the sign-in for a part of the address, and it is not shown"
        );
        let same = format!("https://github.com/Example/wf.git?rev={TO}");
        assert!(held(&[("wf", &whole), ("wf", &same), ("guards", &same)]).is_empty());
    }
}
