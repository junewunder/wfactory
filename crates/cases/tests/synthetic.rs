#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use cases::{
    ASSIGNMENT_DIR, CASES_DIR, Candidate, Checked, Materialized, REPO_DIR, Standing, Use, check,
    materialize, materialize_from, pack, record, validate,
};
use wf::Judged;

const ID: &str = "total-without-last-newline";
const PROGRAM: &str = "total.sh";
const SEALED: &str = "tests/last-line.sh";
const LEFT_BEHIND: &str = "__pycache__/left.pyc";
const SOLUTION: &str = "#!/bin/sh
total=0
while IFS=, read -r _ amount || [ -n \"$amount\" ]; do
    total=$((total + amount))
done
echo \"$total\"
";

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut directories = vec![dir.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            match entry.file_type().unwrap().is_dir() {
                true => directories.push(entry.path()),
                false => files.push(entry.path()),
            }
        }
    }
    files.sort();
    files
}

struct Checkout {
    dir: tempfile::TempDir,
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
        };
        let tracked = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(CASES_DIR);
        let folder = tracked.join(ID);
        for from in files_under(&folder) {
            let to = checkout.folder().join(from.strip_prefix(&folder).unwrap());
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(&from, &to).unwrap();
        }
        std::fs::copy(tracked.join(format!("{ID}.toml")), checkout.file()).unwrap();
        std::fs::create_dir(checkout.state_dir()).unwrap();
        git(&checkout.root(), &["init", "-q"]);
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("factory")
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn folder(&self) -> PathBuf {
        self.root().join(CASES_DIR).join(ID)
    }

    fn file(&self) -> PathBuf {
        self.root().join(CASES_DIR).join(format!("{ID}.toml"))
    }

    fn rewrites(&self, change: impl FnOnce(String) -> String) {
        let text = std::fs::read_to_string(self.file()).unwrap();
        std::fs::write(self.file(), change(text)).unwrap();
    }

    fn materializes(&self) -> Materialized {
        materialize(&self.root(), &self.state_dir(), ID, Use::Development).unwrap()
    }

    fn refused(&self) -> String {
        let error = materialize(&self.root(), &self.state_dir(), ID, Use::Development).unwrap_err();
        assert_eq!(files_under(&self.state_dir()), Vec::<PathBuf>::new());
        format!("{error:#}")
    }

    fn checks(&self, repo: &Path, revision: &str) -> Checked {
        check(
            &self.root(),
            &self.state_dir(),
            ID,
            &Candidate { repo, revision },
            Use::Development,
        )
        .unwrap()
    }
}

const ONLY_THE_EXAMPLE: &str = "#!/bin/sh\ncat >/dev/null\necho 7\n";

fn solves(repo: &Path) {
    std::fs::write(repo.join(PROGRAM), SOLUTION).unwrap();
    git(repo, &["commit", "-qam", "solve"]);
}

#[test]
fn its_sealed_check_fails_on_its_base_and_passes_on_a_solution_with_no_journal() {
    let checkout = Checkout::new();
    let made = checkout.materializes();
    let repo = made.at.join(REPO_DIR);
    assert_eq!(made.files, ["assignment.json"]);
    assert_eq!(
        std::fs::read(made.at.join(ASSIGNMENT_DIR).join("assignment.json")).unwrap(),
        std::fs::read(
            checkout
                .folder()
                .join(ASSIGNMENT_DIR)
                .join("assignment.json")
        )
        .unwrap()
    );
    assert_eq!(git(&repo, &["rev-list", "--count", "--all"]), "1");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    assert!(git(&repo, &["ls-tree", "HEAD", PROGRAM]).starts_with("100755"));

    let base = checkout.checks(&repo, "main");
    assert!(matches!(base.judged, Judged::Fail { .. }), "{base:?}");
    assert_eq!(base.fingerprint, Ok(made.fingerprint));
    solves(&repo);
    let solved = checkout.checks(&repo, "main");
    assert!(matches!(solved.judged, Judged::Pass), "{solved:?}");
    assert!(!checkout.state_dir().join("state.db").exists());
}

#[test]
fn nothing_sealed_is_in_the_case_or_in_the_history_of_its_repository() {
    let checkout = Checkout::new();
    let made = checkout.materializes();
    let repo = made.at.join(REPO_DIR);
    let objects = git(
        &repo,
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objectname)",
        ],
    );
    let written: Vec<Vec<u8>> = files_under(&made.at)
        .iter()
        .map(|path| std::fs::read(path).unwrap())
        .collect();
    let sealed = files_under(&checkout.folder().join("sealed"));
    assert!(!sealed.is_empty());
    for path in sealed {
        let blob = git(&repo, &["hash-object", path.to_str().unwrap()]);
        assert!(!objects.contains(&blob), "git holds {}", path.display());
        let content = std::fs::read(&path).unwrap();
        assert!(!written.contains(&content), "it holds {}", path.display());
    }
    let base = checkout.folder().join("base");
    let expected: Vec<String> = files_under(&base)
        .iter()
        .map(|path| path.strip_prefix(&base).unwrap().display().to_string())
        .collect();
    let held = git(&repo, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert_eq!(held.lines().collect::<Vec<_>>(), expected);
}

