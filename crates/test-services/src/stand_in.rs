use std::collections::BTreeMap;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

use serde_json::json;

const COMPILED_ONCE_IN: &str = env!("OUT_DIR");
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
        StandIn::install_with_module_in(Path::new(COMPILED_ONCE_IN), dir.into())
    }

    fn install_with_module_in(modules: &Path, dir: PathBuf) -> std::io::Result<StandIn> {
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
        let program = format!(
            "#!{} -IS\nimport sys\n\nsys.path.append({})\nimport stand_in\n\nstand_in.answers({})\n",
            python.display(),
            json!(modules.to_string_lossy()),
            json!({"owner": std::process::id(), "environment": environment}),
        );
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

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;
    use std::process::Command;

    use super::*;

    fn answers(stand_in: &StandIn) {
        let asked = Command::new(stand_in.systemctl())
            .args(["show", "-p", "Version"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&asked.stdout),
            "Version=stand-in\n",
            "{}",
            String::from_utf8_lossy(&asked.stderr)
        );
    }

    fn compiled_in(modules: &Path) -> Vec<(PathBuf, u64)> {
        std::fs::read_dir(modules.join("__pycache__"))
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| (entry.path(), entry.metadata().unwrap().ino()))
            .collect()
    }

    #[test]
    fn stand_ins_first_called_at_the_same_moment_all_answer_and_later_ones_use_what_they_compiled()
    {
        let dir = tempfile::tempdir().unwrap();
        let modules = dir.path().join("a \"shared\" folder");
        std::fs::create_dir(&modules).unwrap();
        std::fs::copy(
            Path::new(COMPILED_ONCE_IN).join("stand_in.py"),
            modules.join("stand_in.py"),
        )
        .unwrap();
        let install =
            |name: &str| StandIn::install_with_module_in(&modules, dir.path().join(name)).unwrap();
        let first: Vec<StandIn> = (0..8).map(|n| install(&n.to_string())).collect();
        std::thread::scope(|scope| {
            for stand_in in &first {
                scope.spawn(|| answers(stand_in));
            }
        });
        let compiled = compiled_in(&modules);
        assert_eq!(compiled.len(), 1, "{compiled:?}");
        answers(&install("later"));
        assert_eq!(compiled_in(&modules), compiled, "it was compiled again");
    }
}
