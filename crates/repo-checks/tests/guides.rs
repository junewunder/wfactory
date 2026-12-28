#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use repo_checks::Advice::{Discouraged, Recommended};
use repo_checks::{Advice, Kind, Listing, Script, list};

struct Repo(tempfile::TempDir);

impl Repo {
    fn of(files: &[(&str, &str)]) -> Repo {
        let repo = Repo(tempfile::tempdir().unwrap());
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.top())
            .status()
            .unwrap();
        assert!(made.success());
        for (name, text) in files {
            let path = repo.top().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        repo
    }

    fn top(&self) -> &Path {
        self.0.path()
    }

    fn list(&self) -> Listing {
        list(self.top()).unwrap()
    }
}

fn listed(files: &[(&str, &str)]) -> Listing {
    Repo::of(files).list()
}

fn scripts(listing: &Listing) -> Vec<&Script> {
    let checks = listing.checks.iter().map(|check| &check.script);
    let not_checks = listing.not_checks.iter().map(|not| &not.script);
    checks.chain(not_checks).collect()
}

fn marks(listing: &Listing) -> Vec<(&str, Option<Advice>)> {
    let scripts = scripts(listing).into_iter();
    scripts
        .map(|script| (script.command.as_str(), script.advice))
        .collect()
}

fn sources(script: &Script) -> Vec<&str> {
    let mut files = vec![script.file.as_str()];
    files.extend(script.guides.iter().map(|said| said.file.as_str()));
    files.dedup();
    files
}

const BOTH_IN_ONE_PARAGRAPH: &str = "# Work\n\nBefore you push, run `x check`. Do not run every test\n(`x test -r`) unless asked.\n";

#[test]
fn each_sentence_marks_its_own_command_and_is_quoted() {
    let listing = listed(&[("AGENTS.md", BOTH_IN_ONE_PARAGRAPH)]);
    assert_eq!(
        marks(&listing),
        [
            ("x check", Some(Recommended)),
            ("x test -r", Some(Discouraged))
        ]
    );
    let discouraged = &listing.checks[1];
    assert_eq!(discouraged.kind, Kind::Tests);
    let said = &discouraged.script.guides[0];
    assert_eq!((said.file.as_str(), said.line), ("AGENTS.md", 3));
    assert_eq!(
        said.sentence.as_deref(),
        Some("Do not run every test (`x test -r`) unless asked.")
    );
}

#[test]
fn a_command_a_script_or_ci_also_has_is_one_entry_that_keeps_the_mark_and_every_source() {
    let package = r#"{"scripts": {"all": "x test -r", "lint": "eslint .", "slow": "x slow"}}"#;
    let workflow = "on: pull_request\njobs:\n  a:\n    runs-on: ubuntu-latest\n    steps:\n      - run: |\n          x ready\n          x slow\n      - run: x fine\n";
    let repo = Repo::of(&[
        (
            "AGENTS.md",
            &format!(
                "{BOTH_IN_ONE_PARAGRAPH}\nNever run `x slow`. Use `npm run lint` instead of `eslint .`.\n"
            ),
        ),
        ("package.json", package),
        (".github/workflows/ci.yml", workflow),
    ]);
    let listing = repo.list();
    assert_eq!(
        marks(&listing),
        [
            ("npm run all", Some(Discouraged)),
            ("npm run lint", Some(Recommended)),
            ("npm run slow", Some(Discouraged)),
            ("x check", Some(Recommended)),
            ("eslint .", Some(Discouraged)),
        ]
    );
    let all = scripts(&listing)[0];
    assert_eq!(sources(all), ["package.json", "AGENTS.md"]);
    assert_eq!(all.guides[0].command, "x test -r");
    assert!(!all.is_only_in_a_guide());
    assert!(scripts(&listing)[3].is_only_in_a_guide());
    let in_ci: Vec<Vec<&str>> = listing.ci[0]
        .steps
        .iter()
        .map(|step| step.guides.iter().map(|it| it.command.as_str()).collect())
        .collect();
    assert_eq!(in_ci, [vec!["x slow"], vec![]]);
}

#[test]
fn a_mention_without_a_mark_does_not_keep_a_ban_from_the_script_it_is_said_of() {
    let package = r#"{"scripts": {"all": "x test -r"}}"#;
    for readme in ["```sh\nnpm run all\n```\n", "CI runs `npm run all`.\n"] {
        let listing = listed(&[
            ("package.json", package),
            (
                "AGENTS.md",
                "Do not run every test (`x test -r`) unless asked.\n",
            ),
            ("README.md", readme),
        ]);
        assert_eq!(
            marks(&listing),
            [("npm run all", Some(Discouraged))],
            "{readme}"
        );
        assert_eq!(
            sources(scripts(&listing)[0]),
            ["package.json", "README.md", "AGENTS.md"]
        );
    }
}

