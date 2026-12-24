use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};
use toml::{Table, Value};

use crate::install::without_a_sign_in;

pub const PACKAGE: &str = "wf";
pub const MANIFEST_NAME: &str = "Cargo.toml";
const IN_THE_PROGRAM: &[&str] = &["dependencies"];
const IN_ITS_BUILD: &[&str] = &["dependencies", "build-dependencies"];

pub enum Manifests<'a> {
    InCheckout(&'a Path),
    AtCommit(BTreeMap<PathBuf, String>),
}

impl Manifests<'_> {
    fn text(&self, path: &Path) -> anyhow::Result<Option<String>> {
        match self {
            Manifests::InCheckout(top) => match std::fs::read_to_string(top.join(path)) {
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                read => Ok(Some(read?)),
            },
            Manifests::AtCommit(texts) => Ok(texts.get(path).cloned()),
        }
    }

    fn table_if_there(&self, path: &Path) -> anyhow::Result<Option<Table>> {
        let cannot = || format!("cannot read {}", path.display());
        self.text(path)
            .with_context(cannot)?
            .map(|text| text.parse().with_context(cannot))
            .transpose()
    }

    fn table(&self, path: &Path) -> anyhow::Result<Table> {
        self.table_if_there(path)?
            .with_context(|| format!("cannot read {}: there is no such file", path.display()))
    }
}

fn within_the_repository(path: &Path) -> anyhow::Result<PathBuf> {
    let mut plain = PathBuf::new();
    for part in path.components() {
        let inside = match part {
            Component::ParentDir => plain.pop(),
            Component::CurDir => true,
            Component::Normal(name) => {
                plain.push(name);
                true
            }
            Component::RootDir | Component::Prefix(_) => false,
        };
        if !inside {
            bail!("{} is outside the repository", path.display());
        }
    }
    Ok(plain)
}

fn folder_of(manifest: &Path) -> &Path {
    manifest.parent().unwrap_or(Path::new(""))
}

fn inherits(dependency: &Value) -> bool {
    dependency.get("workspace").and_then(Value::as_bool) == Some(true)
}

fn dependencies<'t>(
    manifest: &'t Table,
    sections: &'t [&str],
) -> impl Iterator<Item = (&'t String, &'t Value)> {
    let for_targets = manifest
        .get("target")
        .and_then(Value::as_table)
        .into_iter()
        .flat_map(Table::values)
        .filter_map(Value::as_table);
    std::iter::once(manifest)
        .chain(for_targets)
        .flat_map(|table| sections.iter().filter_map(|section| table.get(*section)))
        .filter_map(Value::as_table)
        .flatten()
}

struct Shared {
    folder: PathBuf,
    table: Table,
}

impl Shared {
    fn by(manifests: &Manifests, manifest: &Path, own: &Table) -> anyhow::Result<Shared> {
        let crate_dir = folder_of(manifest);
        if own.contains_key("workspace") {
            return Ok(Shared {
                folder: crate_dir.to_owned(),
                table: own.clone(),
            });
        }
        let named = own
            .get("package")
            .and_then(|package| package.get("workspace"))
            .and_then(Value::as_str);
        if let Some(named) = named {
            let folder = within_the_repository(&crate_dir.join(named))?;
            let table = manifests.table(&folder.join(MANIFEST_NAME))?;
            return Ok(Shared { folder, table });
        }
        for folder in crate_dir.ancestors().skip(1) {
            if let Some(table) = manifests.table_if_there(&folder.join(MANIFEST_NAME))?
                && table.contains_key("workspace")
            {
                return Ok(Shared {
                    folder: folder.to_owned(),
                    table,
                });
            }
        }
        bail!(
            "{} inherits dependencies from a workspace, and no {MANIFEST_NAME} above it in this repository has one",
            manifest.display()
        )
    }

    fn dependency(&self, name: &str) -> Option<&Value> {
        self.table.get("workspace")?.get("dependencies")?.get(name)
    }
}

struct Written {
    package: String,
    dependency: Value,
    relative_to: PathBuf,
}

