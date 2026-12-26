use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};

use anyhow::{Context, ensure};

const CLEAN: &str = include_str!("clean.sh");
const GONE: &str = "the process that cleans up after the rehearsal is gone";

pub struct Cleaner {
    child: Child,
}

impl Cleaner {
    pub fn of(root: &Path, service_dir: &Path) -> anyhow::Result<Cleaner> {
        Cleaner::started(&mut cleaning(root, service_dir))
    }

    fn started(command: &mut Command) -> anyhow::Result<Cleaner> {
        let child = command
            .spawn()
            .context("cannot start the process that cleans up after the rehearsal")?;
        Ok(Cleaner { child })
    }

    pub fn also_stops(&mut self, keeper: &str, jobs: &str) -> anyhow::Result<()> {
        let told = self.child.stdin.as_mut().context(GONE)?;
        writeln!(told, "{keeper} {jobs}").context(GONE)
    }

    pub fn also_waits_for(&self, command: &mut Command) -> anyhow::Result<()> {
        let pipe = self.child.stdin.as_ref().context(GONE)?;
        command.stdin(pipe.as_fd().try_clone_to_owned()?);
        Ok(())
    }

    pub fn clean(mut self) -> anyhow::Result<()> {
        let ended = self.finish()?;
        ensure!(
            ended.success(),
            "the rehearsal was not cleaned up ({ended}): what is left is named above"
        );
        Ok(())
    }

    fn finish(&mut self) -> std::io::Result<ExitStatus> {
        drop(self.child.stdin.take());
        self.child.wait()
    }
}

impl Drop for Cleaner {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn cleaning(root: &Path, service_dir: &Path) -> Command {
    let mut command = Command::new("sh");
    command
        .args(["-c", CLEAN, "clean"])
        .args([root, service_dir])
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .process_group(0);
    command
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs::File;

    use super::{Cleaner, cleaning};

    const KEEPER: &str = "wf-keeper-x.service";

    fn cleaned_where_listing_units(does: &str) -> (bool, String) {
        let around = tempfile::tempdir().unwrap();
        let at = |name: &str| around.path().join(name);
        for dir in ["bin", "root", "services"] {
            std::fs::create_dir(at(dir)).unwrap();
        }
        std::fs::write(at("services").join(KEEPER), "").unwrap();
        os::write_program(
            at("bin").join("systemctl"),
            format!(
                "#!/bin/sh\ncd '{}'\ncase \"$2\" in list-units) {does} ;; esac\n",
                around.path().display()
            ),
        )
        .unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let path =
            std::env::join_paths(std::iter::once(at("bin")).chain(std::env::split_paths(&path)))
                .unwrap();
        let mut command = cleaning(&at("root"), &at("services"));
        command
            .env("PATH", path)
            .stderr(File::create(at("said")).unwrap());
        let mut cleaner = Cleaner::started(&mut command).unwrap();
        cleaner.also_stops(KEEPER, "wf-x-").unwrap();
        let clean = cleaner.clean().is_ok();
        assert!(!at("root").exists());
        assert!(!at("services").join(KEEPER).exists());
        (clean, std::fs::read_to_string(at("said")).unwrap())
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "asks systemctl through GNU timeout"
    )]
    fn services_that_cannot_be_listed_are_not_taken_for_gone() {
        let (clean, said) = cleaned_where_listing_units("exit 1");
        assert!(!clean);
        assert!(said.contains("could not list"), "{said}");
        assert!(said.contains("stop wf-keeper-x.service 'wf-x-*'"), "{said}");
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "asks systemctl through GNU timeout"
    )]
    fn a_listing_that_fails_once_is_asked_for_again() {
        let once = "[ -e asked ] || { touch asked; exit 1; }";
        assert_eq!(cleaned_where_listing_units(once), (true, String::new()));
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "asks systemctl through GNU timeout"
    )]
    fn a_keeper_or_lane_that_does_not_stop_is_named() {
        for left in [KEEPER, "wf-x-lane-1.service"] {
            let runs = format!("echo '{left} loaded active running a service'");
            let (clean, said) = cleaned_where_listing_units(&runs);
            assert!(!clean);
            assert!(
                said.contains(&format!("systemctl --user stop: {left}")),
                "{said}"
            );
        }
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "asks systemctl through GNU timeout"
    )]
    fn a_stopped_keeper_that_systemd_still_knows_is_not_left() {
        let stopped = format!("echo '{KEEPER} loaded inactive dead a service'");
        assert_eq!(cleaned_where_listing_units(&stopped), (true, String::new()));
    }
}
