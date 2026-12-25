use std::ffi::OsString;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use crate::machine_folder::System;
use crate::run::run;

const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";
const SYSCTL: &str = "/usr/sbin/sysctl";
const VALUE_OF_THE_BOOT_SESSION: [&str; 2] = ["-n", "kern.bootsessionuuid"];
const SYSCTL_ANSWERS_WITHIN: Duration = Duration::from_secs(5);

static THIS_BOOT: OnceLock<String> = OnceLock::new();

pub(crate) fn this_boot() -> Result<String, String> {
    if let Some(boot) = THIS_BOOT.get() {
        return Ok(boot.clone());
    }
    let told = match System::HERE {
        System::Linux => std::fs::read_to_string(BOOT_ID).map_err(|error| error.to_string()),
        System::MacOs => told_by_sysctl(Path::new(SYSCTL)),
    };
    let boot = told.and_then(|told| identity(&told)).map_err(|why| {
        format!("cannot tell this boot of the machine from an earlier one: {why}")
    })?;
    Ok(THIS_BOOT.get_or_init(|| boot).clone())
}

fn told_by_sysctl(sysctl: &Path) -> Result<String, String> {
    let args = VALUE_OF_THE_BOOT_SESSION.map(OsString::from);
    let ran = run(sysctl, &args, SYSCTL_ANSWERS_WITHIN).map_err(|error| error.why())?;
    if ran.succeeded() {
        Ok(ran.stdout)
    } else {
        Err(format!("sysctl failed: {}", ran.stderr.trim()))
    }
}

fn identity(told: &str) -> Result<String, String> {
    match told.trim() {
        "" => Err(String::from("its identity is empty")),
        boot => Ok(boot.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::{identity, this_boot, told_by_sysctl};

    #[test]
    fn a_boot_keeps_one_identity_and_an_empty_one_is_an_error() {
        let boot = this_boot().unwrap();
        assert_eq!(this_boot().unwrap(), boot);
        assert_eq!(boot.trim(), boot);
        assert!(identity("\n").is_err());
    }

    #[test]
    fn a_macs_boot_session_is_asked_of_sysctl_and_a_failure_is_no_identity() {
        let dir = tempfile::tempdir().unwrap();
        let sysctl = dir.path().join("sysctl");
        let script = "#!/bin/sh\n[ \"$*\" = '-n kern.bootsessionuuid' ] && echo MADE-UP-UUID\n";
        crate::write_program(&sysctl, script).unwrap();
        let told = told_by_sysctl(&sysctl).unwrap();
        assert_eq!(identity(&told).unwrap(), "MADE-UP-UUID");
        crate::write_program(&sysctl, "#!/bin/sh\necho 'made up' >&2\nexit 1\n").unwrap();
        assert_eq!(
            told_by_sysctl(&sysctl).unwrap_err(),
            "sysctl failed: made up"
        );
    }
}
