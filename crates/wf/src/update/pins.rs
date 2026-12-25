use std::path::Path;

use anyhow::Context;
use serde::Deserialize;
use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::install::without_a_sign_in;

const SECTIONS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
const OTHER_WAYS_TO_NAME_A_COMMIT: [&str; 2] = ["branch", "tag"];

fn as_cargo_tells_repositories_apart(address: &str) -> String {
    let address = if address.starts_with("http") {
        without_a_sign_in(address)
    } else {
        address.to_owned()
    };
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
    as_cargo_tells_repositories_apart(one) == as_cargo_tells_repositories_apart(other)
}

pub fn with_pins_moved(text: &str, repository: &str, to: &str) -> anyhow::Result<Option<String>> {
    let mut manifest: DocumentMut = text.parse()?;
    let mut changed = move_sections(manifest.as_table_mut(), repository, to);
    if let Some(workspace) = manifest
        .get_mut("workspace")
        .and_then(Item::as_table_like_mut)
    {
        changed |= move_sections(workspace, repository, to);
    }
    if let Some(targets) = manifest.get_mut("target").and_then(Item::as_table_like_mut) {
        for (_, target) in targets.iter_mut() {
            if let Some(target) = target.as_table_like_mut() {
                changed |= move_sections(target, repository, to);
            }
        }
    }
    Ok(changed.then(|| manifest.to_string()))
}

fn move_sections(table: &mut dyn TableLike, repository: &str, to: &str) -> bool {
    let mut changed = false;
    for section in SECTIONS {
        let Some(dependencies) = table.get_mut(section).and_then(Item::as_table_like_mut) else {
            continue;
        };
        for (_, dependency) in dependencies.iter_mut() {
            if let Some(dependency) = dependency.as_table_like_mut() {
                changed |= move_dependency(dependency, repository, to);
            }
        }
    }
    changed
}

fn move_dependency(dependency: &mut dyn TableLike, repository: &str, to: &str) -> bool {
    let from_there = dependency
        .get("git")
        .and_then(Item::as_str)
        .is_some_and(|git| is_the_same_repository(git, repository));
    let already_there = dependency
        .get("rev")
        .and_then(Item::as_str)
        .is_some_and(|rev| !rev.is_empty() && to.starts_with(&rev.to_ascii_lowercase()));
    if !from_there || already_there {
        return false;
    }
    for name in OTHER_WAYS_TO_NAME_A_COMMIT {
        dependency.remove(name);
    }
    match dependency.get_mut("rev").and_then(Item::as_value_mut) {
        Some(rev) => {
            let around = rev.decor().clone();
            *rev = Value::from(to);
            *rev.decor_mut() = around;
        }
        None => {
            dependency.insert("rev", toml_edit::value(to));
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
}

impl Locked {
    pub fn is_at(&self, commit: &str) -> bool {
        self.revision == commit
    }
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
            let address = address.split_once('?').map_or(address, |(plain, _)| plain);
            is_the_same_repository(address, repository).then(|| Locked {
                package: locked.name,
                revision: revision.to_owned(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{Locked, locked_in, with_pins_moved};

    const REPOSITORY: &str = "https://github.com/example/wf";
    const TO: &str = "ffffffffffffffffffffffffffffffffffffffff";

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
        assert_eq!(
            with_pins_moved(before, REPOSITORY, TO).unwrap().as_deref(),
            Some(after.as_str())
        );
        assert_eq!(with_pins_moved(&after, REPOSITORY, TO).unwrap(), None);
        let short = after.replace(TO, "FFFFfff");
        assert_eq!(with_pins_moved(&short, REPOSITORY, TO).unwrap(), None);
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
        let at = |revision: &str| Locked {
            package: String::from("wf"),
            revision: revision.to_owned(),
        };
        assert_eq!(
            locked_in(lock, REPOSITORY).unwrap(),
            [at("ffff0000"), at("aaaa0000")]
        );
    }
}
