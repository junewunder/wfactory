mod archive;
mod asks_for;

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use clap::{Parser, ValueEnum};

use crate::files;
use archive::Archive;
use asks_for::{AsksFor, NEWEST_GLIBC_ALLOWED, System};

const PROGRAM: &str = "wf";
const PACKAGE: &str = "plain-wf";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const PACKED_IN: &str = "target/pack";
const BUILT_IN: &str = "target/pack/build";
const FLAGS_FROM_OUTSIDE: [&str; 5] = [
    "RUSTFLAGS",
    "CFLAGS",
    "TARGET_CFLAGS",
    "CPPFLAGS",
    "CRATE_CC_NO_DEFAULTS",
];

#[derive(Debug, Parser)]
#[command(
    bin_name = "cargo xtask pack",
    about = "Build the plain wf for one target, so that it starts on any Linux, and pack it",
    after_help = after_help()
)]
struct Asked {
    #[arg(
        long,
        value_enum,
        required_unless_present = "read",
        help = "The system to build for"
    )]
    target: Option<Target>,
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with = "target",
        help = "Build nothing: say which libraries and versions this program asks for, and fail when it would not start elsewhere"
    )]
    read: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Target {
    #[value(name = "x86_64-unknown-linux-musl")]
    X86_64,
    #[value(name = "aarch64-unknown-linux-musl")]
    Aarch64,
}

fn after_help() -> String {
    let (major, minor) = git_places::OLDEST_GIT;
    let (lanes_major, lanes_minor) = git_places::OLDEST_GIT_FOR_LANES;
    format!(
        "It writes target/pack/wf-VERSION-TARGET.tar.gz, which holds the program and the licence, and that archive's line in target/pack/SHA256SUMS. The lines of other archives stay. Nothing is published.\n\nThe build is static, so the program asks the system for no library. It is made from a commit: a tree with uncommitted changes is refused. Then the program is read back, and refused when it asks for a library, a loader or a version that a Linux six years old may not have, or when it holds a path of this machine.\n\nThe program starts there, but it runs the git it finds, and its setup, trust and checks need {major}.{minor} or newer. Ubuntu 22.04 and Debian 12 have one. Older systems need a newer git installed beside the program: Debian 10 has git 2.20, Ubuntu 20.04 has 2.25 and Debian 11 has 2.30. With an older one, wf names the git it found and the version it needs. Lanes and wf's own merges need {lanes_major}.{lanes_minor} or newer, which Ubuntu 22.04 with git 2.34 and Debian 12 with git 2.39 lack: there up refuses before a lane takes a unit and doctor reports it, while setup, trust and checks work.\n\nThe build needs rustup target add TARGET and a C compiler for the target, such as musl-gcc. RUSTFLAGS, CFLAGS and the flags in cargo's own configuration are left out of it, since they may ask for a processor like this machine's."
    )
}

impl Target {
    pub fn name(self) -> &'static str {
        match self {
            Target::X86_64 => "x86_64-unknown-linux-musl",
            Target::Aarch64 => "aarch64-unknown-linux-musl",
        }
    }

    pub fn runner(self) -> &'static str {
        match self {
            Target::X86_64 => "ubuntu-24.04",
            Target::Aarch64 => "ubuntu-24.04-arm",
        }
    }

    fn system(self) -> System {
        match self {
            Target::X86_64 => System::X86_64,
            Target::Aarch64 => System::Aarch64,
        }
    }
}

pub fn run(root: &Path) -> anyhow::Result<()> {
    let asked = Asked::parse_from(std::env::args_os().skip(1));
    match (asked.read, asked.target) {
        (Some(file), _) => starts_elsewhere(&file, &read(&file)?, None),
        (None, Some(target)) => pack(root, target),
        (None, None) => bail!("name a target with --target"),
    }
}

fn pack(root: &Path, target: Target) -> anyhow::Result<()> {
    let commit = commit_of_a_clean_tree(root)?;
    let machine = PathsOfThisMachine::known(root);
    let built = root
        .join(BUILT_IN)
        .join(target.name())
        .join("release")
        .join(PROGRAM);
    let status = crate::start(&mut build(root, target, &machine), crate::CARGO_REMEDY)?.wait()?;
    if !status.success() {
        bail!(build_failed(target));
    }
    if commit_of_a_clean_tree(root)? != commit {
        bail!(
            "another commit was checked out during the build, so the program may hold files of both: run it again"
        );
    }
    let program = read(&built)?;
    starts_elsewhere(&built, &program, Some(target.system()))?;
    machine.refuse_in(&program)?;
    let archive = Archive::of(
        &format!("{PROGRAM}-{VERSION}-{}", target.name()),
        &[
            (PROGRAM, 0o755, &program),
            ("LICENSE", 0o644, &read(&root.join("LICENSE"))?),
        ],
    )?;
    let written = archive.write_with_its_checksum(&root.join(PACKED_IN))?;
    println!("packed {} from {commit}", written.display());
    Ok(())
}

fn read(file: &Path) -> anyhow::Result<Vec<u8>> {
    std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))
}

