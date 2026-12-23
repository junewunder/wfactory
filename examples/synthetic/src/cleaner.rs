use std::io::Write;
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
        let child = Command::new("sh")
            .args(["-c", CLEAN, "clean"])
            .args([root, service_dir])
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .process_group(0)
            .spawn()
            .context("cannot start the process that cleans up after the rehearsal")?;
        Ok(Cleaner { child })
    }

    pub fn also_stops(&mut self, keeper: &str, jobs: &str) -> anyhow::Result<()> {
        let told = self.child.stdin.as_mut().context(GONE)?;
        writeln!(told, "{keeper} {jobs}").context(GONE)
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
