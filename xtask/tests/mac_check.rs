use std::path::Path;
use std::process::{Command, Output};

const TARGET: &str = "aarch64-apple-darwin";
const COMPILER_VARIABLES: [&str; 4] = [
    "CC_aarch64_apple_darwin",
    "AR_aarch64_apple_darwin",
    "CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER",
    "SDKROOT",
];

struct Toolchain {
    dir: tempfile::TempDir,
}

impl Toolchain {
    fn with_a_cargo_that(ends: &str) -> anyhow::Result<Toolchain> {
        let dir = tempfile::tempdir()?;
        let [arguments, variables, library] =
            ["arguments", "variables", "library"].map(|name| dir.path().join(name));
        let cargo = format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nenv >> '{}'\n{ends}\n",
            arguments.display(),
            variables.display()
        );
        let rustc = format!("#!/bin/sh\necho '{}'\n", library.display());
        os::write_program(dir.path().join("cargo"), cargo)?;
        os::write_program(dir.path().join("rustc"), rustc)?;
        Ok(Toolchain { dir })
    }

    fn has_the_target(self) -> anyhow::Result<Toolchain> {
        std::fs::create_dir(self.dir.path().join("library"))?;
        Ok(self)
    }

    fn runs(&self, asked: &[&str]) -> std::io::Result<Output> {
        let mut xtask = Command::new(env!("CARGO_BIN_EXE_xtask"));
        for variable in COMPILER_VARIABLES {
            xtask.env_remove(variable);
        }
        xtask
            .args(asked)
            .env("CARGO", self.dir.path().join("cargo"))
            .env("RUSTC", self.dir.path().join("rustc"))
            .output()
    }

    fn cargo_saw(&self, what: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(what)).unwrap_or_default()
    }

    fn compiler_variables(&self) -> Vec<(&'static str, String)> {
        let seen = self.cargo_saw("variables");
        COMPILER_VARIABLES
            .into_iter()
            .filter_map(|name| {
                let value = seen
                    .lines()
                    .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))?;
                Some((name, value.to_owned()))
            })
            .collect()
    }
}

fn said(ran: &Output) -> String {
    String::from_utf8_lossy(&ran.stderr).into_owned()
}

#[test]
fn every_target_of_the_workspace_is_checked_for_a_mac_with_stand_ins_that_are_there()
-> anyhow::Result<()> {
    let toolchain = Toolchain::with_a_cargo_that("exit 0")?.has_the_target()?;
    let ran = toolchain.runs(&["mac-check"])?;
    assert!(ran.status.success(), "{}", said(&ran));
    let arguments = toolchain.cargo_saw("arguments");
    let words: Vec<&str> = arguments.split_whitespace().collect();
    assert_eq!(words.first(), Some(&"check"));
    assert!(words.contains(&"--workspace"), "{arguments}");
    assert!(words.contains(&"--all-targets"), "{arguments}");
    assert!(
        words.windows(2).any(|pair| pair == ["--target", TARGET]),
        "{arguments}"
    );
    let variables = toolchain.compiler_variables();
    let given = if cfg!(target_vendor = "apple") { 0 } else { 4 };
    assert_eq!(variables.len(), given, "{variables:?}");
    for (name, path) in variables {
        assert!(Path::new(&path).exists(), "{name} names {path}");
    }
    Ok(())
}

#[test]
fn no_other_verb_gives_cargo_the_stand_ins() -> anyhow::Result<()> {
    for verb in [&["soak"][..], &["test", "-p", "os", "--lib"]] {
        let toolchain = Toolchain::with_a_cargo_that("exit 0")?.has_the_target()?;
        toolchain.runs(verb)?;
        assert_ne!(toolchain.cargo_saw("arguments"), "", "{verb:?}");
        assert_eq!(toolchain.compiler_variables(), [], "{verb:?}");
    }
    Ok(())
}

#[test]
fn a_workspace_that_does_not_compile_fails_with_the_words_of_the_compiler() -> anyhow::Result<()> {
    let toolchain = Toolchain::with_a_cargo_that("echo 'error[E0432]: made up' >&2; exit 101")?;
    let ran = toolchain.has_the_target()?.runs(&["mac-check"])?;
    assert!(!ran.status.success());
    assert!(said(&ran).contains("error[E0432]: made up"));
    Ok(())
}

#[test]
fn without_the_target_the_command_that_installs_it_is_named_and_nothing_is_checked()
-> anyhow::Result<()> {
    let toolchain = Toolchain::with_a_cargo_that("exit 0")?;
    let ran = toolchain.runs(&["mac-check"])?;
    assert!(!ran.status.success());
    let said = said(&ran);
    assert!(
        said.contains("rustup target add aarch64-apple-darwin"),
        "{said}"
    );
    assert_eq!(toolchain.cargo_saw("arguments"), "");
    Ok(())
}
