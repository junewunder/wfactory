use std::path::Path;

use harness_file::HarnessFile;
use repo_checks::{Check, Evidence, Kind, Listing, SaidBy, Script};

use super::proposals::{As, InTheFile, Proposal, Sorted, sorted};
use super::written;

fn check(name: &str, runs: &str, directory: &str, kind: Kind) -> Check {
    Check {
        script: Script {
            name: name.to_owned(),
            runs: vec![runs.to_owned()],
            commands: Vec::new(),
            command: format!("npm run {name}"),
            directory: directory.to_owned(),
            file: String::from("package.json"),
            needs: Vec::new(),
            calls: Vec::new(),
            advice: None,
            guides: Vec::new(),
            in_ci: repo_checks::AsInCi::default(),
        },
        kind,
        from: Some(Evidence {
            by: SaidBy::Name,
            words: vec![name.to_owned()],
        }),
    }
}

fn sorted_of(checks: Vec<Check>) -> Sorted {
    let listing = Listing {
        top: String::from("/made-up"),
        checks,
        not_checks: Vec::new(),
        no_command: Vec::new(),
        ci: Vec::new(),
        not_read: Vec::new(),
        left_out: Vec::new(),
        not_on_disk: 0,
    };
    sorted(&listing, &InTheFile::default())
}

fn names(sorted: &Sorted) -> Vec<&str> {
    let proposals = sorted.proposals.iter();
    proposals.map(|proposal| proposal.name.as_str()).collect()
}

fn listed(files: &[(&str, &str)]) -> Listing {
    let folder = tempfile::tempdir().unwrap();
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(folder.path())
        .status()
        .unwrap();
    assert!(made.success());
    for (name, text) in files {
        std::fs::write(folder.path().join(name), text).unwrap();
    }
    repo_checks::list(folder.path()).unwrap()
}

fn listed_scripts(scripts: &[(&str, &str)]) -> Listing {
    let scripts: serde_json::Map<String, serde_json::Value> = scripts
        .iter()
        .map(|(name, runs)| ((*name).to_owned(), (*runs).into()))
        .collect();
    let package = serde_json::json!({ "scripts": scripts }).to_string();
    listed(&[("package.json", &package)])
}

fn why_left_out(listing: &Listing, command: &str) -> Option<String> {
    let sorted = sorted(listing, &InTheFile::default());
    let left_out = sorted.left_out.into_iter();
    let why = left_out
        .filter(|it| it.command == command)
        .map(|it| it.why)
        .next();
    let is_proposed = sorted.proposals.iter().any(|it| it.command == command);
    assert_ne!(is_proposed, why.is_some(), "{command}");
    why
}

const REWRITES: Option<&str> = Some("rewrites files");
const NEVER_ENDS: Option<&str> = Some("watches the files and does not end");
const PRINTS: Option<&str> = Some("prints the files formatted and judges nothing");

#[test]
fn what_rewrites_files_never_ends_or_says_nothing_is_no_proposal() {
    let table = [
        ("lint", "eslint .", Kind::Lint, None),
        ("lint", "eslint . --fix", Kind::Lint, REWRITES),
        ("lint:fix", "x", Kind::Lint, REWRITES),
        ("lint", "black . && flake8", Kind::Lint, REWRITES),
        ("lint", "black --check . && flake8", Kind::Lint, None),
        ("lint", "gofmt -w . && go vet", Kind::Lint, REWRITES),
        (
            "check",
            "cargo fmt && cargo clippy",
            Kind::CannotTell,
            REWRITES,
        ),
        (
            "check",
            "sh -c 'isort . && flake8'",
            Kind::CannotTell,
            REWRITES,
        ),
        ("format", "prettier .", Kind::Format, PRINTS),
        ("format", "prettier . --check", Kind::Format, None),
        ("format", "black -l 100 .", Kind::Format, REWRITES),
        ("format", "isort -l 100 .", Kind::Format, REWRITES),
        ("format", "isort -c .", Kind::Format, None),
        ("format", "./tidy", Kind::Format, REWRITES),
        ("format:check", "x", Kind::Format, None),
        (
            "format:check",
            "npm run format:check -w web",
            Kind::Format,
            None,
        ),
        ("fmt", "gofmt -w .", Kind::Format, REWRITES),
        ("fmt", "test -z \"$(gofmt -l .)\"", Kind::Format, None),
        ("test", "vitest --watch", Kind::Tests, NEVER_ENDS),
        ("types", "tsc -w", Kind::Types, NEVER_ENDS),
        ("typecheck", "npm run typecheck -w web", Kind::Types, None),
        ("test", "npm test -w web", Kind::Tests, None),
        ("verify", "./x", Kind::CannotTell, None),
        (
            "clean",
            "rm -r out",
            Kind::CannotTell,
            Some("nothing says what it judges"),
        ),
    ];
    for (name, runs, kind, why) in table {
        let listing = listed_scripts(&[(name, runs)]);
        assert_eq!(listing.checks[0].kind, kind, "{name}: {runs}");
        let left_out = why_left_out(&listing, &format!("npm run {name}"));
        assert_eq!(left_out.as_deref(), why, "{name}: {runs}");
    }
}

