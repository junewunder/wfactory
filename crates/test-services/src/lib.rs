#![deny(clippy::print_stdout, clippy::print_stderr)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

pub const OWNER_ENV: &str = "WF_TEST_OWNER";
pub const SERVICES_ENV: &str = "WF_TEST_SERVICES";
pub const FILES_ENV: &str = "WF_TEST_FILES";

const SWEEP: &str = r#"
printf '%s\n' "$WF_TEST_SERVICES" | while IFS= read -r service; do
  [ -n "$service" ] || continue
  timeout 60 systemctl --user stop "$service" >/dev/null 2>&1
  timeout 60 systemctl --user reset-failed "$service" >/dev/null 2>&1
done
printf '%s\n' "$WF_TEST_FILES" | while IFS= read -r file; do
  [ -n "$file" ] && rm -f "$file"
done
true
"#;

const REAPER: &str = r#"
while kill -0 "$WF_TEST_OWNER" 2>/dev/null; do sleep 1; done
"#;

#[derive(Debug)]
pub struct OwnedServices {
    services: Vec<String>,
    files: Vec<PathBuf>,
}

pub fn own_services(services: &[String], files: &[PathBuf]) -> OwnedServices {
    let owned = OwnedServices {
        services: services.to_vec(),
        files: files.to_vec(),
    };
    let mut reaper = owned.command(&format!("{REAPER}{SWEEP}"));
    reaper.env(OWNER_ENV, std::process::id().to_string());
    let mut detached = Command::new("setsid");
    detached
        .arg("-f")
        .arg(reaper.get_program())
        .args(reaper.get_args())
        .envs(
            reaper
                .get_envs()
                .filter_map(|(key, value)| value.map(|value| (key, value))),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Err(error) = detached.status() {
        tracing_free_warning(&format!(
            "could not leave a reaper for {:?}: {error}",
            owned.services
        ));
    }
    owned
}

impl OwnedServices {
    fn command(&self, script: &str) -> Command {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(script)
            .env(SERVICES_ENV, self.services.join("\n"))
            .env(
                FILES_ENV,
                self.files
                    .iter()
                    .map(|file| file.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        command
    }

    pub fn sweep(&self) {
        if let Err(error) = self.command(SWEEP).status() {
            tracing_free_warning(&format!("could not sweep {:?}: {error}", self.services));
        }
    }
}

impl Drop for OwnedServices {
    fn drop(&mut self) {
        self.sweep();
    }
}

#[expect(
    clippy::print_stderr,
    reason = "a test helper with no logger says why it could not clean up"
)]
fn tracing_free_warning(text: &str) {
    eprintln!("test-services: {text}");
}

pub fn write_program(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = path.as_ref();
    let source = std::env::temp_dir().join(format!(
        "wf-test-program-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&source, contents)?;
    let installed = Command::new("install")
        .arg("-D")
        .arg("-m")
        .arg("755")
        .arg(&source)
        .arg(path)
        .stdin(Stdio::null())
        .output();
    let removed = std::fs::remove_file(&source);
    let installed = installed?;
    if !installed.status.success() {
        return Err(std::io::Error::other(format!(
            "install could not write the program {}: {}",
            path.display(),
            String::from_utf8_lossy(&installed.stderr).trim()
        )));
    }
    removed
}

pub fn chmod(path: impl AsRef<Path>, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}
