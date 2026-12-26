use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde_json::json;

use crate::install::Install;

pub(crate) const CRATE: &str = "harness";
const MANIFEST: &str = "harness/Cargo.toml";
const IGNORED: &str = "/target\n";

#[derive(Debug, Clone, Copy)]
pub struct ExampleCrate {
    pub name: &'static str,
    pub source: &'static str,
    pub dependencies: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub enum WfFrom<'a> {
    Commit { url: &'a str, rev: &'a str },
    CrateHere(&'a Path),
}

#[derive(Debug)]
pub struct NewCrate {
    pub install: Install,
    manifest: String,
    source: String,
}

impl ExampleCrate {
    pub fn as_harness(&self, name: &str, wf: WfFrom<'_>) -> anyhow::Result<NewCrate> {
        let install = Install::new(name, MANIFEST, CRATE)?;
        let dependencies = self
            .dependencies
            .iter()
            .map(|dependency| Ok(format!("{dependency} = {}\n", wf.gives(dependency)?)))
            .collect::<anyhow::Result<String>>()?;
        let manifest = format!(
            "[package]\nname = \"{CRATE}\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\n{dependencies}\n[workspace]\n"
        );
        let named = self.replace_only(self.source, self.name, &install.name)?;
        let its_manifest = format!("examples/{}/Cargo.toml", self.name);
        let source = self.replace_only(&named, &its_manifest, &install.manifest)?;
        Ok(NewCrate {
            install,
            manifest,
            source,
        })
    }

    fn replace_only(&self, source: &str, held: &str, value: &str) -> anyhow::Result<String> {
        let literal = quoted(held);
        let found = source.matches(&literal).count();
        if found != 1 {
            bail!(
                "the main.rs of examples/{} holds {literal} {found} times, and the crate written from it replaces the only one: write it there once",
                self.name
            );
        }
        Ok(source.replacen(&literal, &quoted(value), 1))
    }
}

impl WfFrom<'_> {
    fn gives(&self, dependency: &str) -> anyhow::Result<String> {
        match self {
            WfFrom::Commit { url, rev } => Ok(format!(
                "{{ git = {}, rev = {} }}",
                quoted(url),
                quoted(rev)
            )),
            WfFrom::CrateHere(wf) => {
                let beside = if dependency == "wf" {
                    wf.to_path_buf()
                } else {
                    wf.join("..").join(dependency)
                };
                Ok(format!(
                    "{{ path = {} }}",
                    quoted(&crate_at(&beside, dependency)?)
                ))
            }
        }
    }
}

fn crate_at(path: &Path, name: &str) -> anyhow::Result<String> {
    let line_that_names_it = format!("name = \"{name}\"");
    let is_it = std::fs::read_to_string(path.join("Cargo.toml"))
        .is_ok_and(|manifest| manifest.lines().any(|line| line == line_that_names_it));
    if !is_it {
        bail!(
            "{} does not hold the {name} crate: give crates/wf in a checkout of wfactory",
            path.display()
        );
    }
    let absolute = path
        .canonicalize()
        .with_context(|| format!("cannot resolve {}", path.display()))?;
    absolute.to_str().map(str::to_owned).with_context(|| {
        format!(
            "{} is not UTF-8, which a manifest must be: move the checkout",
            absolute.display()
        )
    })
}

fn quoted(text: &str) -> String {
    json!(text).to_string()
}

impl NewCrate {
    pub fn refuse_if_there(repo: &Path) -> anyhow::Result<()> {
        let dir = repo.join(CRATE);
        match dir.symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| format!("cannot look at {}", dir.display())),
            Ok(_) => Err(is_there(&dir)),
        }
    }

    pub fn write(&self, repo: &Path) -> anyhow::Result<()> {
        self.write_and(repo, || Ok(()))
    }

    pub(crate) fn write_and(
        &self,
        repo: &Path,
        then: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let dir = repo.join(CRATE);
        std::fs::create_dir(&dir).map_err(|error| match error.kind() {
            ErrorKind::AlreadyExists => is_there(&dir),
            _ => anyhow::anyhow!("cannot make {}: {error}", dir.display()),
        })?;
        let written = self
            .write_files(&dir)
            .with_context(|| format!("cannot write the crate in {}", dir.display()))
            .and_then(|()| then());
        if written.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        written
    }

    fn write_files(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::write(dir.join("Cargo.toml"), &self.manifest)?;
        std::fs::write(dir.join(".gitignore"), IGNORED)?;
        std::fs::create_dir(dir.join("src"))?;
        std::fs::write(dir.join("src/main.rs"), &self.source)
    }

    pub fn files(&self) -> [PathBuf; 3] {
        ["Cargo.toml", "src/main.rs", ".gitignore"].map(|file| Path::new(CRATE).join(file))
    }
}

fn is_there(dir: &Path) -> anyhow::Error {
    anyhow::anyhow!(
        "{} is already there, and it is left as it is: move it away to start over",
        dir.display()
    )
}
