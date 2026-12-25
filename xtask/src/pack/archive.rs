use std::path::{Path, PathBuf};

use anyhow::Context;
use flate2::{Compression, GzBuilder};
use sha2::{Digest, Sha256};
use tar::{Builder, EntryType, Header};

pub const CHECKSUMS: &str = "SHA256SUMS";
const SAME_TIME_IN_EVERY_ARCHIVE: u64 = 1_000_000_000;

pub struct Archive {
    file_name: String,
    bytes: Vec<u8>,
}

impl Archive {
    pub fn of(folder: &str, files: &[(&str, u32, &[u8])]) -> anyhow::Result<Archive> {
        let packed = GzBuilder::new().write(Vec::new(), Compression::best());
        let mut archive = Builder::new(packed);
        for (name, mode, contents) in files {
            let mut header = Header::new_gnu();
            header.set_entry_type(EntryType::Regular);
            header.set_mode(*mode);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(SAME_TIME_IN_EVERY_ARCHIVE);
            header.set_size(u64::try_from(contents.len())?);
            archive.append_data(&mut header, format!("{folder}/{name}"), *contents)?;
        }
        Ok(Archive {
            file_name: format!("{folder}.tar.gz"),
            bytes: archive.into_inner()?.finish()?,
        })
    }

    pub fn write_with_its_checksum(&self, to: &Path) -> anyhow::Result<PathBuf> {
        let written = |path: &Path| format!("cannot write {}", path.display());
        std::fs::create_dir_all(to).with_context(|| written(to))?;
        let archive = to.join(&self.file_name);
        std::fs::write(&archive, &self.bytes).with_context(|| written(&archive))?;
        let checksums = to.join(CHECKSUMS);
        let before = match std::fs::read_to_string(&checksums) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            read => read.with_context(|| format!("cannot read {}", checksums.display()))?,
        };
        std::fs::write(&checksums, self.listed_among(&before))
            .with_context(|| written(&checksums))?;
        Ok(archive)
    }

    fn listed_among(&self, before: &str) -> String {
        let own_ending = format!("  {}", self.file_name);
        let own = format!("{:x}{own_ending}", Sha256::digest(&self.bytes));
        let mut lines: Vec<&str> = before
            .lines()
            .filter(|line| !line.ends_with(&own_ending))
            .chain([own.as_str()])
            .collect();
        lines.sort_by_key(|line| line.split_once("  ").map(|(_, name)| name));
        lines.join("\n") + "\n"
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use sha2::{Digest, Sha256};

    use super::{Archive, CHECKSUMS};

    fn packed(target: &str, program: &[u8]) -> Archive {
        Archive::of(
            &format!("wf-1.2.3-{target}"),
            &[("wf", 0o755, program), ("LICENSE", 0o644, b"free")],
        )
        .unwrap()
    }

    #[test]
    fn the_same_program_packs_to_the_same_bytes_and_another_does_not() {
        let program = b"program ".repeat(10_000);
        let first = packed("a", &program);
        assert!(first.bytes == packed("a", &program).bytes);
        assert!(first.bytes != packed("a", b"other").bytes);
    }

    #[test]
    fn the_archive_holds_the_program_and_the_licence_and_nothing_of_who_packed_it() {
        let archive = packed("a", b"program");
        let mut unpacked = tar::Archive::new(flate2::read::GzDecoder::new(&archive.bytes[..]));
        let held: Vec<_> = unpacked
            .entries()
            .unwrap()
            .map(|entry| {
                let mut entry = entry.unwrap();
                let mut contents = String::new();
                entry.read_to_string(&mut contents).unwrap();
                let header = entry.header();
                assert_eq!((header.uid().unwrap(), header.gid().unwrap()), (0, 0));
                assert_eq!(header.username().unwrap(), Some(""));
                assert_eq!(header.groupname().unwrap(), Some(""));
                (
                    entry.path().unwrap().display().to_string(),
                    header.mode().unwrap(),
                    contents,
                )
            })
            .collect();
        let file = |name: &str, mode, contents: &str| (name.into(), mode, contents.into());
        assert_eq!(
            held,
            [
                file("wf-1.2.3-a/wf", 0o755, "program"),
                file("wf-1.2.3-a/LICENSE", 0o644, "free"),
            ]
        );
    }

    #[test]
    fn packing_again_replaces_the_archives_own_checksum_and_keeps_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("pack");
        for (target, program) in [("b", "one"), ("a", "two"), ("b", "three")] {
            packed(target, program.as_bytes())
                .write_with_its_checksum(&to)
                .unwrap();
        }
        let expected: String = ["a", "b"]
            .map(|target| {
                let name = format!("wf-1.2.3-{target}.tar.gz");
                let bytes = std::fs::read(to.join(&name)).unwrap();
                format!("{:x}  {name}\n", Sha256::digest(bytes))
            })
            .concat();
        assert_eq!(
            std::fs::read_to_string(to.join(CHECKSUMS)).unwrap(),
            expected
        );
    }
}
