use std::collections::BTreeMap;
use std::io::Error;
use std::path::{Path, PathBuf};

const COMPILED: &str = concat!(env!("OUT_DIR"), "/stand-in");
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
        for made in ["units", "runtime"] {
            std::fs::create_dir_all(dir.join(made))?;
        }
        let mut environment: BTreeMap<&str, String> = A_USER_MANAGER_GIVES
            .into_iter()
            .filter_map(|name| Some((name, std::env::var(name).ok()?)))
            .collect();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let after_the_stand_in =
            std::env::join_paths(std::iter::once(dir.clone()).chain(std::env::split_paths(&path)))
                .map_err(Error::other)?;
        environment.insert("PATH", after_the_stand_in.to_string_lossy().into_owned());
        let runtime = dir.join("runtime").to_string_lossy().into_owned();
        environment.insert(RUNTIME_DIR_ENV, runtime);
        let entries = environment
            .iter()
            .map(|(name, value)| format!("{name}={value}"));
        let manager: Vec<String> = std::iter::once(std::process::id().to_string())
            .chain(entries)
            .collect();
        std::fs::write(dir.join("manager"), manager.join("\0"))?;
        for name in [SYSTEMCTL, SYSTEMD_RUN] {
            std::os::unix::fs::symlink(COMPILED, dir.join(name))?;
        }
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
    use std::process::Command;

    use super::*;

    fn answers(stand_in: &StandIn) {
        let asked = Command::new(stand_in.systemctl())
            .args(["show", "-p", "Version"])
            .env_clear()
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&asked.stdout),
            "Version=stand-in\n",
            "{}",
            String::from_utf8_lossy(&asked.stderr)
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "runs a stand-in for systemd, which is built only for Linux"
    )]
    fn stand_ins_first_called_at_the_same_moment_all_answer_and_all_are_the_one_program_the_build_compiled()
     {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("a \"shared\" folder");
        let install = |name: &str| StandIn::install(shared.join(name)).unwrap();
        let first: Vec<StandIn> = (0..8).map(|n| install(&n.to_string())).collect();
        std::thread::scope(|scope| {
            for stand_in in &first {
                scope.spawn(|| answers(stand_in));
            }
        });
        let later = install("later");
        answers(&later);
        for stand_in in first.iter().chain([&later]) {
            for program in [stand_in.systemctl(), stand_in.systemd_run()] {
                assert_eq!(std::fs::read_link(program).unwrap(), Path::new(COMPILED));
            }
        }
    }
}