fn written(
    manifests: &Manifests,
    manifest: &Path,
    sections: &[&str],
) -> anyhow::Result<Vec<Written>> {
    let own = manifests.table(manifest)?;
    let shared = dependencies(&own, sections)
        .any(|(_, dependency)| inherits(dependency))
        .then(|| Shared::by(manifests, manifest, &own))
        .transpose()?;
    Ok(dependencies(&own, sections)
        .filter_map(|(name, dependency)| {
            let (dependency, relative_to) = if inherits(dependency) {
                let shared = shared.as_ref()?;
                (shared.dependency(name)?, shared.folder.as_path())
            } else {
                (dependency, folder_of(manifest))
            };
            let package = dependency.get("package").and_then(Value::as_str);
            Some(Written {
                package: package.unwrap_or(name).to_owned(),
                dependency: dependency.clone(),
                relative_to: relative_to.to_owned(),
            })
        })
        .collect())
}

pub fn crates_used(manifests: &Manifests, manifest: &str) -> anyhow::Result<BTreeSet<PathBuf>> {
    let mut used = BTreeSet::new();
    let mut unread = vec![PathBuf::from(manifest)];
    while let Some(manifest) = unread.pop() {
        for written in written(manifests, &manifest, IN_ITS_BUILD)? {
            let Some(folder) = written.dependency.get("path").and_then(Value::as_str) else {
                continue;
            };
            let folder =
                within_the_repository(&written.relative_to.join(folder)).with_context(|| {
                    format!(
                        "{} builds {} from a folder",
                        manifest.display(),
                        written.package
                    )
                })?;
            if used.insert(folder.clone()) {
                unread.push(folder.join(MANIFEST_NAME));
            }
        }
    }
    Ok(used)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub repository: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Folder(String),
    Commit(Pin),
}

impl Source {
    pub fn read(manifests: &Manifests, manifest: &str) -> anyhow::Result<Source> {
        written(manifests, Path::new(manifest), IN_THE_PROGRAM)?
            .into_iter()
            .find(|written| written.package == PACKAGE)
            .map(|written| Source::of(manifest, &written.dependency))
            .with_context(|| {
                format!("{manifest} has no dependency on {PACKAGE}, so it pins no commit of it")
            })?
    }

