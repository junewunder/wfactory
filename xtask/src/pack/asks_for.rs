use std::fmt::{Display, Formatter};

use anyhow::{Context, bail};

pub const NEWEST_GLIBC_ALLOWED: &str = "2.28";
const NEWEST_ALLOWED: [(&str, &str); 2] = [("GLIBC_", NEWEST_GLIBC_ALLOWED), ("GCC_", "8.0")];
const ON_EVERY_GLIBC_SYSTEM: [&str; 6] = [
    "libc.so.6",
    "libm.so.6",
    "libdl.so.2",
    "librt.so.1",
    "libpthread.so.0",
    "libgcc_s.so.1",
];

const SIXTY_FOUR_BITS_LITTLE_ENDIAN: &[u8] = b"\x7fELF\x02\x01";
const PROGRAM_TYPES: [u64; 2] = [2, 3];
const SEGMENT_LOADED: u64 = 1;
const SEGMENT_DYNAMIC: u64 = 2;
const SEGMENT_LOADER: u64 = 3;
const TAG_END: u64 = 0;
const TAG_LIBRARY: u64 = 1;
const TAG_STRINGS: u64 = 5;
const TAG_VERSIONS: u64 = 0x6fff_fffe;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    X86_64,
    Aarch64,
}

impl System {
    const ALL: [System; 2] = [System::X86_64, System::Aarch64];

    fn number(self) -> u64 {
        match self {
            System::X86_64 => 62,
            System::Aarch64 => 183,
        }
    }

    fn name(self) -> &'static str {
        match self {
            System::X86_64 => "x86-64",
            System::Aarch64 => "ARM64",
        }
    }

    fn loader(self) -> &'static str {
        match self {
            System::X86_64 => "/lib64/ld-linux-x86-64.so.2",
            System::Aarch64 => "/lib/ld-linux-aarch64.so.1",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Version {
    pub library: String,
    pub name: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AsksFor {
    pub system: System,
    pub loader: Option<String>,
    pub libraries: Vec<String>,
    pub versions: Vec<Version>,
}

impl AsksFor {
    pub fn read_from(program: &[u8]) -> anyhow::Result<AsksFor> {
        let file = Elf(program);
        if !program.starts_with(SIXTY_FOUR_BITS_LITTLE_ENDIAN)
            || !PROGRAM_TYPES.contains(&file.number(16, 2)?)
        {
            bail!("it is no 64-bit Linux program");
        }
        let machine = file.number(18, 2)?;
        let system = System::ALL
            .into_iter()
            .find(|system| system.number() == machine)
            .with_context(|| {
                format!("it is for a processor wf is not packed for, ELF machine {machine}")
            })?;
        let segments = file.segments()?;
        let of_kind = |kind| segments.iter().find(|segment| segment.kind == kind);
        let loader = of_kind(SEGMENT_LOADER)
            .map(|segment| file.text(segment.offset))
            .transpose()?;
        let mut asks_for = AsksFor {
            system,
            loader,
            libraries: Vec::new(),
            versions: Vec::new(),
        };
        let Some(dynamic) = of_kind(SEGMENT_DYNAMIC) else {
            return Ok(asks_for);
        };
        let tags = file.tags(dynamic)?;
        let place = |wanted| {
            tags.iter()
                .find(|(tag, _)| *tag == wanted)
                .map(|(_, address)| offset_of(&segments, *address))
                .transpose()
        };
        let strings = place(TAG_STRINGS)?;
        let string = |at: u64| {
            let strings = strings.context("it names libraries and holds no names")?;
            file.text(strings.checked_add(at).context(CUT_SHORT)?)
        };
        for (_, name) in tags.iter().filter(|(tag, _)| *tag == TAG_LIBRARY) {
            asks_for.libraries.push(string(*name)?);
        }
        if let Some(versions) = place(TAG_VERSIONS)? {
            for (library, name) in file.versions(versions)? {
                asks_for.versions.push(Version {
                    library: string(library)?,
                    name: string(name)?,
                });
            }
        }
        Ok(asks_for)
    }

    pub fn may_be_missing_elsewhere(&self, built_for: Option<System>) -> Vec<String> {
        let mut missing = Vec::new();
        if let Some(wanted) = built_for.filter(|wanted| *wanted != self.system) {
            missing.push(format!(
                "it is for {}, and was to be for {}",
                self.system.name(),
                wanted.name()
            ));
        }
        if let Some(loader) = self
            .loader
            .as_deref()
            .filter(|loader| *loader != self.system.loader())
        {
            missing.push(format!(
                "it is started by {loader}, and other systems have {}",
                self.system.loader()
            ));
        }
        missing.extend(
            self.libraries
                .iter()
                .filter(|library| !ON_EVERY_GLIBC_SYSTEM.contains(&library.as_str()))
                .map(|library| format!("it asks for the library {library}")),
        );
        missing.extend(
            self.versions
                .iter()
                .filter(|version| !is_old_enough(&version.name))
                .map(|version| {
                    format!(
                        "it asks {} for the symbol version {}",
                        version.library, version.name
                    )
                }),
        );
        missing
    }

    fn newest_glibc(&self) -> Option<&str> {
        self.versions
            .iter()
            .filter_map(|version| version.name.strip_prefix("GLIBC_"))
            .filter_map(|version| Some((numbers(version)?, version)))
            .max()
            .map(|(_, version)| version)
    }
}

impl Display for AsksFor {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "for {}, asks for ", self.system.name())?;
        if self.libraries.is_empty() {
            f.write_str("no shared library")?;
        } else {
            f.write_str(&self.libraries.join(", "))?;
        }
        if let Some(newest) = self.newest_glibc() {
            write!(f, ", glibc {newest}")?;
        }
        if let Some(loader) = &self.loader {
            write!(f, ", started by {loader}")?;
        }
        Ok(())
    }
}