fn starts_elsewhere(file: &Path, program: &[u8], built_for: Option<System>) -> anyhow::Result<()> {
    let asks_for = AsksFor::read_from(program)
        .with_context(|| format!("cannot tell what {} asks for", file.display()))?;
    println!("{}: {asks_for}", file.display());
    let missing = asks_for.may_be_missing_elsewhere(built_for);
    if !missing.is_empty() {
        bail!(
            "{} would not start on every Linux of the last six years, which may have a glibc as old as {NEWEST_GLIBC_ALLOWED}:\n{}",
            file.display(),
            missing.join("\n")
        );
    }
    Ok(())
}

fn commit_of_a_clean_tree(root: &Path) -> anyhow::Result<String> {
    let changed = files::read_git(root, &["status", "--porcelain", "--untracked-files=all"])?;
    if !changed.is_empty() {
        bail!(
            "the program names the commit it is built from, and these files differ from it, so commit them or take them away first:\n{}",
            String::from_utf8_lossy(&changed).trim_end()
        );
    }
    let commit = files::read_git(root, &["rev-parse", "--verify", "HEAD"])?;
    Ok(String::from_utf8_lossy(&commit).trim().to_owned())
}

fn build(root: &Path, target: Target, machine: &PathsOfThisMachine) -> Command {
    let name = target.name();
    let mut command = crate::cargo(
        root,
        &[
            "build",
            "--locked",
            "--release",
            "--package",
            PACKAGE,
            "--bin",
            PROGRAM,
            "--target",
            name,
            "--target-dir",
            BUILT_IN,
        ],
    );
    for flags in FLAGS_FROM_OUTSIDE {
        command.env_remove(flags);
    }
    command
        .env_remove(format!("CFLAGS_{name}"))
        .env("CARGO_BUILD_BUILD_DIR", root.join(BUILT_IN))
        .env("CARGO_PROFILE_RELEASE_STRIP", "symbols")
        .env("CARGO_ENCODED_RUSTFLAGS", machine.hidden_from_rust())
        .env(
            format!("CFLAGS_{}", name.replace('-', "_")),
            machine.hidden_from_c(),
        );
    command
}

fn build_failed(target: Target) -> String {
    let name = target.name();
    let variable = name.replace('-', "_");
    format!(
        "the build failed. It needs Rust's own files for the target, from rustup target add {name}, and a C compiler for it, since SQLite is compiled in. For the processor of this machine that is musl-gcc, in the package musl-tools on Debian and Ubuntu and musl-gcc on Fedora. For another processor, name the compiler in CC_{variable} and the linker in CARGO_TARGET_{}_LINKER",
        variable.to_uppercase()
    )
}

