use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use sha2::{Digest, Sha256};

use crate::kept_digests::KeptDigests;

pub const RUNNING_IMAGE: &str = "/proc/self/exe";
pub const BUILD_HEX_DIGITS: usize = 64;
pub const BUILD_SHOWN_DIGITS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Build {
    hex: String,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("cannot read {} to learn which wf build is running: {why}", path.display())]
pub struct BuildUnread {
    pub path: PathBuf,
    pub why: String,
}

impl Build {
    pub fn of(bytes: &[u8]) -> Build {
        Build::from_digest(Sha256::digest(bytes).as_slice())
    }

    pub fn running() -> Result<Build, BuildUnread> {
        static RUNNING: OnceLock<Result<Build, BuildUnread>> = OnceLock::new();
        RUNNING.get_or_init(read_running).clone()
    }

    pub fn of_file(path: &Path) -> Result<Build, BuildUnread> {
        let unread = |error: std::io::Error| BuildUnread {
            path: path.to_path_buf(),
            why: error.to_string(),
        };
        let mut file = std::fs::File::open(path).map_err(unread)?;
        if is_the_running_image(file.metadata()) {
            return Build::running();
        }
        Build::read_whole(&mut file).map_err(unread)
    }

    pub fn of_program_to_start(path: &Path) -> Result<Build, BuildUnread> {
        if is_the_running_image(std::fs::metadata(path)) {
            Build::running()
        } else {
            Build::of_file(path)
        }
    }

    pub(crate) fn read_whole(file: &mut impl Read) -> std::io::Result<Build> {
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1 << 16];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        Ok(Build::from_digest(hasher.finalize().as_slice()))
    }

    pub fn parse(hex: &str) -> Option<Build> {
        let well_formed = hex.len() == BUILD_HEX_DIGITS
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        well_formed.then(|| Build {
            hex: hex.to_owned(),
        })
    }

    pub fn hex(&self) -> &str {
        &self.hex
    }

    fn from_digest(digest: &[u8]) -> Build {
        Build {
            hex: digest.iter().map(|byte| format!("{byte:02x}")).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThisBuild {
    Running,
    Given(Build),
}

impl ThisBuild {
    pub fn build(&self) -> Result<Build, BuildUnread> {
        match self {
            ThisBuild::Running => Build::running(),
            ThisBuild::Given(build) => Ok(build.clone()),
        }
    }
}

impl From<Build> for ThisBuild {
    fn from(build: Build) -> ThisBuild {
        ThisBuild::Given(build)
    }
}

impl serde::Serialize for Build {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&self.hex)
    }
}

impl std::fmt::Display for Build {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.hex[..BUILD_SHOWN_DIGITS])
    }
}

fn is_the_running_image(found: std::io::Result<std::fs::Metadata>) -> bool {
    let which = |found: std::fs::Metadata| (found.dev(), found.ino());
    match (found, std::fs::metadata(RUNNING_IMAGE)) {
        (Ok(found), Ok(running)) => which(found) == which(running),
        _ => false,
    }
}

fn read_running() -> Result<Build, BuildUnread> {
    let kept = KeptDigests::of_this_user();
    let image = Path::new(RUNNING_IMAGE);
    if image.exists() {
        return kept.build_of(image);
    }
    let path = crate::executable().map_err(|error| BuildUnread {
        path: image.to_path_buf(),
        why: format!("there is no {RUNNING_IMAGE} here, and {error}"),
    })?;
    kept.build_of(&path)
}

#[cfg(test)]
mod tests {
    use super::{BUILD_HEX_DIGITS, Build, is_the_running_image};

    #[test]
    fn a_build_is_the_sha_256_of_the_image_shown_by_its_first_twelve_digits() {
        let build = Build::of(b"abc");
        assert_eq!(
            build.hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(build.to_string(), "ba7816bf8f01");
        assert_eq!(Build::parse(build.hex()), Some(build));
    }

    #[test]
    fn only_sixty_four_lowercase_hex_digits_parse_as_a_build() {
        assert_eq!(Build::parse(&"A".repeat(BUILD_HEX_DIGITS)), None);
        assert_eq!(Build::parse(&"a".repeat(BUILD_HEX_DIGITS - 1)), None);
        assert_eq!(Build::parse(&"g".repeat(BUILD_HEX_DIGITS)), None);
        assert!(Build::parse(&"0".repeat(BUILD_HEX_DIGITS)).is_some());
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads the running image at /proc/self/exe"
    )]
    fn only_the_very_file_that_runs_is_taken_for_the_running_image() {
        let running = crate::executable().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("copy");
        std::fs::copy(&running, &copy).unwrap();
        let is_it = |path| is_the_running_image(std::fs::metadata(path));
        assert!(is_it(&running));
        assert!(!is_it(&copy));
        assert_eq!(
            Build::of_file(&running).unwrap(),
            Build::of_file(&copy).unwrap()
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads the running image at /proc/self/exe"
    )]
    fn the_running_build_is_worked_out_once_from_the_running_image() {
        let first = Build::running().unwrap();
        assert_eq!(Build::running().unwrap(), first);
        assert_eq!(
            Build::of_file(std::path::Path::new(super::RUNNING_IMAGE)).unwrap(),
            first
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads the running image at /proc/self/exe"
    )]
    fn a_program_to_start_is_read_again_only_when_it_is_not_the_running_image() {
        let running = std::fs::read_link(super::RUNNING_IMAGE).unwrap();
        assert!(is_the_running_image(std::fs::metadata(&running)));
        assert_eq!(
            Build::of_program_to_start(&running).unwrap(),
            Build::running().unwrap()
        );

        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("factory");
        std::fs::write(&installed, "another build").unwrap();
        assert!(!is_the_running_image(std::fs::metadata(&installed)));
        assert_eq!(
            Build::of_program_to_start(&installed).unwrap(),
            Build::of(b"another build")
        );
        assert!(Build::of_program_to_start(&dir.path().join("gone")).is_err());
    }
}