#[test]
fn a_command_is_told_apart_from_its_script_only_where_the_guides_judge_them_differently() {
    for (guide, expected) in [
        (
            "Run `npm run all`. CI runs `x test -r`.\n",
            &[("npm run all", Some(Recommended))][..],
        ),
        (
            "Never run `npm run all`. Run `x test -r`.\n",
            &[
                ("npm run all", Some(Discouraged)),
                ("x test -r", Some(Recommended)),
            ],
        ),
    ] {
        let package = r#"{"scripts": {"all": "x test -r"}}"#;
        let listing = listed(&[("package.json", package), ("AGENTS.md", guide)]);
        assert_eq!(marks(&listing), expected, "{guide}");
    }
}

#[test]
fn words_that_tell_which_tests_are_meant_do_not_discourage_the_command_that_runs_them() {
    for guide in [
        "Run the tests that do not touch the database: `npm run test:unit`\n",
        "Run the tests that do not touch the database:\n\n```sh\nnpm run test:unit\n```\n",
        "```sh\nnpm run test:unit # tests which never touch the database\n```\n",
    ] {
        let package = r#"{"scripts": {"test:unit": "x unit"}}"#;
        let listing = listed(&[("package.json", package), ("README.md", guide)]);
        assert_eq!(marks(&listing), [("npm run test:unit", None)], "{guide}");
        assert_eq!(scripts(&listing)[0].guides.len(), 1, "{guide}");
    }
}

