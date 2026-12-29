use std::collections::BTreeSet;

use crate::{Does, Kind};

const KIND_WORDS: &[(Kind, &[&str])] = &[
    (
        Kind::Format,
        &["format", "formatting", "fmt", "prettier", "rustfmt"],
    ),
    (
        Kind::Lint,
        &["lint", "lints", "linter", "eslint", "stylelint", "clippy"],
    ),
    (
        Kind::Types,
        &[
            "type",
            "types",
            "typecheck",
            "typechecking",
            "typing",
            "tsc",
            "mypy",
            "pyright",
        ],
    ),
    (
        Kind::Tests,
        &[
            "test",
            "tests",
            "testing",
            "spec",
            "specs",
            "unit",
            "integration",
            "e2e",
            "coverage",
            "jest",
            "vitest",
            "pytest",
        ],
    ),
    (Kind::Build, &["build", "builds", "compile", "bundle"]),
];

const ACTS_ANYWHERE: &[(&str, Does)] = &[
    ("deploy", Does::Deploys),
    ("ship", Does::Deploys),
    ("publish", Does::Publishes),
    ("release", Does::Publishes),
    ("upload", Does::Publishes),
    ("push", Does::Publishes),
    ("install", Does::Installs),
];

const ACTS_AS_THE_FIRST_WORD: &[(&str, Does)] = &[
    ("setup", Does::Installs),
    ("bootstrap", Does::Installs),
    ("start", Does::StartsAServer),
    ("serve", Does::StartsAServer),
    ("server", Does::StartsAServer),
    ("dev", Does::StartsAServer),
    ("preview", Does::StartsAServer),
];

const DO_NOT_BUILD_AS_THE_FIRST_WORD: &[&str] = &[
    "cache",
    "check",
    "clean",
    "configure",
    "deploy",
    "download",
    "install",
    "prepare",
    "publish",
    "push",
    "restore",
    "set",
    "setup",
    "upload",
    "validate",
    "verify",
];

pub fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut after_lowercase = false;
    for c in name.chars() {
        let starts_a_word = c.is_uppercase() && after_lowercase;
        after_lowercase = c.is_lowercase();
        if starts_a_word || !c.is_alphanumeric() {
            words.push(String::new());
        }
        if c.is_alphanumeric()
            && let Some(word) = words.last_mut()
        {
            word.extend(c.to_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

pub fn kind(name: &str) -> Option<(Kind, Vec<String>)> {
    let said: Vec<(Kind, String)> = words(name)
        .into_iter()
        .filter_map(|word| {
            let (kind, _) = KIND_WORDS
                .iter()
                .find(|(_, words)| words.contains(&word.as_str()))?;
            Some((*kind, word))
        })
        .collect();
    the_one_kind(said)
}

const CHECKS_SOMETHING: &[&str] = &["check", "checks", "ci", "validate", "verify"];

pub fn says_it_checks(name: &str) -> bool {
    words(name).iter().any(|word| {
        CHECKS_SOMETHING.contains(&word.as_str())
            || KIND_WORDS
                .iter()
                .any(|(_, words)| words.contains(&word.as_str()))
    })
}

pub fn build_word_in(name: &str) -> Option<String> {
    let is_one = |word: &String| {
        KIND_WORDS
            .iter()
            .any(|(kind, words)| *kind == Kind::Build && words.contains(&word.as_str()))
    };
    words(name).into_iter().find(is_one)
}

pub fn is_a_step_that_builds(name: &str) -> bool {
    let does_another_thing = words(name)
        .first()
        .is_some_and(|first| DO_NOT_BUILD_AS_THE_FIRST_WORD.contains(&first.as_str()));
    !does_another_thing && kind(name).is_some_and(|(kind, _)| kind == Kind::Build)
}

pub fn the_one_kind(said: Vec<(Kind, String)>) -> Option<(Kind, Vec<String>)> {
    let first = said.first()?.0;
    if said.iter().any(|(kind, _)| *kind != first) {
        return None;
    }
    let mut seen = BTreeSet::new();
    let words = said
        .into_iter()
        .map(|(_, word)| word)
        .filter(|word| seen.insert(word.clone()))
        .collect();
    Some((first, words))
}

pub fn act(name: &str) -> Option<(Does, String)> {
    let words = words(name);
    let anywhere = words.iter().find_map(|word| {
        let (_, does) = ACTS_ANYWHERE.iter().find(|(act, _)| act == word)?;
        Some((*does, word.clone()))
    });
    anywhere.or_else(|| {
        let first = words.first()?;
        let (_, does) = ACTS_AS_THE_FIRST_WORD
            .iter()
            .find(|(act, _)| act == first)?;
        Some((*does, first.clone()))
    })
}

#[cfg(test)]
mod tests {
    use super::{act, is_a_step_that_builds, kind};
    use crate::{Does, Kind};

    #[test]
    fn a_name_says_one_kind_or_none() {
        let table = [
            ("lint:fix", Some(Kind::Lint)),
            ("typeCheck", Some(Kind::Types)),
            ("check-types", Some(Kind::Types)),
            ("e2e", Some(Kind::Tests)),
            ("fmt_check", Some(Kind::Format)),
            ("test:lint", None),
            ("check", None),
            ("latest", None),
        ];
        for (name, said) in table {
            assert_eq!(kind(name).map(|(kind, _)| kind), said, "{name}");
        }
    }

    #[test]
    fn a_step_builds_by_its_name_unless_the_name_starts_with_another_act() {
        let table = [
            ("Build the packages", true),
            ("Release build", true),
            ("Install build tools", false),
            ("Set up the build", false),
            ("Verify build", false),
            ("Build and test", false),
            ("Prepare", false),
        ];
        for (name, builds) in table {
            assert_eq!(is_a_step_that_builds(name), builds, "{name}");
        }
    }

    #[test]
    fn a_name_says_an_act_by_a_whole_word() {
        let table = [
            ("check:deploy", Some(Does::Deploys)),
            ("prepublishOnly", None),
            ("start", Some(Does::StartsAServer)),
            ("build:server", None),
            ("restart-notes", None),
        ];
        for (name, said) in table {
            assert_eq!(act(name).map(|(does, _)| does), said, "{name}");
        }
    }
}