    fn of(manifest: &str, dependency: &Value) -> anyhow::Result<Source> {
        let field = |name: &str| dependency.get(name).and_then(Value::as_str);
        if let Some(folder) = field("path") {
            return Ok(Source::Folder(folder.to_owned()));
        }
        let Some(address) = field("git") else {
            bail!(
                "the dependency on {PACKAGE} that {manifest} builds with has neither git nor path, so it names no commit: write it with git = \"URL\" and rev = \"COMMIT\""
            );
        };
        let revision = field("rev")
            .filter(|rev| {
                (4..=64).contains(&rev.len()) && rev.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .with_context(|| {
                format!(
                    "the dependency on {PACKAGE} that {manifest} builds with is not pinned to one commit: give it rev = \"COMMIT\", with the commit's id"
                )
            })?;
        Ok(Source::Commit(Pin {
            repository: if address.starts_with("http") {
                without_a_sign_in(address)
            } else {
                address.to_owned()
            },
            revision: revision.to_ascii_lowercase(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Manifests, Pin, Source, crates_used};

    fn read(files: &[(&str, &str)]) -> Result<Source, String> {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/"))).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Source::read(&Manifests::InCheckout(dir.path()), "harness/Cargo.toml")
            .map_err(|why| format!("{why:#}"))
    }

    fn pinned(repository: &str, revision: &str) -> Result<Source, String> {
        Ok(Source::Commit(Pin {
            repository: repository.to_owned(),
            revision: revision.to_owned(),
        }))
    }

    #[test]
    fn the_pin_is_read_wherever_cargo_would_read_it() {
        let git = r#"{ git = "https://example.test/wf", rev = "85F72cd" }"#;
        let found = pinned("https://example.test/wf", "85f72cd");
        for own in [
            format!("[dependencies]\nclap = \"4\"\nwf = {git}"),
            String::from("[dependencies.wf]\ngit = \"https://example.test/wf\"\nrev = \"85f72cd\""),
            format!("[target.'cfg(unix)'.dependencies]\nwf = {git}"),
            String::from(
                "[dependencies]\nframework = { package = \"wf\", git = \"https://me:a-secret@example.test/wf\", rev = \"85f72cd\" }",
            ),
            format!("[workspace.dependencies]\nwf = {git}\n[dependencies]\nwf.workspace = true"),
        ] {
            assert_eq!(read(&[("harness/Cargo.toml", &own)]), found, "{own}");
        }
        let shared = format!("[workspace.dependencies]\nwf = {git}");
        let inherits = "[dependencies]\nwf.workspace = true";
        let above = [("harness/Cargo.toml", inherits), ("Cargo.toml", &shared)];
        assert_eq!(read(&above), found);
        let named = format!("[package]\nworkspace = \"../crates\"\n{inherits}");
        let beside = [
            ("harness/Cargo.toml", named.as_str()),
            ("crates/Cargo.toml", &shared),
        ];
        assert_eq!(read(&beside), found);
    }

    #[test]
    fn an_ssh_address_keeps_the_user_it_signs_in_as() {
        let own = "[dependencies]\nwf = { git = \"ssh://git@example.test/wf\", rev = \"85f72cd\" }";
        assert_eq!(
            read(&[("harness/Cargo.toml", own)]),
            pinned("ssh://git@example.test/wf", "85f72cd")
        );
    }

    #[test]
    fn a_wf_built_from_a_folder_has_no_pin_and_one_with_no_commit_is_told_how_to_name_it() {
        let read = |own: &str| read(&[("harness/Cargo.toml", own)]);
        assert_eq!(
            read("[dependencies]\nwf = { path = \"../crates/wf\" }"),
            Ok(Source::Folder(String::from("../crates/wf")))
        );
        for (own, fix) in [
            ("[dependencies]\nwf = \"1\"", "rev = \"COMMIT\""),
            (
                "[dependencies]\nwf = { git = \"https://example.test/wf\" }",
                "not pinned to one commit",
            ),
            (
                "[dependencies]\nwf = { git = \"https://example.test/wf\", branch = \"main\" }",
                "not pinned to one commit",
            ),
            ("[dependencies]\nclap = \"4\"", "no dependency on wf"),
            ("[dependencies]\nwf.workspace = true", "from a workspace"),
        ] {
            let refused = read(own).unwrap_err();
            assert!(refused.contains(fix), "{refused}");
        }
    }

    #[test]
    fn the_crates_a_manifest_uses_are_followed_through_every_folder_it_builds_from() {
        let at = |files: &[(&str, &str)]| {
            Manifests::AtCommit(
                files
                    .iter()
                    .map(|(path, text)| (PathBuf::from(path), (*text).to_owned()))
                    .collect(),
            )
        };
        let harness = "[dependencies]\nwf.workspace = true\nclap = \"4\"\n[dev-dependencies]\ntesting = { path = \"../testing\" }";
        let shared = "[workspace.dependencies]\nwf = { path = \"crates/wf\" }";
        let wf = "[target.'cfg(unix)'.dependencies]\nstore = { path = \"../store\" }\n[build-dependencies]\nnotes = { path = \"../notes\" }";
        let files = [
            ("Cargo.toml", shared),
            ("harness/Cargo.toml", harness),
            ("crates/wf/Cargo.toml", wf),
            ("crates/store/Cargo.toml", ""),
            ("crates/notes/Cargo.toml", ""),
        ];
        let used = crates_used(&at(&files), "harness/Cargo.toml").unwrap();
        assert_eq!(
            used.into_iter().collect::<Vec<_>>(),
            ["crates/notes", "crates/store", "crates/wf"].map(PathBuf::from)
        );
        let missing = crates_used(&at(&files[..4]), "harness/Cargo.toml").unwrap_err();
        assert!(
            format!("{missing:#}").contains("crates/notes/Cargo.toml"),
            "{missing:#}"
        );
        let outside = [(
            "harness/Cargo.toml",
            "[dependencies]\nwf = { path = \"../../wf\" }",
        )];
        let outside = crates_used(&at(&outside), "harness/Cargo.toml").unwrap_err();
        assert!(
            format!("{outside:#}").contains("outside the repository"),
            "{outside:#}"
        );
    }
}