#[test]
fn a_synthetic_case_that_also_names_past_work_is_refused() {
    let revision = "1".repeat(40);
    for (field, line) in [
        ("unit", String::from("unit = \"issue:7\"")),
        ("landed", format!("landed = \"{revision}\"")),
        ("base", format!("base = \"{revision}\"")),
        ("attempt", String::from("attempt = 1")),
        ("test_paths", String::from("test_paths = [\"tests/**\"]")),
    ] {
        let checkout = Checkout::new();
        checkout.rewrites(|text| format!("{line}\n{text}"));
        let said = checkout.refused();
        assert!(said.contains(&format!("and it has {field}:")), "{said}");
    }
    let checkout = Checkout::new();
    checkout.rewrites(|text| {
        text.replace(
            "[sealed_check]\n",
            &format!("[sealed_check]\nrevision = \"{revision}\"\n"),
        )
    });
    let said = checkout.refused();
    assert!(said.contains("it has sealed_check.revision:"), "{said}");
}

#[test]
fn a_case_that_names_no_past_work_and_is_not_synthetic_is_told_both_ways_out() {
    let checkout = Checkout::new();
    checkout.rewrites(|text| text.replace("synthetic = true\n", ""));
    let said = checkout.refused();
    assert!(
        said.contains("it has no unit") && said.contains("synthetic = true"),
        "{said}"
    );
}

#[test]
fn a_recorded_fingerprint_holds_on_another_checkout_and_names_the_part_that_changed() {
    let checkout = Checkout::new();
    let made = record(
        &checkout.root(),
        &checkout.state_dir(),
        ID,
        Use::Development,
    )
    .unwrap();
    let elsewhere = Checkout::new();
    std::fs::copy(checkout.file(), elsewhere.file()).unwrap();
    let again = elsewhere.materializes();
    assert!(again.recorded);
    assert_eq!(again.fingerprint, made.fingerprint);
    let head = |made: &Materialized| git(&made.at.join(REPO_DIR), &["rev-parse", "HEAD"]);
    assert_eq!(head(&again), head(&made));

    let regated = Checkout::new();
    std::fs::copy(checkout.file(), regated.file()).unwrap();
    regated.rewrites(|text| text.replace("gate = [\"sh\", ", "gate = [\"sh\", \"-e\", "));
    let said = regated.refused();
    assert!(
        said.contains("differs in its record of what its session was given."),
        "{said}"
    );

    for (changed, part) in [
        (format!("base/{PROGRAM}"), "base tree"),
        (format!("sealed/{SEALED}"), "sealed check"),
        (String::from("assignment/assignment.json"), "assignment"),
    ] {
        let edited = Checkout::new();
        std::fs::copy(checkout.file(), edited.file()).unwrap();
        std::fs::write(edited.folder().join(changed), "edited\n").unwrap();
        let said = edited.refused();
        assert!(said.contains(&format!("differs in its {part}.")), "{said}");
    }
}

#[test]
fn a_file_git_ignores_stays_out_of_the_base() {
    let checkout = Checkout::new();
    let clean = checkout.materializes().fingerprint;
    std::fs::write(checkout.root().join(".gitignore"), "__pycache__/\n").unwrap();
    let left = checkout.folder().join("base").join(LEFT_BEHIND);
    std::fs::create_dir_all(left.parent().unwrap()).unwrap();
    std::fs::write(left, "left by a run").unwrap();
    let made = checkout.materializes();
    assert_eq!(made.fingerprint, clean);
    assert!(!made.at.join(REPO_DIR).join(LEFT_BEHIND).exists());
}

#[test]
fn a_sealed_file_is_read_only_from_the_sealed_directory() {
    let checkout = Checkout::new();
    let repo = checkout.materializes().at.join(REPO_DIR);
    for outside in ["tests/absent.sh", "../base/total.sh", "tests"] {
        checkout.rewrites(|text| {
            text.lines()
                .map(|line| match line.starts_with("files = ") {
                    true => format!("files = [\"{outside}\"]\n"),
                    false => format!("{line}\n"),
                })
                .collect()
        });
        let checked = checkout.checks(&repo, "main");
        let Judged::NoVerdict { why } = checked.judged else {
            panic!("{checked:?}");
        };
        assert!(why.contains(&format!("has no file {outside}")), "{why}");
    }
}

#[test]
fn a_synthetic_case_is_neither_packed_nor_taken_from_a_packed_directory() {
    let checkout = Checkout::new();
    let (root, state_dir) = (checkout.root(), checkout.state_dir());
    let out = checkout.dir.path().join("packed");
    let packed = pack(&root, &state_dir, ID, &out, Use::Development).unwrap_err();
    assert!(
        format!("{packed:#}").contains("run case materialize there"),
        "{packed:#}"
    );
    assert!(!out.exists());
    let from = materialize_from(&root, &state_dir, ID, &out, Use::Development).unwrap_err();
    assert!(format!("{from:#}").contains("leave out --from"), "{from:#}");
}

#[test]
fn its_alternatives_are_patches_against_its_base_directory_and_it_needs_no_landed_revision() {
    let checkout = Checkout::new();
    let repo = checkout.materializes().at.join(REPO_DIR);
    for (alternative, program) in [
        ("right/reads-the-rest.patch", SOLUTION),
        ("wrong/only-the-example.patch", ONLY_THE_EXAMPLE),
    ] {
        std::fs::write(repo.join(PROGRAM), program).unwrap();
        let patch = checkout.folder().join(alternative);
        std::fs::create_dir_all(patch.parent().unwrap()).unwrap();
        std::fs::write(patch, format!("{}\n", git(&repo, &["diff", "--binary"]))).unwrap();
    }
    let validity = validate(
        &checkout.root(),
        &checkout.state_dir(),
        ID,
        Use::Development,
    )
    .unwrap();
    assert_eq!(validity.standing, Standing::Valid, "{validity:?}");
    let runs: Vec<&str> = validity.runs.iter().map(|run| run.run.as_str()).collect();
    assert_eq!(
        runs,
        [
            "base",
            "no such revision",
            "right/reads-the-rest.patch",
            "wrong/only-the-example.patch"
        ]
    );
}
