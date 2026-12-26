use std::path::Path;

use crate::Error;
use crate::check::{Globs, RunCheck};
use crate::owner::OwnerScope;

const OF_CI: [&str; 16] = [
    ".github/workflows/**",
    ".github/actions/**",
    ".gitlab-ci.yml",
    ".gitlab/ci/**",
    ".circleci/**",
    ".forgejo/workflows/**",
    ".gitea/workflows/**",
    ".buildkite/**",
    ".woodpecker/**",
    ".woodpecker.yml",
    ".drone.yml",
    ".travis.yml",
    "appveyor.yml",
    "azure-pipelines.yml",
    "bitbucket-pipelines.yml",
    "Jenkinsfile",
];
const HOLDS_WHAT_IT_RUNS: [(&str, &[&str]); 7] = [
    ("make", &["Makefile", "makefile", "GNUmakefile"]),
    ("just", &["justfile", "Justfile", ".justfile"]),
    ("npm", &["package.json"]),
    ("pnpm", &["package.json"]),
    ("yarn", &["package.json"]),
    ("bun", &["package.json"]),
    ("tox", &["tox.ini"]),
];
const PARTS_WORDS_OF_A_SCRIPT: [char; 13] = [
    '"', '\'', '`', ';', '&', '|', '(', ')', '<', '>', '=', '$', '\\',
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecidingFiles(Globs);

impl DecidingFiles {
    pub fn new(
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<DecidingFiles, Error> {
        let globs = Globs::new(patterns, |pattern, why| Error::BadDecidingPattern {
            pattern,
            why,
        })?;
        Ok(DecidingFiles(globs))
    }

    pub fn patterns(&self) -> &[String] {
        self.0.patterns()
    }
}

impl OwnerScope {
    pub(crate) fn decides_what_checks_do(&self, path: &str) -> bool {
        match &self.deciding_files {
            Some(named) => named.0.matches(path),
            None => {
                is_of_ci(path)
                    || self
                        .may_run
                        .iter()
                        .any(|check| is_run_by(&check.run, &self.checkout, path))
            }
        }
    }
}

fn is_of_ci(path: &str) -> bool {
    OF_CI.iter().any(|named| match named.strip_suffix("**") {
        Some(folder) => path.starts_with(folder),
        None => path == *named,
    })
}

fn is_run_by(check: &RunCheck, checkout: &Path, path: &str) -> bool {
    check
        .command
        .iter()
        .flat_map(|argument| {
            argument.split(|c: char| c.is_whitespace() || PARTS_WORDS_OF_A_SCRIPT.contains(&c))
        })
        .any(|word| {
            Path::new(word)
                .strip_prefix(checkout)
                .unwrap_or(Path::new(word.trim_start_matches("./")))
                == Path::new(path)
                || HOLDS_WHAT_IT_RUNS
                    .iter()
                    .any(|(program, files)| *program == word && files.contains(&path))
        })
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;

    fn scope(command: &[&str]) -> OwnerScope {
        OwnerScope::new("/checkout".into(), Vec::new(), None).with_checks([RunCheck {
            name: String::from("gate"),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: crate::MustRunTests::OnATarget,
        }])
    }

    #[test]
    fn with_none_named_the_ci_files_and_the_checks_own_scripts_decide() {
        for (command, path, decides) in [
            (&["true"][..], ".github/workflows/ci.yml", true),
            (&["true"], ".gitlab-ci.yml", true),
            (&["true"], "docs/.gitlab-ci.yml", false),
            (&["./scripts/check.sh", "--all"], "scripts/check.sh", true),
            (
                &["sh", "-c", "cd . && 'scripts/check.sh'; a"],
                "scripts/check.sh",
                true,
            ),
            (&["/checkout/check"], "check", true),
            (&["scripts/check.sh"], "scripts/other.sh", false),
            (&["pytest", "tests"], "tests/test_a.py", false),
            (&["npm", "test"], "package.json", true),
            (&["cargo", "test"], "package.json", false),
            (&["sh", "-c", "exec just check"], "justfile", true),
        ] {
            assert_eq!(
                scope(command).decides_what_checks_do(path),
                decides,
                "{command:?} {path}"
            );
        }
    }

    #[test]
    fn the_files_a_factory_names_take_the_place_of_the_default() -> Result<(), Error> {
        let scope = scope(&["./check.sh"])
            .with_deciding_files(Some(DecidingFiles::new(["xtask/**", "clippy.toml"])?));
        for (path, decides) in [
            ("xtask/src/main.rs", true),
            ("clippy.toml", true),
            ("check.sh", false),
            (".github/workflows/ci.yml", false),
        ] {
            assert_eq!(scope.decides_what_checks_do(path), decides, "{path}");
        }
        let refused = DecidingFiles::new(["a["]).map_err(|error| error.to_string());
        assert!(refused.is_err_and(|why| why.contains("\"a[\"") && why.contains("decide")),);
        Ok(())
    }
}