#[test]
fn a_guide_that_names_the_script_marks_it_and_one_with_more_arguments_is_its_own() {
    let listing = listed(&[
        (
            "package.json",
            r#"{"packageManager": "pnpm@9", "scripts": {"test": "x t"}}"#,
        ),
        ("web/package.json", r#"{"scripts": {"lint": "eslint ."}}"#),
        ("web/README.md", "Avoid `pnpm lint`.\n"),
        (
            "README.md",
            "Run `pnpm test`, never run `pnpm test -- --all` and never `npm test`.\n",
        ),
    ]);
    assert_eq!(
        marks(&listing),
        [
            ("pnpm run test", Some(Recommended)),
            ("pnpm run lint", Some(Discouraged)),
            ("pnpm test -- --all", Some(Discouraged)),
            ("npm test", Some(Discouraged)),
        ]
    );
}

#[test]
fn instead_of_discourages_only_what_follows_it() {
    for text in [
        "Use `x a` instead of `x b`.",
        "Use `x a` rather than `x b`.",
        "Instead of `x b`, use `x a`.",
    ] {
        let listing = listed(&[("CLAUDE.md", text)]);
        let mut marks = marks(&listing);
        marks.sort_by_key(|(command, _)| *command);
        assert_eq!(
            marks,
            [("x a", Some(Recommended)), ("x b", Some(Discouraged))],
            "{text}"
        );
    }
    let makefile = ("Makefile", "all:\n\ta\n");
    let listing = listed(&[makefile, ("CLAUDE.md", "Use `a` instead of `b`.\n")]);
    assert_eq!(
        marks(&listing),
        [("make all", Some(Recommended)), ("b", Some(Discouraged))]
    );
}

#[test]
fn a_code_span_that_names_no_command_is_not_listed() {
    let listing = listed(&[
        ("src/a.rs", ""),
        ("scripts/all.sh", ""),
        ("Makefile", ""),
        (
            "AGENTS.md",
            "Never edit `src/a.rs`, `gen/` or `Makefile`. Use `src/a.rs`. Set `LOG_LEVEL=debug`, never \
             `log.level = 1`. Use `read_all()` instead of `read_one`. Use `let x` instead of `var x`. \
             Do not use `--force`, `a::b` or `https://example.com/x y`. Built with `vite` and `jest`. \
             Look with `git status` and `ls -l`. See `docs/a.md docs/b.md`. Use `Some thing`. \
             Avoid `fn main() { x }`. Never write `some thing`. Do not call `some other`.\n\n```rust\nx a\n```\n\n```\nx b\n```\n",
        ),
    ]);
    assert_eq!(marks(&listing), []);
}

#[test]
fn a_script_file_is_a_command_only_where_it_is_run() {
    let listing = listed(&[
        ("scripts/all.sh", ""),
        ("README.md", "Never run `scripts/all.sh`.\n"),
    ]);
    assert_eq!(marks(&listing), [("scripts/all.sh", Some(Discouraged))]);
    let listing = listed(&[
        ("scripts/all.sh", ""),
        ("README.md", "Never edit `scripts/all.sh`.\n"),
    ]);
    assert_eq!(marks(&listing), []);
}

#[test]
fn a_line_of_a_shell_block_goes_by_its_comment_or_by_the_sentence_that_introduces_it() {
    let listing = listed(&[
        ("web/a", ""),
        (
            "CONTRIBUTING.md",
            "\
Before you push, run:

```sh
x check # formats and lints
# do not run every test
x test -r

cd web
x types
```

Never run these:

```console
$ x slow
all is slow
```

Never run every test.

```sh
x other --a \\
  --b
npm install
x try <file>
```
",
        ),
    ]);
    assert_eq!(
        marks(&listing),
        [
            ("x check", Some(Recommended)),
            ("x test -r", Some(Discouraged)),
            ("x types", Some(Recommended)),
            ("x slow", Some(Discouraged)),
            ("x other --a --b", None),
            ("x try <file>", None),
            ("npm install", None),
        ]
    );
    let scripts = scripts(&listing);
    assert_eq!(scripts[2].directory, "web");
    assert_eq!(scripts[5].needs, ["<file>"]);
    let quoted = |at: usize| scripts[at].guides[0].sentence.as_deref();
    assert_eq!(quoted(0), Some("Before you push, run:"));
    assert_eq!(quoted(1), Some("do not run every test"));
    assert_eq!(quoted(4), None);
}

#[test]
fn a_passive_ban_discourages_the_block_it_introduces_and_leaves_the_next_recommendation_alone() {
    for introduction in [
        "These commands must not be run:",
        "Commands that must never be run:",
    ] {
        let guide = format!(
            "{introduction}\n\n```sh\nnpm run all\n```\n\nBefore you push, run:\n\n```sh\nnpm run lint\n```\n"
        );
        let package = r#"{"scripts": {"all": "x test -r", "lint": "x lint"}}"#;
        let listing = listed(&[("package.json", package), ("AGENTS.md", &guide)]);
        assert_eq!(
            marks(&listing),
            [
                ("npm run all", Some(Discouraged)),
                ("npm run lint", Some(Recommended)),
            ],
            "{guide}"
        );
        assert_eq!(
            scripts(&listing)[0].guides[0].sentence.as_deref(),
            Some(introduction)
        );
    }
}

#[test]
fn what_the_words_do_not_settle_has_no_mark() {
    let listing = listed(&[(
        "AGENTS.md",
        "CI runs `x a b`. Only run `x c d` when asked. If you run `x e f`, wait. Never push without running `x g h`.\n",
    )]);
    let marks = marks(&listing);
    assert_eq!(marks.len(), 4, "{marks:?}");
    assert!(
        marks.iter().all(|(_, advice)| advice.is_none()),
        "{marks:?}"
    );
}

#[test]
fn one_guide_that_discourages_a_command_outweighs_another_that_asks_for_it() {
    let listing = listed(&[
        ("AGENTS.md", "Never run `x test`.\n"),
        ("README.md", "Run `x test`.\n"),
        ("web/README.md", "Run `x test`.\n"),
    ]);
    assert_eq!(marks(&listing), [("x test", Some(Discouraged))]);
    let script = scripts(&listing)[0];
    assert_eq!(script.directory, ".");
    assert_eq!(sources(script), ["AGENTS.md", "README.md", "web/README.md"]);
}

#[test]
fn only_guides_and_what_they_link_to_in_the_repository_are_read_and_each_once() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("out.md"), "Run `x outside`.\n").unwrap();
    let repo = Repo::of(&[
        (
            "AGENTS.md",
            "Run `x check`. See [how](docs/how%20to.md#a), [far](https://example.com/far.md), [up](../out.md) and [out](out.md).\n",
        ),
        ("CLAUDE.md", "@AGENTS.md\n"),
        ("docs/how to.md", "Run `x how`. See [more](more.md).\n"),
        ("docs/more.md", "Run `x more`.\n"),
        ("far.md", "Run `x far`.\n"),
    ]);
    std::os::unix::fs::symlink("AGENTS.md", repo.top().join("README.md")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("out.md"), repo.top().join("out.md")).unwrap();
    let listing = repo.list();
    assert_eq!(
        marks(&listing),
        [("x check", Some(Recommended)), ("x how", Some(Recommended))]
    );
    assert_eq!(sources(scripts(&listing)[0]), ["AGENTS.md"]);
    assert_eq!(scripts(&listing)[0].guides.len(), 1);
    assert_eq!(scripts(&listing)[1].directory, ".");
    let not_read: Vec<&str> = listing.not_read.iter().map(|it| it.file.as_str()).collect();
    assert_eq!(not_read, ["out.md"]);
}

#[test]
fn a_linked_guide_among_other_peoples_code_is_not_read() {
    let files = [
        (
            "AGENTS.md",
            "Run `x check`. See [theirs](theirs/how.md) and [ours](docs/how.md).\n",
        ),
        ("docs/how.md", "Run `x how`.\n"),
        ("theirs/how.md", "Run `x theirs`.\n"),
        (".gitattributes", "theirs/** linguist-vendored\n"),
    ];
    assert_eq!(
        marks(&listed(&files)),
        [("x check", Some(Recommended)), ("x how", Some(Recommended))]
    );
}