#[test]
fn a_script_that_calls_one_that_rewrites_files_is_left_out_with_it() {
    let makefile = |fmt: &str| {
        format!(
            "check: fmt lint\nall-checks: check\nby-file: out/tidy\nout/tidy:\n\t{fmt}\nfmt:\n\t{fmt}\nlint:\n\tcargo clippy\n.PHONY: check all-checks by-file fmt lint\n"
        )
    };
    for (fmt, why) in [
        ("cargo fmt", REWRITES),
        ("./tidy", REWRITES),
        ("cargo fmt --check", None),
    ] {
        let listing = listed(&[("Makefile", &makefile(fmt))]);
        for target in ["fmt", "check", "all-checks"] {
            let left_out = why_left_out(&listing, &format!("make {target}"));
            assert_eq!(left_out.as_deref(), why, "{target}: {fmt}");
        }
        assert_eq!(why_left_out(&listing, "make lint"), None);
    }
    let listing = listed(&[("Makefile", &makefile("cargo fmt"))]);
    let by_a_file = why_left_out(&listing, "make by-file");
    assert_eq!(by_a_file.as_deref(), REWRITES);
}

#[test]
fn a_script_is_judged_by_the_arguments_it_passes_to_the_one_it_calls() {
    let table = [
        ("black .", "npm run format -- --check", None),
        ("black .", "npm run format --check", REWRITES),
        ("isort . && black .", "npm run format -- --check", REWRITES),
        ("prettier .", "npm run format -- --write", REWRITES),
        ("./tidy", "npm run format -- --check", None),
    ];
    for (format, calls, why) in table {
        let listing = listed_scripts(&[("format", format), ("style:check", calls)]);
        let left_out = why_left_out(&listing, "npm run style:check");
        assert_eq!(left_out.as_deref(), why, "{calls}: {format}");
    }
}

#[test]
fn scripts_that_call_each_other_are_judged_to_an_end() {
    let listing = listed_scripts(&[
        ("check", "pnpm run verify --a"),
        ("verify", "pnpm run check --b && cargo fmt"),
    ]);
    for name in ["check", "verify"] {
        let left_out = why_left_out(&listing, &format!("npm run {name}"));
        assert_eq!(left_out.as_deref(), REWRITES, "{name}");
    }
}

#[test]
fn a_command_a_guide_discourages_or_only_a_guide_names_is_no_proposal() {
    let listing = listed(&[
        (
            "package.json",
            r#"{"scripts": {"lint": "eslint .", "test": "jest"}}"#,
        ),
        (
            "AGENTS.md",
            "Never run `npm run lint`.\n\nRun `cargo test`.\n",
        ),
    ]);
    for (command, why) in [
        (
            "npm run lint",
            Some("AGENTS.md:1 discourages it: Never run `npm run lint`."),
        ),
        ("cargo test", Some("only the text of AGENTS.md names it")),
        ("npm run test", None),
    ] {
        let left_out = why_left_out(&listing, command);
        assert_eq!(left_out.as_deref(), why, "{command}");
    }
}

#[test]
fn a_name_that_holds_a_build_word_is_a_job_whatever_else_it_holds() {
    for (name, runs) in [
        ("build:tests", "node make-bundle.js"),
        ("build:tests", "node pack.js"),
        ("build:types", "tsc --emitDeclarationOnly"),
    ] {
        let sorted = sorted(&listed_scripts(&[(name, runs)]), &InTheFile::default());
        let [proposal] = sorted.proposals.as_slice() else {
            panic!("{name} is not the one proposal");
        };
        assert_eq!(proposal.proposed_as, As::Job, "{name}");
        assert!(proposal.why.starts_with("it builds ("), "{name}");
        assert!(proposal.table.contains("time = \"30m\""), "{name}");
    }
}

