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
            command: format!("npm run {name}"),
            directory: directory.to_owned(),
            file: String::from("package.json"),
            needs: Vec::new(),
            calls: Vec::new(),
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
        ci: Vec::new(),
        not_read: Vec::new(),
    };
    sorted(&listing, &InTheFile::default())
}

fn names(sorted: &Sorted) -> Vec<&str> {
    let proposals = sorted.proposals.iter();
    proposals.map(|proposal| proposal.name.as_str()).collect()
}

#[test]
fn what_rewrites_files_never_ends_or_says_nothing_is_no_proposal() {
    let table = [
        ("lint", "eslint .", Kind::Lint, None),
        ("lint", "eslint . --fix", Kind::Lint, Some("rewrites files")),
        ("lint:fix", "x", Kind::Lint, Some("rewrites files")),
        ("format", "prettier .", Kind::Format, Some("rewrites files")),
        ("format", "prettier . --check", Kind::Format, None),
        ("format:check", "x", Kind::Format, None),
        ("fmt", "gofmt -w .", Kind::Format, Some("rewrites files")),
        ("test", "vitest --watch", Kind::Tests, Some("does not end")),
        ("types", "tsc -w", Kind::Types, Some("does not end")),
        ("test", "npm test -w web", Kind::Tests, None),
        ("verify", "./x", Kind::CannotTell, None),
        ("clean", "rm -r out", Kind::CannotTell, Some("nothing says")),
    ];
    for (name, runs, kind, why) in table {
        let sorted = sorted_of(vec![check(name, runs, ".", kind)]);
        let left_out = sorted.left_out.first().map(|it| it.why.as_str());
        match why {
            None => assert_eq!((sorted.proposals.len(), left_out), (1, None), "{runs}"),
            Some(why) => assert!(left_out.unwrap_or_default().contains(why), "{runs}"),
        }
    }
}

#[test]
fn a_script_that_calls_one_that_rewrites_files_is_left_out_with_it() {
    let mut calls = check("lint", "npm run tidy", ".", Kind::Lint);
    calls.script.calls = vec![repo_checks::Called {
        command: String::from("npm run tidy"),
        directory: String::from("."),
    }];
    let tidy = check("tidy", "eslint --fix .", ".", Kind::Lint);
    assert_eq!(sorted_of(vec![calls, tidy]).left_out.len(), 2);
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
