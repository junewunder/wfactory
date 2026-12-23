use std::collections::BTreeMap;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

use serde_json::json;

const PROGRAM: &str = include_str!("stand_in.py");
const SYSTEMCTL: &str = "systemctl";
const SYSTEMD_RUN: &str = "systemd-run";
pub const RUNTIME_DIR_ENV: &str = "XDG_RUNTIME_DIR";
const A_USER_MANAGER_GIVES: [&str; 5] = ["HOME", "LANG", "LOGNAME", "SHELL", "USER"];

#[derive(Debug)]
pub struct StandIn {
    dir: PathBuf,
}

impl StandIn {
    pub fn install(dir: impl Into<PathBuf>) -> std::io::Result<StandIn> {
        let dir = dir.into();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let python = std::env::split_paths(&path)
            .map(|at| at.join("python3"))
            .find(|program| program.is_file())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::NotFound,
                    "the stand-in for systemd is a python3 program: put python3 on the PATH",
                )
            })?;
        for made in ["units", "runtime"] {
            std::fs::create_dir_all(dir.join(made))?;
        }
        let mut environment: BTreeMap<&str, String> = A_USER_MANAGER_GIVES
            .into_iter()
            .filter_map(|name| Some((name, std::env::var(name).ok()?)))
            .collect();
        let after_the_stand_in =
            std::env::join_paths(std::iter::once(dir.clone()).chain(std::env::split_paths(&path)))
                .map_err(Error::other)?;
        environment.insert("PATH", after_the_stand_in.to_string_lossy().into_owned());
        let runtime = dir.join("runtime").to_string_lossy().into_owned();
        environment.insert(RUNTIME_DIR_ENV, runtime);
        std::fs::write(
            dir.join("manager.json"),
            json!({"owner": std::process::id(), "environment": environment}).to_string(),
        )?;
        let program = format!("#!{} -ISB\n{PROGRAM}", python.display());
        os::write_program(dir.join(SYSTEMCTL), program)?;
        std::os::unix::fs::symlink(SYSTEMCTL, dir.join(SYSTEMD_RUN))?;
        Ok(StandIn { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.dir.join("runtime")
    }

    pub fn systemctl(&self) -> PathBuf {
        self.dir.join(SYSTEMCTL)
    }

    pub fn systemd_run(&self) -> PathBuf {
        self.dir.join(SYSTEMD_RUN)
    }

    pub fn started(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("started"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }
}
