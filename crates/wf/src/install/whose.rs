use std::path::Path;
use std::process::{Command, Stdio};

use super::Install;

pub(super) const ON_PURPOSE: &str = "wf-build/on-purpose";

pub(crate) fn withheld_from_a_session(holds: &str) -> String {
    format!(
        "This checkout holds {holds}, which is not the project's own code, so this server is a build of the project's own and not of this checkout. Do not build or run this checkout's harness unless the person asks for it."
    )
}

pub(super) fn was_built_on_purpose(exe: &Path) -> bool {
    exe.ancestors().any(|folder| folder.ends_with(ON_PURPOSE))
}

impl Install {
    fn asks_the_scripts(&self, question: &str, checkout: &Path) -> Option<String> {
        let functions = self.filled(include_str!("whose.sh"));
        let asked = Command::new("sh")
            .args(["-c", &format!("{functions}\n{question} \"$1\""), "sh"])
            .arg(checkout)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        asked
            .status
            .success()
            .then(|| String::from_utf8_lossy(&asked.stdout).trim_end().to_owned())
    }

    pub(crate) fn strangers(&self, checkout: &Path) -> Option<String> {
        let holds = self
            .asks_the_scripts("whose", checkout)
            .unwrap_or_else(|| String::from("code git cannot read"));
        (holds != "own").then_some(holds)
    }

    pub(super) fn brings_no_copies(&self, main: &Path) -> bool {
        self.asks_the_scripts("brings_no_copies", main).is_some()
    }
}