fn numbers(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

fn is_old_enough(version: &str) -> bool {
    NEWEST_ALLOWED.iter().any(|(family, newest)| {
        version
            .strip_prefix(family)
            .and_then(numbers)
            .is_some_and(|asked| Some(asked) <= numbers(newest))
    })
}

const CUT_SHORT: &str = "the file is cut short or damaged";

struct Segment {
    kind: u64,
    offset: u64,
    address: u64,
    size: u64,
}

fn offset_of(segments: &[Segment], address: u64) -> anyhow::Result<u64> {
    segments
        .iter()
        .filter(|segment| segment.kind == SEGMENT_LOADED)
        .find_map(|segment| {
            let inside = address.checked_sub(segment.address)?;
            (inside < segment.size)
                .then(|| segment.offset.checked_add(inside))
                .flatten()
        })
        .context(CUT_SHORT)
}

struct Elf<'a>(&'a [u8]);

impl Elf<'_> {
    fn number(&self, at: u64, size: usize) -> anyhow::Result<u64> {
        let bytes = usize::try_from(at)
            .ok()
            .and_then(|at| self.0.get(at..at.checked_add(size)?))
            .context(CUT_SHORT)?;
        Ok(bytes
            .iter()
            .rev()
            .fold(0, |number, byte| number << 8 | u64::from(*byte)))
    }

    fn field(&self, of: u64, at: u64, size: usize) -> anyhow::Result<u64> {
        self.number(of.checked_add(at).context(CUT_SHORT)?, size)
    }

    fn text(&self, at: u64) -> anyhow::Result<String> {
        let rest = usize::try_from(at)
            .ok()
            .and_then(|at| self.0.get(at..))
            .context(CUT_SHORT)?;
        let end = rest.iter().position(|byte| *byte == 0).context(CUT_SHORT)?;
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    fn segments(&self) -> anyhow::Result<Vec<Segment>> {
        let (first, size, count) = (
            self.number(32, 8)?,
            self.number(54, 2)?,
            self.number(56, 2)?,
        );
        (0..count)
            .map(|index| {
                let at = first.checked_add(index * size).context(CUT_SHORT)?;
                Ok(Segment {
                    kind: self.field(at, 0, 4)?,
                    offset: self.field(at, 8, 8)?,
                    address: self.field(at, 16, 8)?,
                    size: self.field(at, 32, 8)?,
                })
            })
            .collect()
    }

    fn tags(&self, dynamic: &Segment) -> anyhow::Result<Vec<(u64, u64)>> {
        let mut tags = Vec::new();
        for index in 0..dynamic.size / 16 {
            let at = dynamic.offset.checked_add(index * 16).context(CUT_SHORT)?;
            let tag = self.field(at, 0, 8)?;
            if tag == TAG_END {
                break;
            }
            tags.push((tag, self.field(at, 8, 8)?));
        }
        Ok(tags)
    }

    fn versions(&self, first: u64) -> anyhow::Result<Vec<(u64, u64)>> {
        let mut found = Vec::new();
        let mut library = first;
        loop {
            let name = self.field(library, 4, 4)?;
            let mut version = library
                .checked_add(self.field(library, 8, 4)?)
                .context(CUT_SHORT)?;
            loop {
                found.push((name, self.field(version, 8, 4)?));
                match self.field(version, 12, 4)? {
                    0 => break,
                    next => version += next,
                }
            }
            match self.field(library, 12, 4)? {
                0 => return Ok(found),
                next => library += next,
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::{AsksFor, System, Version};

    pub const NEWER_GLIBC: &[u8] = include_bytes!("../../fixtures/asks_for_newer_glibc");
    const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";

    fn with(found: &[u8], instead: &[u8]) -> Vec<u8> {
        assert_eq!(found.len(), instead.len());
        let at = NEWER_GLIBC
            .windows(found.len())
            .position(|bytes| bytes == found)
            .unwrap();
        let mut program = NEWER_GLIBC.to_vec();
        program[at..at + found.len()].copy_from_slice(instead);
        program
    }

    fn missing(program: &[u8]) -> Vec<String> {
        AsksFor::read_from(program)
            .unwrap()
            .may_be_missing_elsewhere(Some(System::X86_64))
    }

    fn without_segments() -> Vec<u8> {
        let mut program = NEWER_GLIBC.to_vec();
        program[56..58].fill(0);
        program
    }

    #[test]
    fn the_libraries_and_versions_a_program_asks_for_are_read_from_the_file() {
        let asks_for = AsksFor::read_from(NEWER_GLIBC).unwrap();
        let version = |name: &str| Version {
            library: String::from("libc.so.6"),
            name: String::from(name),
        };
        assert_eq!(
            asks_for,
            AsksFor {
                system: System::X86_64,
                loader: Some(String::from(LOADER)),
                libraries: vec![String::from("libc.so.6")],
                versions: vec![version("GLIBC_2.38"), version("GLIBC_2.2.5")],
            }
        );
        assert_eq!(
            asks_for.to_string(),
            format!("for x86-64, asks for libc.so.6, glibc 2.38, started by {LOADER}")
        );
    }

    #[test]
    fn a_version_newer_than_allowed_or_unknown_is_named_and_the_oldest_allowed_passes() {
        for refused in ["GLIBC_2.38", "GLIBC_2.29", "GLIBC_ABI1", "GLIBC_3.00"] {
            assert_eq!(
                missing(&with(b"GLIBC_2.38", refused.as_bytes())),
                [format!(
                    "it asks libc.so.6 for the symbol version {refused}"
                )]
            );
        }
        for allowed in ["GLIBC_2.28", "GLIBC_2.17"] {
            let program = with(b"GLIBC_2.38", allowed.as_bytes());
            assert!(missing(&program).is_empty(), "{allowed}");
        }
    }

    #[test]
    fn a_library_a_loader_or_a_processor_other_systems_lack_is_refused() {
        let old = |found: &[u8], instead: &[u8]| {
            let mut program = with(found, instead);
            let at = program
                .windows(10)
                .position(|bytes| bytes == b"GLIBC_2.38")
                .unwrap();
            program[at + 8] = b'1';
            missing(&program)
        };
        let library = old(b"libc.so.6", b"libz.so.1");
        assert_eq!(library, ["it asks for the library libz.so.1"]);
        let loader = old(LOADER.as_bytes(), b"/store/ld-linux-x86-64.so.2");
        assert!(
            loader.len() == 1 && loader[0].contains("/store/ld-linux"),
            "{loader:?}"
        );
        let processor = AsksFor::read_from(&without_segments())
            .unwrap()
            .may_be_missing_elsewhere(Some(System::Aarch64));
        assert_eq!(processor, ["it is for x86-64, and was to be for ARM64"]);
    }

    #[test]
    fn a_static_program_asks_for_nothing_and_passes() {
        let program = without_segments();
        let asks_for = AsksFor::read_from(&program).unwrap();
        assert_eq!(
            asks_for.to_string(),
            "for x86-64, asks for no shared library"
        );
        assert!(missing(&program).is_empty());
    }

    #[test]
    fn a_file_that_is_no_program_or_is_cut_short_is_refused() {
        assert!(AsksFor::read_from(b"#!/bin/sh\n").is_err());
        let last_tag_read_ends = 0xea8 + 14 * 16 + 8;
        for length in 0..last_tag_read_ends {
            assert!(
                AsksFor::read_from(&NEWER_GLIBC[..length]).is_err(),
                "{length}"
            );
        }
    }
}