#[test]
fn each_kind_comes_once_before_any_comes_twice_and_what_is_not_shown_has_the_last_numbers() {
    let mut checks: Vec<Check> = (0..7)
        .map(|nth| check(&format!("test:{nth}"), "jest", ".", Kind::Tests))
        .collect();
    checks.push(check("lint", "eslint", "web", Kind::Lint));
    checks.push(check("build", "tsup", ".", Kind::Build));
    let sorted = sorted_of(checks);
    assert_eq!(
        names(&sorted),
        [
            "lint", "test-0", "test-1", "test-2", "test-3", "test-4", "build", "test-5", "test-6"
        ]
    );
    let shown = |proposal: &&Proposal| proposal.is_shown_first;
    assert_eq!(sorted.proposals.iter().filter(shown).count(), 7);
    assert_eq!(sorted.proposals[6].proposed_as, As::Job);
    assert!(sorted.proposals[7..].iter().all(|it| !it.is_shown_first));
}

#[test]
fn a_name_is_given_once_and_never_the_word_that_runs_every_check() {
    let lint = |directory| check("lint", "eslint", directory, Kind::Lint);
    let sorted = sorted_of(vec![
        lint("."),
        lint("web/app"),
        check("Lint", "eslint", ".", Kind::Lint),
        check("needed", "jest", ".", Kind::Tests),
    ]);
    let mut names = names(&sorted);
    names.sort_unstable();
    assert_eq!(names, ["lint", "lint-web-app", "npm-lint", "npm-needed"]);
}

fn proposal() -> Proposal {
    let mut sorted = sorted_of(vec![check("lint", "eslint", "my web", Kind::Lint)]);
    sorted.proposals.remove(0)
}

fn declined(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

#[test]
fn a_new_file_holds_what_was_accepted_and_declined() {
    let text = written::with(None, &[&proposal()], &declined(&["make docs"])).unwrap();
    assert_eq!(
        text,
        "format = 1\n\n[check.lint]\ncommand = \"cd './my web' && npm run lint\"\ntime = \"10m\" # a guess\n\n[setup]\ndeclined = [\n    \"make docs\",\n]\n"
    );
}

#[test]
fn every_line_and_comment_of_a_file_stays_and_the_list_grows_where_it_stands() {
    let before = "# ours\nformat = 1 # one\n\n[setup] # chosen\n# with care\ndeclined = [\n    \"a\", # slow\n]\n\n[job.z]\ncommand = \"z\"   # odd  spacing\ntime = \"1m\"";
    for newline in ["\n", "\r\n"] {
        let before = before.replace('\n', newline);
        let text = written::with(Some(&before), &[&proposal()], &declined(&["b", "c"])).unwrap();
        let grown = "    \"a\", # slow\n    \"b\",\n    \"c\",\n".replace('\n', newline);
        let old = format!("    \"a\", # slow{newline}");
        let table = proposal().table.replace('\n', newline);
        let expected = format!("{}{newline}{newline}{table}", before.replace(&old, &grown));
        assert_eq!(text, expected);
        assert_eq!(HarnessFile::parse(&text).unwrap().declined, ["a", "b", "c"]);
    }
}

#[test]
fn a_list_on_one_line_a_setup_without_one_and_an_inline_setup_all_take_more() {
    for setup in [
        "[setup]\ndeclined = [\"a\"]\n",
        "[setup]\ndeclined = [\n  \"a\" # slow\n]\n",
        "setup = { declined = [\"a\"] }\n",
        "setup.declined = [\"a\"]\n",
    ] {
        let before = format!("format = 1\n{setup}");
        let text = written::with(Some(&before), &[], &declined(&["b"])).unwrap();
        assert_eq!(
            HarnessFile::parse(&text).unwrap().declined,
            ["a", "b"],
            "{text}"
        );
        assert_eq!(text.contains("# slow"), before.contains("# slow"));
    }
    let text = written::with(Some("format = 1\n[setup]\n"), &[], &declined(&["b"])).unwrap();
    assert_eq!(HarnessFile::parse(&text).unwrap().declined, ["b"]);
}

#[test]
fn a_file_whose_form_takes_no_table_at_its_end_is_refused_with_the_tables_to_write() {
    let before = "format = 1\ncheck = { a = { command = \"a\", time = \"1m\" } }\n";
    let refused = written::with(Some(before), &[&proposal()], &[]).unwrap_err();
    let refused = refused.to_string();
    assert!(refused.contains("write them in by hand"), "{refused}");
    assert!(refused.contains("[check.lint]"), "{refused}");
}

#[cfg(unix)]
#[test]
fn a_file_behind_a_link_is_written_where_it_lies() {
    let folder = tempfile::tempdir().unwrap();
    let real = folder.path().join("real.toml");
    std::fs::write(&real, "before").unwrap();
    let link = folder.path().join("wf.toml");
    std::os::unix::fs::symlink(Path::new("real.toml"), &link).unwrap();
    written::write(&link, "after").unwrap();
    assert!(link.is_symlink());
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "after");
}