struct PathsOfThisMachine(Vec<(PathBuf, &'static str)>);

impl PathsOfThisMachine {
    fn known(root: &Path) -> PathsOfThisMachine {
        let named = |variable: &str| std::env::var_os(variable).map(PathBuf::from);
        PathsOfThisMachine::from_widest_to_narrowest([
            (std::env::home_dir(), "/builder"),
            (named("RUSTUP_HOME"), "/rustup"),
            (named("CARGO_HOME"), "/cargo"),
            (Some(root.to_path_buf()), "/wfactory"),
        ])
    }

    fn from_widest_to_narrowest(
        folders: [(Option<PathBuf>, &'static str); 4],
    ) -> PathsOfThisMachine {
        let mut paths = Vec::new();
        for (folder, shown_as) in folders {
            let Some(folder) = folder else { continue };
            let resolved = folder.canonicalize().ok();
            for path in [Some(folder), resolved].into_iter().flatten() {
                let says_where = path.is_absolute() && path.parent().is_some();
                if says_where && !paths.contains(&(path.clone(), shown_as)) {
                    paths.push((path, shown_as));
                }
            }
        }
        PathsOfThisMachine(paths)
    }

    fn flags(&self, flag: &str, between: &str) -> OsString {
        let flags: Vec<Vec<u8>> = self
            .0
            .iter()
            .map(|(path, shown_as)| {
                [
                    flag.as_bytes(),
                    path.as_os_str().as_bytes(),
                    b"=",
                    shown_as.as_bytes(),
                ]
                .concat()
            })
            .collect();
        OsString::from_vec(flags.join(between.as_bytes()))
    }

    fn hidden_from_rust(&self) -> OsString {
        let mut flags = OsString::from("-Ctarget-feature=+crt-static\u{1f}");
        flags.push(self.flags("--remap-path-prefix=", "\u{1f}"));
        flags
    }

    fn hidden_from_c(&self) -> OsString {
        self.flags("-ffile-prefix-map=", " ")
    }

    fn refuse_in(&self, program: &[u8]) -> anyhow::Result<()> {
        for (path, _) in &self.0 {
            let sought = path.as_os_str().as_bytes();
            if let Some(at) = program
                .windows(sought.len())
                .position(|found| found == sought)
            {
                let text = &program[at..];
                let shown = text
                    .iter()
                    .take(200)
                    .take_while(|byte| byte.is_ascii_graphic())
                    .count();
                bail!(
                    "the program holds a path of the machine that built it: {}",
                    String::from_utf8_lossy(&text[..shown.max(sought.len())])
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use clap::ValueEnum;

    use super::{PathsOfThisMachine, Target, build, commit_of_a_clean_tree, starts_elsewhere};
    use crate::files::tests::Checkout;

    const BUILDER: &str = "/home/builder-of-tests";

    fn machine() -> PathsOfThisMachine {
        PathsOfThisMachine::from_widest_to_narrowest([
            (Some(PathBuf::from(BUILDER)), "/builder"),
            (Some(PathBuf::from("/")), "/rustup"),
            (None, "/cargo"),
            (Some(Path::new(BUILDER).join("wf")), "/wfactory"),
        ])
    }

    #[test]
    fn the_help_and_the_readme_name_the_git_that_wf_needs() {
        let (major, minor) = git_places::OLDEST_GIT;
        let needed = format!("{major}.{minor} or newer");
        let help = super::after_help();
        assert!(help.contains(&format!("need {needed}")), "{help}");
        let readme = Path::new(env!("CARGO_MANIFEST_DIR")).join("../README.md");
        let readme = std::fs::read_to_string(readme).unwrap();
        assert!(
            readme.contains(&format!("Git {needed}")),
            "write in README.md that wf needs Git {needed}"
        );
        let (major, minor) = git_places::OLDEST_GIT_FOR_LANES;
        let for_lanes = format!("{major}.{minor} or newer");
        assert!(help.contains(&format!("merges need {for_lanes}")), "{help}");
        assert!(
            readme.contains(&format!("lanes need {for_lanes}")),
            "write in README.md that lanes need {for_lanes}"
        );
    }

    #[test]
    fn a_tree_with_uncommitted_changes_is_refused_and_the_file_is_named() {
        let checkout = Checkout::on_main(&[("a.txt", "one"), (".gitignore", "target\n")]);
        checkout.put("target/built", "");
        let commit = commit_of_a_clean_tree(checkout.root()).unwrap();
        assert_eq!(commit.len(), 40, "{commit}");
        for changed in ["a.txt", "new/b.txt"] {
            checkout.put(changed, "two");
            let refused = commit_of_a_clean_tree(checkout.root()).unwrap_err();
            assert!(refused.to_string().contains(changed), "{refused}");
            checkout.git(&["add", "-A"]);
            assert!(commit_of_a_clean_tree(checkout.root()).is_err());
            checkout.commit();
            assert_ne!(commit_of_a_clean_tree(checkout.root()).unwrap(), commit);
        }
    }

    #[test]
    fn a_program_that_holds_the_builders_home_is_refused_with_the_whole_path() {
        let machine = machine();
        let holds = format!("\0text\0{BUILDER}/.cargo/a.rs\0more /\0");
        let refused = machine.refuse_in(holds.as_bytes()).unwrap_err().to_string();
        assert!(
            refused.ends_with(&format!(": {BUILDER}/.cargo/a.rs")),
            "{refused}"
        );
        machine
            .refuse_in(b"\0/builder/.cargo/a.rs\0/home/builder\0")
            .unwrap();
    }

    #[test]
    fn the_build_takes_no_flags_from_outside_and_hides_the_paths_from_both_compilers() {
        for target in Target::value_variants() {
            let named = target.to_possible_value().unwrap();
            assert_eq!(named.get_name(), target.name());
            let command = build(Path::new("/w"), *target, &machine());
            let set = |name: &str| {
                command
                    .get_envs()
                    .find(|(set, _)| *set == name)
                    .map(|(_, value)| value.map(|value| value.to_str().unwrap().to_owned()))
            };
            let failed = super::build_failed(*target);
            let linker = named.get_name().replace('-', "_").to_uppercase();
            assert!(
                failed.contains(&format!("CARGO_TARGET_{linker}_LINKER")),
                "{failed}"
            );
            for flags in super::FLAGS_FROM_OUTSIDE {
                assert_eq!(set(flags), Some(None), "{flags}");
            }
            assert_eq!(
                set("CARGO_ENCODED_RUSTFLAGS").flatten().unwrap(),
                format!(
                    "-Ctarget-feature=+crt-static\u{1f}--remap-path-prefix={BUILDER}=/builder\u{1f}--remap-path-prefix={BUILDER}/wf=/wfactory"
                )
            );
            let for_c = format!("CFLAGS_{}", target.name().replace('-', "_"));
            assert_eq!(
                set(&for_c).flatten().unwrap(),
                format!(
                    "-ffile-prefix-map={BUILDER}=/builder -ffile-prefix-map={BUILDER}/wf=/wfactory"
                )
            );
        }
    }

    #[test]
    fn the_checked_in_program_is_refused_by_its_name_and_version() {
        let file = Path::new("made-up-program");
        let refused = starts_elsewhere(file, super::asks_for::tests::NEWER_GLIBC, None)
            .unwrap_err()
            .to_string();
        for said in ["made-up-program", "GLIBC_2.38", "2.28"] {
            assert!(refused.contains(said), "{refused}");
        }
    }
}
