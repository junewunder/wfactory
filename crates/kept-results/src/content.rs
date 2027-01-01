use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const EXECUTABLE_BITS: u32 = 0o111;

#[derive(Debug, thiserror::Error)]
pub enum Unread {
    #[error("cannot {what} {}: {source}", path.display())]
    Io {
        what: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{} is neither a file, a folder nor a link, so it cannot be hashed into a key", path.display())]
    NotAFileOrFolder { path: PathBuf },
}

fn io(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Unread {
    let path = path.to_path_buf();
    move |source| Unread::Io { what, path, source }
}

pub fn content_of(path: &Path) -> Result<String, Unread> {
    let mut hasher = Sha256::new();
    let meta = std::fs::metadata(path).map_err(io("look at", path))?;
    if meta.file_type().is_dir() {
        let mut found = Vec::new();
        let mut left = vec![PathBuf::new()];
        while let Some(below) = left.pop() {
            let dir = path.join(&below);
            for listed in std::fs::read_dir(&dir).map_err(io("list", &dir))? {
                let listed = listed.map_err(io("list", &dir))?;
                let relative = below.join(listed.file_name());
                if listed
                    .file_type()
                    .map_err(io("look at", &listed.path()))?
                    .is_dir()
                {
                    left.push(relative.clone());
                }
                found.push(relative);
            }
        }
        found.sort_by(|left, right| {
            left.as_os_str()
                .as_bytes()
                .cmp(right.as_os_str().as_bytes())
        });
        hasher.update(b"folder\n");
        for relative in found {
            let bytes = relative.as_os_str().as_bytes();
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
            hash_one(&mut hasher, &path.join(&relative), Links::Kept)?;
        }
    } else {
        hash_one(&mut hasher, path, Links::Followed)?;
    }
    Ok(hex_of(&hasher.finalize()))
}

enum Links {
    Followed,
    Kept,
}

fn hash_one(hasher: &mut Sha256, path: &Path, links: Links) -> Result<(), Unread> {
    let meta = match links {
        Links::Followed => std::fs::metadata(path),
        Links::Kept => std::fs::symlink_metadata(path),
    }
    .map_err(io("look at", path))?;
    let kind = meta.file_type();
    if kind.is_dir() {
        hasher.update(b"d");
    } else if kind.is_symlink() {
        let target = std::fs::read_link(path).map_err(io("read the link of", path))?;
        let bytes = target.as_os_str().as_bytes();
        hasher.update(b"l");
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    } else if kind.is_file() {
        let executable = meta.permissions().mode() & EXECUTABLE_BITS != 0;
        hasher.update(if executable { b"x" } else { b"f" });
        hasher.update(meta.len().to_le_bytes());
        let mut file = std::fs::File::open(path).map_err(io("read", path))?;
        let mut buffer = vec![0_u8; 256 * 1024];
        loop {
            let read = file.read(&mut buffer).map_err(io("read", path))?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
    } else {
        return Err(Unread::NotAFileOrFolder {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

pub(crate) fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
