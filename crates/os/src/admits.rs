use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::Unreachable;
use crate::held::CGROUPS;
use crate::machine_folder::{System, machine_folder};
use crate::memory::MEMINFO;
use crate::memory_limit::{AllowedOrNot, OF_THE_MOUNT_ALONE, allowed_in, own_cgroups};

pub const ADMISSION_DIR_ENV: &str = "WF_ADMISSION_DIR";
pub const OTHER_FACTORIES_ENV: &str = "WF_OTHER_FACTORIES";
pub const OTHER_FACTORIES_UNNAMED: &str = "unnamed";
pub const MEMINFO_IN_ITS_FOLDER: &str = "meminfo";
pub const CGROUPS_IN_ITS_FOLDER: &str = "cgroup";
pub const RUNTIME_IN_ITS_FOLDER: &str = "runtime";
pub(crate) const LOCK_IN_ITS_FOLDER: &str = "admission.lock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admits {
    WithTheMachine,
    ApartIn(String),
    Nothing { why: String },
}

impl Admits {
    pub fn asked(dir: Option<OsString>) -> Admits {
        match dir {
            None => Admits::WithTheMachine,
            Some(dir) => world_at(PathBuf::from(dir))
                .map_or_else(|why| Admits::Nothing { why }, Admits::ApartIn),
        }
    }

    pub fn apart_in(&self) -> Option<&str> {
        match self {
            Admits::ApartIn(dir) => Some(dir),
            Admits::WithTheMachine | Admits::Nothing { .. } => None,
        }
    }

    pub(crate) fn meminfo(&self) -> PathBuf {
        self.given_meminfo()
            .unwrap_or_else(|| PathBuf::from(MEMINFO))
    }

    pub(crate) fn given_meminfo(&self) -> Option<PathBuf> {
        self.given(MEMINFO_IN_ITS_FOLDER)
    }

    pub(crate) fn given_runtime_dir(&self) -> Option<PathBuf> {
        self.given(RUNTIME_IN_ITS_FOLDER)
    }

    fn given(&self, name: &str) -> Option<PathBuf> {
        self.apart_in()
            .map(|dir| PathBuf::from(dir).join(name))
            .filter(|given| given.exists())
    }

    pub(crate) fn memory_allowed_to_this_process(&self) -> AllowedOrNot {
        self.memory_allowed_to_a_given_world()
            .unwrap_or_else(|| allowed_in(Path::new(CGROUPS), &own_cgroups()))
    }

    pub(crate) fn memory_allowed_to_a_given_world(&self) -> Option<AllowedOrNot> {
        self.given_meminfo()?;
        Some(match self.given(CGROUPS_IN_ITS_FOLDER) {
            Some(mount) => allowed_in(&mount, OF_THE_MOUNT_ALONE),
            None => Ok(None),
        })
    }

    pub(crate) fn lock(&self) -> Result<PathBuf, Unreachable> {
        match self {
            Admits::WithTheMachine => machine_folder(System::HERE, |name| std::env::var_os(name))
                .map(|dir| dir.join(LOCK_IN_ITS_FOLDER)),
            Admits::ApartIn(dir) => Ok(PathBuf::from(dir).join(LOCK_IN_ITS_FOLDER)),
            Admits::Nothing { why } => Err(Unreachable {
                runner: crate::A_JOB_RUNNER,
                why: why.clone(),
            }),
        }
    }
}

fn world_at(dir: PathBuf) -> Result<String, String> {
    let shown = dir.display().to_string();
    let refused = |why: &str| {
        format!(
            "{ADMISSION_DIR_ENV} is {shown:?}, {why}: a test sets it to its own folder, and a real factory leaves it unset"
        )
    };
    if !dir.is_absolute() {
        return Err(refused("which is not an absolute path"));
    }
    let real = dir
        .canonicalize()
        .map_err(|error| refused(&format!("which cannot be found ({error})")))?;
    if !real.is_dir() {
        return Err(refused("which is no folder"));
    }
    real.into_os_string()
        .into_string()
        .ok()
        .filter(|path| !path.chars().any(char::is_control))
        .ok_or_else(|| refused("which holds characters a job cannot be marked with"))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::{Admits, LOCK_IN_ITS_FOLDER, MEMINFO_IN_ITS_FOLDER};
    use crate::machine_folder::{System, machine_folder};
    use crate::{ADMISSION_LOCK, MEMINFO, runtime_dir};

    #[test]
    fn a_factory_told_nothing_shares_the_machines_lock_and_one_told_a_folder_has_its_own() {
        let machine = Admits::asked(None);
        assert_eq!(machine.apart_in(), None);
        let of_the_machine = match System::HERE {
            System::Linux => runtime_dir().join(ADMISSION_LOCK),
            System::MacOs => machine_folder(System::MacOs, |name| std::env::var_os(name))
                .unwrap()
                .join(LOCK_IN_ITS_FOLDER),
        };
        assert_eq!(machine.lock().unwrap(), of_the_machine);

        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let link = real.join("link");
        std::fs::create_dir(real.join("world")).unwrap();
        std::os::unix::fs::symlink(real.join("world"), &link).unwrap();
        let apart = Admits::asked(Some(link.into_os_string()));
        assert_eq!(apart.apart_in(), real.join("world").to_str());
        assert_eq!(
            apart.lock().unwrap(),
            real.join("world").join(LOCK_IN_ITS_FOLDER)
        );
    }

    #[test]
    fn memory_is_the_machines_unless_the_folder_admitted_in_holds_a_meminfo() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let apart = Admits::asked(Some(real.clone().into_os_string()));
        assert_eq!(Admits::asked(None).meminfo(), Path::new(MEMINFO));
        assert_eq!(apart.meminfo(), Path::new(MEMINFO));
        let given = real.join(MEMINFO_IN_ITS_FOLDER);
        std::fs::write(&given, "").unwrap();
        assert_eq!(apart.meminfo(), given);
    }

    #[test]
    fn a_folder_that_cannot_be_a_world_admits_nothing_instead_of_joining_the_machine() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        for (asked, says) in [
            (OsString::new(), "not an absolute path"),
            (OsString::from("a/world"), "not an absolute path"),
            (dir.path().join("gone").into_os_string(), "cannot be found"),
            (file.into_os_string(), "is no folder"),
        ] {
            let admits = Admits::asked(Some(asked));
            assert_eq!(admits.apart_in(), None);
            let why = admits.lock().unwrap_err().why;
            assert!(why.contains(says), "{why}");
            assert!(why.contains("a real factory leaves it unset"), "{why}");
        }
    }
}
