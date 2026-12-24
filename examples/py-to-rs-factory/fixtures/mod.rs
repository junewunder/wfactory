#![allow(dead_code)]

pub mod catalogue;
pub mod parcels;

use std::path::{Path, PathBuf};
use std::process::Command;

use py_to_rs_factory::{Error, Exchanged};

use Value::{Real, Text, Whole};
use catalogue::CATALOGUE;
use parcels::PARCELS;

pub const LIBRARIES: [&Library; 2] = [&CATALOGUE, &PARCELS];

pub struct Library {
    pub name: &'static str,
    pub package: &'static str,
    pub ports: &'static str,
    pub files: &'static [(&'static str, &'static str)],
    pub right: &'static [(&'static str, &'static str)],
    pub waived: &'static [Waived],
}

pub struct Waived {
    pub name: &'static str,
    pub words: &'static str,
}

pub struct Seeded {
    pub origin: PathBuf,
    pub repo: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Text(&'static str),
    Whole(i64),
    Real(f64),
}

impl From<Value> for Exchanged {
    fn from(value: Value) -> Exchanged {
        match value {
            Text(text) => Exchanged::Text(String::from(text)),
            Whole(whole) => Exchanged::Whole(whole.to_string()),
            Real(real) => Exchanged::Real(real),
        }
    }
}

pub type Input = &'static [Value];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port {
    pub name: &'static str,
    pub code: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wrong {
    pub port: Port,
    pub mistake: &'static str,
    pub shown_by: Input,
}

pub struct Ports {
    pub signature: &'static str,
    pub right: &'static [Port],
    pub wrong: &'static [Wrong],
    pub ordinary: &'static [Input],
    pub edges: &'static [Input],
}

pub struct Function {
    pub name: &'static str,
    pub source: &'static str,
    pub ports: Option<Ports>,
}

impl Ports {
    pub fn every_input(&self) -> Vec<Input> {
        let shown = self.wrong.iter().map(|wrong| wrong.shown_by);
        self.ordinary
            .iter()
            .chain(self.edges)
            .copied()
            .chain(shown)
            .collect()
    }
}

impl Library {
    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        for (path, text) in self.files {
            let path = dir.join(path);
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            std::fs::write(path, text)?;
        }
        Ok(())
    }

    pub fn seed(&self, dir: &Path) -> Result<Seeded, Error> {
        std::fs::create_dir_all(dir)?;
        let origin = dir.join("origin.git");
        let repo = dir.join("repo");
        git(dir, &["init", "-q", "--bare", "-b", "main", "origin.git"])?;
        git(dir, &["clone", "-q", "origin.git", "repo"])?;
        std::fs::write(repo.join(".gitignore"), ".wf/\n__pycache__/\n")?;
        self.write(&repo)?;
        git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
        git(&repo, &["add", "-A"])?;
        git(&repo, &["commit", "-q", "-m", "seed the Python library"])?;
        git(&repo, &["push", "-q", "origin", "main"])?;
        Ok(Seeded { origin, repo })
    }
}

pub fn write_library(dir: &Path) -> std::io::Result<()> {
    CATALOGUE.write(dir)
}

pub fn seed(dir: &Path) -> Result<Seeded, Error> {
    CATALOGUE.seed(dir)
}

fn git(dir: &Path, args: &[&str]) -> Result<(), Error> {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=py-to-rs-seed",
            "-c",
            "user.email=py-to-rs-seed@localhost",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|error| format!("git: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "git {} in {}: {}",
        args.join(" "),
        dir.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
    .into())
}
