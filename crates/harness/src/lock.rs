use std::path::Path;
use std::process::Command;

use wf::{Resolver, Stop};

const LOCK: &str = "Cargo.lock";

pub fn resolver() -> Result<Resolver, Stop> {
    Ok(Resolver::new("lock", [LOCK], resolve)?)
}

fn resolve(tree: &Path, _: &[String]) -> Result<(), String> {
    let unmerged = run(
        tree,
        "git",
        &[
            "diff",
            "--name-only",
            "--diff-filter=U",
            "--",
            ":(top,glob)**/Cargo.toml",
        ],
    )?;
    if !unmerged.is_empty() {
        return Err(format!(
            "cargo can write {LOCK} only after these manifests are merged: {}",
            unmerged.lines().collect::<Vec<_>>().join(", ")
        ));
    }
    let base_side = "--theirs";
    run(tree, "git", &["checkout", base_side, "--", LOCK])?;
    run(tree, "cargo", &["update", "--workspace", "--offline"])?;
    run(tree, "git", &["add", "--", LOCK])?;
    Ok(())
}

fn run(tree: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let command = format!("{program} {}", args.join(" "));
    let output = Command::new(program)
        .current_dir(tree)
        .args(args)
        .output()
        .map_err(|why| format!("{command}: {why}"))?;
    if !output.status.success() {
        return Err(format!(
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use wf::anyhow::{Error, Result, ensure};

    use super::*;

    const HARNESS: &str = "crates/harness/Cargo.toml";
    const PINNED: &str = "name = \"anchor\"\nversion = \"1.0.0\"\n";
    const LEFT: &str = "left = { path = \"../left\" }\n";
    const RIGHT: &str = "right = { path = \"../right\" }\n";

    struct Conflict {
        dir: tempfile::TempDir,
    }

    impl Conflict {
        fn between(left: &str, right: &str) -> Result<Conflict> {
            let conflict = Conflict {
                dir: tempfile::tempdir()?,
            };
            conflict.write(
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\nexclude = [\"vendor\"]\n",
            )?;
            conflict.write(
                ".cargo/config.toml",
                "[source.crates-io]\nreplace-with = \"vendored\"\n[source.vendored]\ndirectory = \"vendor\"\n",
            )?;
            conflict.package("crates/harness", "harness", "0.1.0", "anchor = \"1\"\n")?;
            conflict.git(&["init", "-q", "-b", "base"])?;
            conflict.git(&["config", "core.autocrlf", "false"])?;
            conflict.vendors_anchor("1.0.0")?;
            conflict.cargo(&["generate-lockfile", "--offline"])?;
            conflict.vendors_anchor("1.1.0")?;
            conflict.commit()?;
            conflict.git(&["switch", "-qc", "pr"])?;
            conflict.adds("left", left)?;
            conflict.git(&["switch", "-q", "base"])?;
            conflict.adds("right", right)?;
            ensure!(
                conflict.read(LOCK)?.contains(PINNED),
                "the base branch must pin the older anchor before the resolver runs"
            );
            conflict.git(&["switch", "-q", "pr"])?;
            ensure!(
                conflict.git(&["merge", "-q", "base"]).is_err(),
                "the two branches must conflict: name no package that sorts between left and right"
            );
            Ok(conflict)
        }

        fn write(&self, file: &str, content: &str) -> Result<()> {
            let path = self.dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap_or(self.dir.path()))?;
            Ok(fs::write(path, content)?)
        }

        fn read(&self, file: &str) -> Result<String> {
            Ok(fs::read_to_string(self.dir.path().join(file))?)
        }

        fn package(&self, at: &str, name: &str, version: &str, dependencies: &str) -> Result<()> {
            self.write(&format!("{at}/src/lib.rs"), "")?;
            self.write(
                &format!("{at}/Cargo.toml"),
                &format!(
                    "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2024\"\n\n[dependencies]\n{dependencies}"
                ),
            )
        }

        fn vendors_anchor(&self, version: &str) -> Result<()> {
            let vendored = format!("vendor/anchor-{version}");
            self.package(&vendored, "anchor", version, "")?;
            self.write(
                &format!("{vendored}/.cargo-checksum.json"),
                "{\"files\":{}}",
            )
        }

        fn adds(&self, name: &str, harness_dependency: &str) -> Result<()> {
            self.package(&format!("crates/{name}"), name, "0.1.0", "")?;
            let manifest = self.read(HARNESS)?;
            self.write(HARNESS, &format!("{manifest}{harness_dependency}"))?;
            self.cargo(&["metadata", "--offline", "--format-version", "1"])?;
            self.commit()
        }

        fn commit(&self) -> Result<()> {
            self.git(&["add", "."])?;
            self.git(&["commit", "-qm", "change"])?;
            Ok(())
        }

        fn git(&self, args: &[&str]) -> Result<String> {
            let author = [
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
            ];
            run(self.dir.path(), "git", &[&author, args].concat()).map_err(Error::msg)
        }

        fn cargo(&self, args: &[&str]) -> Result<String> {
            run(self.dir.path(), "cargo", args).map_err(Error::msg)
        }

        fn unmerged(&self) -> Result<Vec<String>> {
            let listed = self.git(&["diff", "--name-only", "--diff-filter=U"])?;
            Ok(listed.lines().map(String::from).collect())
        }

        fn files(&self) -> Result<BTreeMap<String, String>> {
            self.git(&["ls-files", "--cached", "--others", "--deduplicate"])?
                .lines()
                .map(|file| Ok((file.to_owned(), self.read(file)?)))
                .collect()
        }

        fn settle(&self, resolver: &Resolver) -> Result<()> {
            let handed: Vec<String> = self
                .unmerged()?
                .into_iter()
                .filter(|file| resolver.settles(file))
                .collect();
            resolver
                .resolve(self.dir.path(), &handed)
                .map_err(Error::msg)
        }

        fn assert_the_lock_fits_the_merged_manifests(&self) -> Result<()> {
            self.cargo(&["metadata", "--locked", "--offline", "--format-version", "1"])?;
            let staged = self.git(&["show", ":Cargo.lock"])?;
            for package in ["left", "right"] {
                assert!(
                    staged.contains(&format!("name = \"{package}\"\n")),
                    "{staged}"
                );
            }
            assert!(
                staged.contains(PINNED),
                "keep the version the base branch pinned: {staged}"
            );
            Ok(())
        }
    }

    #[test]
    fn a_crate_from_each_branch_is_locked_and_no_other_file_or_pin_changes() -> Result<()> {
        let conflict = Conflict::between("", "")?;
        assert_eq!(conflict.unmerged()?, [LOCK]);
        let mut before = conflict.files()?;
        conflict.settle(&resolver()?)?;
        assert!(conflict.unmerged()?.is_empty());
        conflict.assert_the_lock_fits_the_merged_manifests()?;
        let mut after = conflict.files()?;
        assert_ne!(before.remove(LOCK), after.remove(LOCK));
        assert_eq!(before, after);
        Ok(())
    }

    #[test]
    fn the_harness_settles_the_manifest_and_then_the_lock() -> Result<()> {
        let conflict = Conflict::between(LEFT, RIGHT)?;
        assert_eq!(conflict.unmerged()?, [LOCK, HARNESS]);
        for resolver in crate::resolvers()? {
            conflict.settle(&resolver)?;
        }
        assert!(conflict.unmerged()?.is_empty());
        conflict.assert_the_lock_fits_the_merged_manifests()
    }

    #[test]
    fn the_lock_waits_for_an_unmerged_manifest() -> Result<()> {
        let conflict = Conflict::between(LEFT, RIGHT)?;
        let before = conflict.files()?;
        let refused = conflict.settle(&resolver()?);
        assert!(refused.is_err_and(|why| why.to_string().contains(HARNESS)));
        assert_eq!(conflict.unmerged()?, [LOCK, HARNESS]);
        assert_eq!(conflict.files()?, before);
        Ok(())
    }

    #[test]
    fn a_lock_cargo_cannot_finish_offline_stays_unmerged() -> Result<()> {
        let conflict = Conflict::between("", "")?;
        conflict.package("crates/left", "left", "0.1.0", "absent = \"1\"\n")?;
        assert!(conflict.settle(&resolver()?).is_err());
        assert_eq!(conflict.unmerged()?, [LOCK]);
        Ok(())
    }
}
