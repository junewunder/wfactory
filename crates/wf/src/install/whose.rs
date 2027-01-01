use std::path::Path;
use std::process::{Command, Stdio};

use super::Install;

const IS_ON_THE_REMOTE: &str = r#"[ "$address" = "$(git ls-remote --get-url -- "$project")" ]"#;

pub(super) const ON_PURPOSE: &str = "wf-build/on-purpose";

pub(crate) fn withheld_from_a_session(holds: &str) -> String {
    format!(
        "This checkout holds {holds}, which is not the project's own code, so this server is a build of the project's own and not of this checkout. Do not build or run this checkout's harness unless the person asks for it."
    )
}

pub fn without_a_sign_in(address: &str) -> String {
    match address.split_once("://") {
        Some((scheme, rest)) => {
            let host_ends = rest.find('/').unwrap_or(rest.len());
            let host_starts = rest[..host_ends].rfind('@').map_or(0, |at| at + 1);
            format!("{scheme}://{}", &rest[host_starts..])
        }
        None => address.to_owned(),
    }
}

pub(super) fn was_built_on_purpose(exe: &Path) -> bool {
    exe.ancestors().any(|folder| folder.ends_with(ON_PURPOSE))
}

impl Install {
    pub(super) fn remote_in_quotes(&self) -> String {
        lane::shell_join(&[without_a_sign_in(&self.remote)])
    }

    pub(super) fn whose_script(&self) -> String {
        let script = include_str!("whose.sh");
        if self.code_also_on.is_empty() {
            return script.to_owned();
        }
        let also: Vec<String> = self
            .code_also_on
            .iter()
            .map(|remote| lane::shell_join(&[without_a_sign_in(remote)]))
            .collect();
        let is_on_one_of_them = format!(
            r#"for its in "$project" {}; do
      [ "$address" != "$(git ls-remote --get-url -- "$its")" ] || break
      false
    done"#,
            also.join(" ")
        );
        script.replace(IS_ON_THE_REMOTE, &is_on_one_of_them)
    }

    fn asks_the_scripts(&self, question: &str, checkout: &Path) -> Option<String> {
        let functions = self.filled(&self.whose_script());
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
