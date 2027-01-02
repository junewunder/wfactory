#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::{Command, Output};

use harness_file::HarnessFile;
use serde_json::Value;
use test_services::command_in_world;

const PROGRAMS: &[&str] = &[
    "npm", "npx", "node", "sh", "bash", "make", "just", "cargo", "eslint", "jest", "tsup",
];

struct Repo {
    dir: tempfile::TempDir,
    root: PathBuf,
}

fn package(scripts: &[(&str, &str)]) -> String {
    let scripts: serde_json::Map<String, Value> = scripts
        .iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).into()))
        .collect();
    serde_json::json!({ "scripts": scripts }).to_string()
}

const FOUR: [(&str, &str); 4] = [
    ("lint", "eslint ."),
    ("test", "jest"),
    ("build", "tsup"),
    ("release", "npm publish"),
];

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir_all(dir.path().join("bin")).unwrap();
        std::fs::create_dir(&root).unwrap();
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(made.success());
        let repo = Repo { dir, root };
        for program in PROGRAMS {
            let file = repo.dir.path().join("bin").join(program);
            let called = repo.called();
            let text = format!(
                "#!/bin/sh\necho {program} \"$@\" >> '{}'\n",
                called.display()
            );
            os::write_program(&file, &text).unwrap();
        }
        repo
    }

    fn with(scripts: &[(&str, &str)]) -> Repo {
        let repo = Repo::new();
        repo.write("package.json", &package(scripts));
        repo
    }

    fn called(&self) -> PathBuf {
        self.dir.path().join("called")
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.root.join(name), text).unwrap();
    }

    fn file(&self) -> Option<String> {
        std::fs::read_to_string(self.root.join("wf.toml")).ok()
    }

    fn setup(&self, args: &[&str]) -> Output {
        self.run("setup", args)
    }

    fn run(&self, command: &str, args: &[&str]) -> Output {
        let path = std::env::var("PATH").unwrap();
        let bin = self.dir.path().join("bin");
        let ran = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), self.dir.path())
            .arg(command)
            .args(args)
            .current_dir(&self.root)
            .env("PATH", format!("{}:{path}", bin.display()))
            .output()
            .unwrap();
        assert!(!self.called().exists(), "a command that was found was run");
        assert!(!self.root.join(".wf").exists());
        ran
    }

    fn says(&self, args: &[&str]) -> String {
        let ran = self.setup(args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.says(&[&["--json"], args].concat())).unwrap()
    }

    fn proposed(&self) -> Vec<(u64, String, String)> {
        let said = self.json(&[]);
        let proposals = said["proposals"].as_array().unwrap().iter();
        proposals
            .map(|it| {
                let text = |key: &str| it[key].as_str().unwrap().to_owned();
                (it["number"].as_u64().unwrap(), text("as"), text("command"))
            })
            .collect()
    }
}

fn one(number: u64, proposed_as: &str, command: &str) -> (u64, String, String) {
    (number, proposed_as.to_owned(), command.to_owned())
}

#[test]
fn harness_anything_is_one_skill_for_codex_and_claude_code() {
    let top = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let skill = top.join(".agents/skills/harness-anything/SKILL.md");
    let claude = top.join(".claude/skills/harness-anything/SKILL.md");
    assert!(
        claude.is_symlink(),
        "link SKILL.md itself, since linking its directory prevents cargo xtask check from reusing any test result"
    );
    assert_eq!(
        claude.canonicalize().ok(),
        Some(skill.canonicalize().unwrap()),
        "link .claude/skills/harness-anything/SKILL.md to ../../../.agents/skills/harness-anything/SKILL.md"
    );
    let text = std::fs::read_to_string(skill).unwrap();
    let (front, body) = instructions::split_front_matter(&text);
    assert!(
        front
            .is_some_and(|fields| fields.is("name", "harness-anything")
                && fields.text("description").is_some())
            && !body.trim().is_empty(),
        "give SKILL.md the name harness-anything, a description and instructions"
    );
}

#[test]
fn harness_anything_gives_the_same_skill_before_setup_and_without_trusting_a_clone() {
    let repo = Repo::with(&FOUR);
    let skill = include_str!("../../../.agents/skills/harness-anything/SKILL.md");
    let map = include_str!("../by-hand.txt");
    for file in [
        None,
        Some("format = 1\n[check.test]\ncommand = 'npm test'\ntime = '1m'\n"),
    ] {
        if let Some(text) = file {
            repo.write("wf.toml", text);
        }
        let read = |args: &[&str]| {
            let ran = repo.run("harness-anything", args);
            assert!(
                ran.status.success(),
                "give the skill without setup or trust: {ran:?}"
            );
            String::from_utf8(ran.stdout).unwrap()
        };
        assert_eq!(read(&[]), skill, "print the installable SKILL.md unchanged");
        let json: Value = serde_json::from_str(&read(&["--json"])).unwrap();
        assert_eq!(json["skill"], skill);
        assert!(
            read(&["--help"]).contains(map.trim()),
            "show the same map as unused --help even before a factory exists"
        );
        assert_eq!(repo.file().as_deref(), file, "leave the harness file alone");
    }
}

#[test]
fn harness_anything_installed_for_a_person_prints_the_skill_of_the_wf_in_use() {
    let repo = Repo::new();
    let home = repo.dir.path().join("home");
    let claude = home.join(".claude/skills/harness-anything/SKILL.md");
    let codex = home.join(".codex/skills/harness-anything/SKILL.md");
    let install = |args: &[&str]| {
        let ran = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), repo.dir.path())
            .args(["harness-anything", "--install"])
            .args(args)
            .current_dir(&repo.root)
            .env("HOME", &home)
            .env_remove("CODEX_HOME")
            .output()
            .unwrap();
        let said = String::from_utf8([ran.stdout, ran.stderr].concat()).unwrap();
        (ran.status.success(), said)
    };
    let read = |file: &PathBuf| std::fs::read_to_string(file).unwrap();
    let skill = include_str!("../../../.agents/skills/harness-anything/SKILL.md");

    let (ok, said) = install(&[]);
    assert!(!ok && said.contains("--app claude-code"), "{said}");

    std::fs::create_dir_all(home.join(".claude")).unwrap();
    let (ok, said) = install(&[]);
    assert!(ok && said.contains("wrote") && !codex.exists(), "{said}");
    let (front, body) = instructions::split_front_matter(skill);
    let held = read(&claude);
    let (held_front, held_body) = instructions::split_front_matter(&held);
    assert_eq!(
        held_front.and_then(|fields| fields.text("description")),
        front.and_then(|fields| fields.text("description")),
        "an app decides by the description alone when to open the skill"
    );
    assert!(
        held_body.contains("run `wf harness-anything`") && held_body.len() < body.len() / 4,
        "{held_body}"
    );
    assert!(install(&[]).1.contains("is up to date"));

    std::fs::write(&claude, skill).unwrap();
    assert!(install(&[]).1.contains("wrote"), "a whole copy grows old");
    assert_ne!(read(&claude), skill);

    let of_another = "---\nname: other\ndescription: Mine.\n---\n";
    std::fs::write(&claude, of_another).unwrap();
    assert!(
        install(&[])
            .1
            .contains("is no skill named harness-anything")
    );
    assert_eq!(read(&claude), of_another);

    let checkout = home.join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::write(checkout.join("SKILL.md"), skill).unwrap();
    std::fs::create_dir_all(home.join(".codex/skills")).unwrap();
    std::os::unix::fs::symlink(&checkout, codex.parent().unwrap()).unwrap();
    let (ok, said) = install(&["--app", "codex"]);
    assert!(ok && said.contains("it is a link to"), "{said}");
    assert_eq!(read(&checkout.join("SKILL.md")), skill);
}

#[test]
fn a_lint_and_a_test_are_proposed_as_checks_a_build_as_a_job_and_a_release_is_left_out() {
    let repo = Repo::with(&FOUR);
    assert_eq!(
        repo.proposed(),
        [
            one(1, "check", "npm run lint"),
            one(2, "check", "npm run test"),
            one(3, "job", "npm run build"),
        ]
    );
    let said = repo.says(&[]);
    for expected in [
        "wf harness-anything",
        "1. check from package.json: it judges the code by its lints (name: lint)\n[check.lint]\ncommand = [\"npm\", \"run\", \"lint\"]\ntime = \"10m\" # a guess\n",
        "3. job from package.json: it builds (name: build)",
        "Left out:\nnpm run release: publishes (tools: npm publish)\n",
        "setup --accept 1,2 writes those",
    ] {
        assert!(said.contains(expected), "{expected}\nis not in\n{said}");
    }
    assert_eq!(repo.file(), None);
}

#[test]
fn what_was_accepted_or_declined_is_not_proposed_again_and_what_came_later_is() {
    let mut scripts = [&FOUR[..], &[("typecheck", "tsc --noEmit")]].concat();
    let repo = Repo::with(&scripts);
    assert_eq!(repo.proposed().len(), 4);
    let said = repo.says(&["--accept", "1,4"]);
    assert!(said.contains("Declined, and not proposed again"), "{said}");
    let read = HarnessFile::parse(&repo.file().unwrap()).unwrap();
    assert_eq!((read.checks.len(), read.jobs.len()), (1, 1));
    assert_eq!(read.declined, ["npm run typecheck", "npm run test"]);
    assert_eq!(repo.proposed(), []);
    let said = repo.says(&[]);
    assert!(said.contains("Nothing new to propose"), "{said}");

    scripts.push(("lint:css", "stylelint ."));
    repo.write("package.json", &package(&scripts));
    assert_eq!(repo.proposed(), [one(1, "check", "npm run lint:css")]);
    let before = repo.file().unwrap();
    repo.says(&["--accept", "1"]);
    let after = repo.file().unwrap();
    assert!(after.starts_with(&before), "{after}");
    assert!(after.contains("[check.lint-css]"), "{after}");
}

#[test]
fn a_command_the_file_runs_in_words_of_its_own_is_not_proposed() {
    let repo = Repo::with(&FOUR);
    std::fs::create_dir(repo.root.join("web")).unwrap();
    repo.write("web/package.json", &package(&[("lint", "eslint .")]));
    repo.write("pyproject.toml", "[tool.ruff]\n");
    repo.write(
        "wf.toml",
        "format = 1\n[check.all]\ncommand = \"npm run lint -- --quiet && npm test\"\ntime = \"1m\"\n[check.web]\ncommand = \"cd ./web && npm run lint\"\ntime = \"1m\"\n[check.ruff]\ncommand = [\"ruff\", \"check\", \".\"]\ntime = \"1m\"\n",
    );
    assert_eq!(repo.proposed(), [one(1, "job", "npm run build")]);
}

const WORKFLOW: &str = ".github/workflows/ci.yml";

fn workflow(steps: &str) -> String {
    format!("on: pull_request\njobs:\n  all:\n    runs-on: ubuntu-latest\n    steps:\n{steps}")
}

#[test]
fn the_command_the_workflow_runs_is_proposed_accepted_and_known_again() {
    let repo = Repo::new();
    let runs = workflow("      - name: Types\n        run: mypy\n");
    repo.track(&[
        ("pyproject.toml", "[tool.mypy]\nfiles = [\"src\"]\n"),
        (WORKFLOW, &runs),
    ]);
    assert_eq!(repo.proposed(), [one(1, "check", "mypy")]);

    repo.write("pyproject.toml", "[tool.mypy]\nstrict = true\n");
    let runs = workflow("      - name: Types\n        run: mypy src tests\n");
    repo.write(WORKFLOW, &runs);
    let said = repo.says(&[]);
    for expected in [
        "it judges the types (tools: mypy). CI runs this in the step Types of the job all in .github/workflows/ci.yml, so it stands here in place of `mypy .`\n",
        "[check.mypy]\ncommand = [\"mypy\", \"src\", \"tests\"]\n",
    ] {
        assert!(said.contains(expected), "{expected}\nis not in\n{said}");
    }
    repo.says(&["--accept", "1"]);
    assert_eq!(repo.proposed(), []);
    for kept in [
        "[check.types]\ncommand = [\"mypy\", \".\"]\ntime = \"1m\"\n",
        "[setup]\ndeclined = [\"mypy .\"]\n",
    ] {
        repo.write("wf.toml", &format!("format = 1\n{kept}"));
        assert_eq!(repo.proposed(), [], "{kept}");
    }
}

#[test]
fn a_run_that_only_lists_the_tests_is_told_beside_the_check_that_runs_them() {
    for lists in ["pytest --collect-only", "pytest --co"] {
        let repo = Repo::new();
        repo.track(&[
            ("pyproject.toml", "[tool.pytest.ini_options]\n"),
            (WORKFLOW, &workflow(&format!("      - run: {lists}\n"))),
        ]);
        assert_eq!(repo.proposed(), [one(1, "check", "pytest")]);
        let said = repo.says(&[]);
        let expected = format!(
            ". CI runs `{lists}` in the job all in {WORKFLOW} too, which does not run the check itself\n"
        );
        assert!(said.contains(&expected), "{expected}\nis not in\n{said}");
    }
}

#[test]
fn a_step_named_a_build_is_named_with_the_check_after_it_whatever_it_runs() {
    let repo = Repo::with(&[("verify-packed", "node verify.js")]);
    let runs = workflow(
        "      - name: Build the packages\n        run: node scripts/prepare.js\n      - run: npm run verify-packed\n",
    );
    repo.track(&[
        (WORKFLOW, &runs),
        ("scripts/prepare.js", "require('fs').mkdirSync('dist');\n"),
        ("verify.js", "require('fs').accessSync('dist');\n"),
    ]);
    let said = repo.says(&[]);
    let expected = "(name: verify-packed). CI first builds with `node scripts/prepare.js` in the step Build the packages of the job all in .github/workflows/ci.yml, and without that build it may fail\n";
    assert!(said.contains(expected), "{expected}\nis not in\n{said}");
}

#[test]
fn a_command_in_a_step_of_several_lines_is_told_with_its_expressions() {
    let repo = Repo::new();
    let runs = workflow(
        "      - run: |\n          echo checking\n          mypy ${{ github.workspace }}/src\n",
    );
    repo.track(&[
        ("pyproject.toml", "[tool.mypy]\nstrict = true\n"),
        (WORKFLOW, &runs),
    ]);
    assert_eq!(repo.proposed(), [one(1, "check", "mypy .")]);
    let said = repo.says(&[]);
    let expected = "but runs `mypy ${{ github.workspace }}/src` in the job all in";
    assert!(said.contains(expected), "{expected}\nis not in\n{said}");
}

#[test]
fn a_check_that_the_workflow_runs_otherwise_or_after_a_build_says_so() {
    let repo = Repo::with(&[
        ("lint", "eslint ."),
        ("build", "tsup"),
        ("verify-packed", "node verify.js"),
    ]);
    let runs = workflow(
        "      - run: npx eslint . --quiet\n      - name: Build the packages\n        run: npm run build\n      - run: npm run verify-packed\n",
    );
    repo.track(&[(WORKFLOW, &runs)]);
    let said = repo.says(&[]);
    for expected in [
        "(name: lint). CI does not run it so, but runs `npx eslint . --quiet` in the job all in .github/workflows/ci.yml\n[check.lint]\ncommand = [\"npm\", \"run\", \"lint\"]\n",
        "(name: verify-packed). CI first builds with `npm run build` in the step Build the packages of the job all in .github/workflows/ci.yml, and without that build it may fail\n[check.verify-packed]\n",
    ] {
        assert!(said.contains(expected), "{expected}\nis not in\n{said}");
    }
}

#[test]
fn declining_all_and_a_number_that_is_not_there_write_no_table() {
    let repo = Repo::with(&FOUR);
    let refused = repo.setup(&["--accept", "1,9"]);
    let why = String::from_utf8(refused.stderr).unwrap();
    assert!(
        !refused.status.success() && why.contains("no proposal 9"),
        "{why}"
    );
    assert_eq!(repo.file(), None);
    assert!(!repo.setup(&["--accept", "lint"]).status.success());
    repo.says(&["--accept", "none"]);
    let read = HarnessFile::parse(&repo.file().unwrap()).unwrap();
    assert_eq!((read.checks.len(), read.declined.len()), (0, 3));
    assert_eq!(repo.proposed(), []);
}

#[test]
fn checks_past_the_sixth_are_counted_and_not_declined_until_they_are_shown() {
    let names: Vec<String> = (1..=8).map(|nth| format!("test:{nth}")).collect();
    let scripts: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "jest")).collect();
    let repo = Repo::with(&scripts);
    let said = repo.says(&[]);
    assert!(
        said.contains("Not shown: 2 more checks. --all shows them."),
        "{said}"
    );
    assert_eq!(repo.proposed().len(), 6);
    assert!(!repo.setup(&["--accept", "7"]).status.success());
    let all = repo.says(&["--all"]);
    assert!(
        all.contains("8. check") && all.contains("setup --all --accept 1,2"),
        "{all}"
    );
    repo.says(&["--accept", "1"]);
    let left: Vec<String> = repo.proposed().into_iter().map(|it| it.2).collect();
    assert_eq!(left, ["npm run test:7", "npm run test:8"]);
}

#[test]
fn a_repository_with_nothing_to_propose_hears_what_was_looked_for_and_how_to_begin() {
    let said = Repo::new().says(&[]);
    for expected in [
        "wf harness-anything",
        "package.json, GNUmakefile, makefile, Makefile, justfile",
        "pyproject.toml",
        "You can start with a tool alone",
        "To write a first check",
    ] {
        assert!(said.contains(expected), "{expected}\nis not in\n{said}");
    }
    let (_, example) = said.split_once("change here:\n\n").unwrap();
    assert_eq!(HarnessFile::parse(example).unwrap().checks.len(), 1);
}

#[test]
fn a_file_that_cannot_be_read_is_left_as_it_is_and_its_mistake_told() {
    let repo = Repo::with(&FOUR);
    let broken = "format = 1\n[check.lint]\ntime = 5\n";
    repo.write("wf.toml", broken);
    for args in [&[][..], &["--accept", "1"]] {
        let refused = repo.setup(args);
        let why = String::from_utf8(refused.stderr).unwrap();
        assert!(why.contains("wf.toml:3: check.lint.time"), "{why}");
    }
    assert_eq!(repo.file().as_deref(), Some(broken));
}

impl Repo {
    fn track(&self, files: &[(&str, &str)]) {
        for (file, text) in files {
            let path = self.root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            self.write(file, text);
        }
        let added = Command::new("git")
            .args(["add", "."])
            .current_dir(&self.root)
            .status()
            .unwrap();
        assert!(added.success());
    }
}

#[test]
fn lists_and_first_paragraphs_use_only_tracked_files_and_refuse_more_than_a_third() {
    let repo = Repo::new();
    repo.track(&[
        (
            "notes/index.md",
            "- `src/web/` — [Rules](web.md)\n- src — [Everything](all.md)\n- Backend: `jobs.md`\n",
        ),
        ("notes/web.md", "Only for `src/web`."),
        ("notes/all.md", "# All\n\nFor `src`."),
        ("notes/jobs.md", "Run tests."),
        (
            "notes/forms.md",
            "---\ntitle: Forms\n---\n# Forms\n\nEdit src/web.\n\nIgnore `src/backend`.",
        ),
        ("src/web/a", ""),
        ("src/web/nested/b", ""),
        ("src/web/c", ""),
        ("src/backend/d", ""),
    ]);
    repo.write("src/web/untracked", "");
    for n in 0..8 {
        repo.write(&format!("loose-{n}"), "");
    }
    let shown = repo.json(&[]);
    let proposals = shown["proposals"].as_array().unwrap();
    assert_eq!(proposals.len(), 3, "{shown}");
    for from in ["notes/forms.md", "notes/web.md", "notes/jobs.md"] {
        let guide = proposals.iter().find(|it| it["from"] == from).unwrap();
        assert_eq!(guide["as"], "guide");
        assert_eq!(guide["tracked"], 9);
        if from == "notes/jobs.md" {
            assert_eq!(guide["paths"][0], "src/backend/**");
            assert_eq!(guide["covered"], 1);
        } else {
            assert_eq!(guide["paths"][0], "src/web/**");
            assert_eq!(guide["covered"], 3);
        }
    }
    let said = repo.says(&[]);
    assert!(
        said.contains("src/** is too wide: 4 of 9 tracked files"),
        "{said}"
    );
    assert!(!repo.setup(&["--accept", "1,4"]).status.success());
    assert!(!repo.root.join("guides").exists());
    assert_eq!(repo.file(), None);
    repo.says(&["--accept", "none"]);
    assert!(!repo.root.join("guides").exists());
    let later = repo.json(&[]);
    assert_eq!(later["proposals"], serde_json::json!([]));
    assert_eq!(later["declined"], 3);
}

#[test]
fn bad_links_are_named_and_no_guide_is_written_through_a_link() {
    let repo = Repo::new();
    let table = "| Area | Read |\n|---|---|\n| app | [A](../out.md) |\n| app | [B](https://outside.invalid/x) |\n| app | [C](gone.md) |\n| app | [D](rules.md#gone) |\n| app | [E](link.md) |\n| app | [F](rules.md) |\n| [Gone](gone/) | [Rules](rules.md) |\n";
    let outside = repo.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("other.md"), "Other.").unwrap();
    std::os::unix::fs::symlink(outside.join("other.md"), repo.root.join("link.md")).unwrap();
    repo.track(&[
        ("AGENTS.md", table),
        ("app/main", ""),
        ("rules.md", "# Rules\n"),
    ]);
    let said = repo.says(&[]);
    for link in [
        "../out.md",
        "https://outside.invalid/x",
        "gone.md",
        "rules.md#gone",
        "gone/",
        "link.md",
    ] {
        assert!(said.contains(&format!("AGENTS.md: {link}:")), "{said}");
    }
    assert_eq!(repo.json(&[])["proposals"].as_array().unwrap().len(), 1);
    std::os::unix::fs::symlink(&outside, repo.root.join("guides")).unwrap();
    assert!(!repo.setup(&["--accept", "1"]).status.success());
    assert_eq!(std::fs::read_dir(outside).unwrap().count(), 1);
    assert_eq!(repo.file(), None);
}

#[test]
fn a_guide_keeps_its_number_with_all_and_accepting_it_does_not_decline_hidden_commands() {
    let repo = Repo::with(&[
        ("test:1", "jest"),
        ("test:2", "jest"),
        ("test:3", "jest"),
        ("test:4", "jest"),
        ("test:5", "jest"),
        ("test:6", "jest"),
        ("test:7", "jest"),
    ]);
    repo.track(&[("apps/web/a", ""), ("rules.md", "For apps/web.")]);
    for args in [&[][..], &["--all"]] {
        let preview = repo.json(args);
        assert_eq!(preview["proposals"][6]["as"], "guide");
        assert_eq!(preview["proposals"][6]["number"], 7);
    }
    let wrote = repo.json(&["--accept", "1,7"]);
    assert_eq!(wrote["accepted"][1]["as"], "guide");
    let read = HarnessFile::parse(&repo.file().unwrap()).unwrap();
    assert_eq!((read.checks.len(), read.declined.len()), (1, 5));
    assert_eq!(repo.proposed(), [one(1, "check", "npm run test:7")]);
}

#[test]
fn each_folder_in_a_row_gets_its_own_count_and_missing_paths_are_named() {
    let repo = Repo::new();
    repo.track(&[
        ("AGENTS.md", "| Area | Read |\n|---|---|\n| `apps/web`, `packages/ui`, `apps/gone` | [Layout](docs/layout.md) |"),
        ("docs/layout.md", "Align the buttons."),
        ("apps/web/main", ""),
        ("packages/ui/button", ""),
        ("packages/ui/menu", ""),
        ("other", ""),
    ]);
    let shown = repo.json(&[]);
    let guides = shown["proposals"].as_array().unwrap();
    assert_eq!(guides.len(), 2, "{shown}");
    for (folder, count) in [("apps/web/**", 1), ("packages/ui/**", 2)] {
        let guide = guides.iter().find(|it| it["paths"][0] == folder).unwrap();
        assert_eq!(guide["covered"], count);
        assert_eq!(guide["from"], "docs/layout.md");
    }
    assert!(
        shown["guides_left_out"][0]["why"]
            .as_str()
            .unwrap()
            .contains("apps/gone"),
        "{shown}"
    );
    repo.says(&["--accept", "1"]);
    let later = repo.json(&[]);
    assert_eq!(later["in_the_file"], 1);
    assert_eq!(later["declined"], 1);
    assert_eq!(later["proposals"], serde_json::json!([]));
}

#[test]
fn contents_changelog_and_ordinary_lists_offer_no_guides_or_missing_areas() {
    let repo = Repo::new();
    repo.track(&[
        ("README.md", "- [Install](#install)\n- [Some library](https://outside.invalid)\n- [Reference](reference.md)\n- See [notes](reference.md)\n- Browse [examples](examples/)\n\n## Install\n"),
        ("CHANGELOG.md", "- Fixed layout in [#42](https://outside.invalid/pull/42)\n- [Old](#old) — previous version\n- Added `wf setup`, see [docs](docs/setup.md)\n"),
        ("CONTRIBUTING.md", "- Run `cargo test` as in [testing](docs/testing.md)\n- Use tabs and/or spaces, see [style](docs/style.md)\n- [`apps/gone`](reference.md)\n- [install/setup](#install)\n"),
        ("docs/setup.md", "Getting started."),
        ("docs/testing.md", "Run the suite."),
        ("docs/style.md", "Use spaces."),
        ("reference.md", "How to run the tests before a release."),
        ("tests/main", ""),
    ]);
    let shown = repo.json(&["--all"]);
    assert_eq!(shown["proposals"], serde_json::json!([]), "{shown}");
    assert_eq!(shown["guides_left_out"], serde_json::json!([]), "{shown}");
}

#[test]
fn a_tracked_path_can_stand_beside_an_area_given_in_words() {
    let repo = Repo::new();
    repo.track(&[
        (
            "AGENTS.md",
            "| Area | Path | Read |
|---|---|---|
| Mobile layout | `apps/mobile` | [Layout](docs/mobile.md) |
| | apps/mobile | [Forms](docs/forms.md) |

| Component | Code | Read |
|---|---|---|
| Mobile layout | `apps/mobile` | [Icons](docs/icons.md) |

- Mobile layout: `apps/mobile`, see [Size](docs/size.md)
- Mobile layout: apps/mobile, `npm test`, `mobile`, scripts, see [Build](docs/build.md)
",
        ),
        ("docs/mobile.md", "Layout."),
        ("docs/forms.md", "Forms."),
        ("docs/icons.md", "Icons."),
        ("docs/size.md", "Size."),
        ("docs/build.md", "Build."),
        ("apps/mobile/main", ""),
        ("scripts/build", ""),
    ]);
    let shown = repo.json(&["--all"]);
    assert_eq!(shown["guides_left_out"], serde_json::json!([]), "{shown}");
    let guides = shown["proposals"].as_array().unwrap();
    assert_eq!(guides.len(), 5, "{shown}");
    for guide in guides {
        assert_eq!(guide["paths"][0], "apps/mobile/**", "{shown}");
    }
}

#[test]
fn explicit_paths_take_precedence_over_area_names_only_in_path_columns_and_after_list_separators() {
    let repo = Repo::new();
    repo.track(&[
        (
            "AGENTS.md",
            "| Area | Path | Read |
|---|---|---|
| Docs | `apps/docs-site` | [Site](docs/site.md) |

| Area | Directory | Read |
|---|---|---|
| Docs | apps/docs-site | [Pages](pages.md) |
| Scripts | apps/missing | [Tasks](tasks.md) |

| Area | Description | Read |
|---|---|---|
| Scripts | run `tests` | [Build](build.md) |

- Docs: `apps/docs-site`, see [Site](site.md)
- Scripts: run `tests` before reading [Release](release.md)
",
        ),
        ("docs/site.md", "Site."),
        ("site.md", "Site."),
        ("pages.md", "Pages."),
        ("tasks.md", "Tasks."),
        ("build.md", "Build."),
        ("release.md", "Release."),
        ("apps/docs-site/main", ""),
        ("scripts/build", ""),
        ("tests/main", ""),
    ]);
    let shown = repo.json(&[]);
    assert_eq!(shown["guides_left_out"], serde_json::json!([]), "{shown}");
    let guides = shown["proposals"].as_array().unwrap();
    assert_eq!(guides.len(), 6, "{shown}");
    for guide in guides {
        let expected = match guide["from"].as_str().unwrap() {
            "docs/site.md" | "site.md" | "pages.md" => "apps/docs-site/**",
            "build.md" | "release.md" | "tasks.md" => "scripts/**",
            other => panic!("unexpected document {other}"),
        };
        assert_eq!(guide["paths"][0], expected, "{shown}");
    }
}

#[test]
fn a_document_named_by_its_path_leaves_the_code_path_visible() {
    let repo = Repo::new();
    repo.track(&[
        (
            "AGENTS.md",
            "- [docs/web.md](docs/web.md): `apps/web`
- [`layout.md`](docs/layout.md) — `apps/web`
- See [`docs/build.md`](docs/build.md) for apps/web.

| Document | When |
|---|---|
| [`docs/forms.md`](docs/forms.md) | `apps/web` |
| [docs/icons.md](docs/icons.md) | apps/web |

| Code | Path |
|---|---|
| `apps/web` | `docs/size.md` |
",
        ),
        ("docs/web.md", "Web."),
        ("docs/layout.md", "Layout."),
        ("docs/build.md", "Build."),
        ("docs/forms.md", "Forms."),
        ("docs/icons.md", "Icons."),
        ("docs/size.md", "Size."),
        ("apps/web/main", ""),
    ]);
    let shown = repo.json(&["--all"]);
    assert_eq!(shown["guides_left_out"], serde_json::json!([]), "{shown}");
    let guides = shown["proposals"].as_array().unwrap();
    assert_eq!(guides.len(), 6, "{shown}");
    for guide in guides {
        assert_eq!(guide["paths"][0], "apps/web/**", "{shown}");
    }
}

#[test]
fn descriptions_in_a_document_index_supply_no_area_names() {
    let repo = Repo::new();
    repo.track(&[
        (
            "README.md",
            "- [Testing](docs/testing.md) — unit, scripts, tests
- Updated the forms, tests, see [notes](notes.md)

| Document | Notes |
|---|---|
| [Layout](docs/layout.md) | Forms, tests, scripts |
| [Build](docs/build.md) | run `npm test` and/or `mobile` |
",
        ),
        ("docs/testing.md", "Testing."),
        ("notes.md", "Notes."),
        ("docs/layout.md", "Layout."),
        ("docs/build.md", "Build."),
        ("tests/main", ""),
        ("scripts/build", ""),
        ("apps/mobile/main", ""),
    ]);
    let shown = repo.json(&["--all"]);
    assert_eq!(shown["proposals"], serde_json::json!([]), "{shown}");
    assert_eq!(shown["guides_left_out"], serde_json::json!([]), "{shown}");
}

#[test]
fn area_cells_and_list_separators_keep_descriptions_out_of_guides() {
    let repo = Repo::new();
    repo.track(&[
        (
            "AGENTS.md",
            "| Area | Description | Read |
|---|---|---|
| `apps/web` | run `npm test` | [Layout](docs/layout.md) |
| `apps/web` | Forms, tests, scripts | [Layout](docs/layout.md) |
| `apps/web`, Scripts | run `tests` | [Build](docs/build.md) |
| `apps/gone` | run `tests` | [Build](docs/build.md) |
| [Gone](apps/gone/) | run `tests` | [Build](docs/build.md) |

| Description | Read | Path |
|---|---|---|
| Forms, tests, scripts | [Forms](docs/forms.md) | [Web](apps/web/) |

| Component | Notes | Document |
|---|---|---|
| [Web](apps/web) | Forms, tests, scripts | [Forms](docs/forms.md) |

- `apps/web`: run `npm test` as in [testing](docs/testing.md)
- `apps/gone` — [Layout](docs/layout.md)
- [Release](docs/release.md) — `apps/web`
",
        ),
        ("docs/layout.md", "Align labels."),
        ("docs/build.md", "Build before releasing."),
        ("docs/testing.md", "Run the suite."),
        ("docs/forms.md", "Form inputs."),
        ("docs/release.md", "Make a release."),
        ("apps/web/main", ""),
        ("scripts/build", ""),
        ("tests/main", ""),
    ]);
    let shown = repo.json(&["--all"]);
    let guides = shown["proposals"].as_array().unwrap();
    assert_eq!(guides.len(), 6, "{shown}");
    for (from, path) in [
        ("docs/layout.md", "apps/web/**"),
        ("docs/build.md", "apps/web/**"),
        ("docs/build.md", "scripts/**"),
        ("docs/testing.md", "apps/web/**"),
        ("docs/forms.md", "apps/web/**"),
        ("docs/release.md", "apps/web/**"),
    ] {
        assert!(
            guides
                .iter()
                .any(|guide| guide["from"] == from && guide["paths"][0] == path),
            "{shown}"
        );
    }
    let missing = shown["guides_left_out"].as_array().unwrap();
    assert_eq!(missing.len(), 3, "{shown}");
    assert_eq!(missing[0]["why"], "apps/gone needs a path from a person");
    assert_eq!(missing[1]["document"], "apps/gone/");
    assert_eq!(missing[1]["why"], "no such tracked folder");
    assert_eq!(missing[2]["why"], "apps/gone needs a path from a person");
}

#[test]
fn a_document_link_can_name_a_tracked_folder_in_its_label() {
    let repo = Repo::new();
    repo.track(&[
        ("AGENTS.md", "- [`apps/web`](docs/code.md)\n- [apps/web](docs/path.md)\n- [`tests`](docs/testing.md)\n\n| Area | Description |\n|---|---|\n| [`apps/web`](docs/layout.md) | Layout rules for `tests` |\n"),
        ("docs/code.md", "Code."),
        ("docs/path.md", "Paths."),
        ("docs/testing.md", "Testing."),
        ("docs/layout.md", "Layout."),
        ("apps/web/main", ""),
        ("tests/main", ""),
    ]);
    let shown = repo.json(&[]);
    assert_eq!(shown["guides_left_out"], serde_json::json!([]), "{shown}");
    let guides = shown["proposals"].as_array().unwrap();
    assert_eq!(guides.len(), 4, "{shown}");
    for guide in guides {
        let folder = if guide["from"] == "docs/testing.md" {
            "tests/**"
        } else {
            "apps/web/**"
        };
        assert_eq!(guide["paths"][0], folder, "{shown}");
    }
}

#[test]
fn a_generated_document_can_be_linked_without_scanning_it_for_areas() {
    let repo = Repo::new();
    std::os::unix::fs::symlink("docs/api.md", repo.root.join("alias.md")).unwrap();
    repo.track(&[
        (".gitattributes", "docs/api.md linguist-generated\n"),
        (
            "AGENTS.md",
            "| Area | Read |\n|---|---|\n| `apps/web` | [API](docs/api.md) |",
        ),
        (
            "docs/api.md",
            "See `tests`.\n\n- `apps/web`: [Missing](gone.md)",
        ),
        ("apps/web/main", ""),
        ("tests/main", ""),
    ]);
    let shown = repo.json(&[]);
    assert_eq!(shown["guides_left_out"], serde_json::json!([]), "{shown}");
    assert_eq!(shown["proposals"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["proposals"][0]["from"], "docs/api.md");
    assert_eq!(shown["proposals"][0]["paths"][0], "apps/web/**");
}

#[test]
fn a_source_file_link_is_no_document_for_a_guide() {
    let repo = Repo::new();
    repo.track(&[
        (
            "README.md",
            "- `apps/web`: starts in [main](apps/web/main.ts)",
        ),
        ("apps/web/main.ts", "run();"),
        ("other", ""),
    ]);
    let shown = repo.json(&[]);
    assert_eq!(shown["proposals"], serde_json::json!([]));
    assert_eq!(shown["guides_left_out"], serde_json::json!([]));
}

#[test]
fn editing_a_cue_or_grouping_areas_does_not_offer_the_document_twice() {
    let repo = Repo::new();
    repo.track(&[
        ("AGENTS.md", "- `apps/web`: [Layout](docs/layout.md)"),
        ("apps/web/main", ""),
        ("docs/layout.md", "# Forms\n\nLabel inputs."),
    ]);
    let wrote = repo.json(&["--accept", "1"]);
    let path = repo
        .root
        .join(wrote["accepted"][0]["destination"].as_str().unwrap());
    let guide = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        guide.replace(
            "When changing files under apps/web.",
            "When changing a form.",
        ),
    )
    .unwrap();
    assert_eq!(repo.json(&[])["proposals"], serde_json::json!([]));
    for area in ["", "[[areas]]\n"] {
        std::fs::write(&path, format!("+++\ncue = 'Forms'\nbefore = true\n{area}from = 'docs/layout.md'\npaths = ['other/**', 'apps/web/**']\n+++\n")).unwrap();
        assert_eq!(repo.json(&[])["in_the_file"], 1, "{area}");
    }
    repo.write("AGENTS.md", "- `apps/web`: [Forms](docs/layout.md#forms)");
    assert_eq!(
        repo.json(&[])["proposals"][0]["from"],
        "docs/layout.md#forms"
    );
}

#[test]
fn a_link_to_a_guide_counts_once_when_covered_and_ordinary_documents_in_guides_still_work() {
    let repo = Repo::new();
    repo.track(&[
        (
            "AGENTS.md",
            "| Area | Read |
|---|---|
| `apps/web` | [Web](guides/web.md) |
| `apps/web` | [Again](guides/web.md) |
| `apps/mobile` | [Web](guides/web.md) |
| `apps/web` | [Layout](docs/guides/layout.md) |
",
        ),
        ("apps/web/main", ""),
        ("apps/mobile/main", ""),
        (
            "guides/web.md",
            "+++\ncue = 'Web'\npaths = ['apps/web/**']\n+++\nAlign labels.",
        ),
        (
            "docs/guides/layout.md",
            "+++\ntitle = 'Layout'\n+++\nUse columns.",
        ),
    ]);
    let shown = repo.json(&[]);
    assert_eq!(shown["in_the_file"], 1, "{shown}");
    assert_eq!(shown["proposals"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["proposals"][0]["from"], "docs/guides/layout.md");
    assert_eq!(shown["proposals"][0]["paths"][0], "apps/web/**");
    let missing = shown["guides_left_out"].as_array().unwrap();
    assert_eq!(missing.len(), 1, "{shown}");
    assert_eq!(missing[0]["document"], "guides/web.md");
    assert!(
        missing[0]["why"].as_str().unwrap().contains("apps/mobile"),
        "{shown}"
    );
}

#[test]
fn a_linked_guide_must_cover_every_tracked_file_from_its_own_folder() {
    let repo = Repo::new();
    repo.track(&[
        ("pkg/AGENTS.md", "- `src/web`: [Web](guides/web.md#forms)"),
        ("pkg/src/web/main", ""),
        ("pkg/src/web/forms/input", ""),
        (
            "pkg/guides/web.md",
            "+++\ncue = 'Web'\npaths = ['src/*/*']\n+++\n# Forms\n\nAlign labels.",
        ),
    ]);
    let partial = repo.json(&[]);
    assert_eq!(partial["in_the_file"], 0, "{partial}");
    assert_eq!(partial["proposals"], serde_json::json!([]), "{partial}");
    assert_eq!(
        partial["guides_left_out"][0]["document"],
        "pkg/guides/web.md"
    );

    repo.write(
        "pkg/guides/web.md",
        "+++\ncue = 'Web'\npaths = ['src/**']\n+++\n# Forms\n\nAlign labels.",
    );
    let covered = repo.json(&[]);
    assert_eq!(covered["in_the_file"], 1, "{covered}");
    assert_eq!(covered["proposals"], serde_json::json!([]), "{covered}");
    assert_eq!(
        covered["guides_left_out"],
        serde_json::json!([]),
        "{covered}"
    );
}

#[test]
fn a_leading_slash_resolves_areas_and_links_from_the_top_even_with_local_matches() {
    let repo = Repo::new();
    repo.track(&[
        (
            "nested/AGENTS.md",
            "| Area | Read |\n|---|---|\n| `/apps/web` | [Layout](/docs/layout.md#forms) |",
        ),
        ("nested/apps/web/main", ""),
        ("nested/docs/layout.md", "# Forms\n\nLocal."),
        ("apps/web/main", ""),
        ("docs/layout.md", "# Forms\n\nTop."),
    ]);
    let shown = repo.json(&[]);
    assert_eq!(shown["guides_left_out"], serde_json::json!([]), "{shown}");
    assert_eq!(shown["proposals"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["proposals"][0]["from"], "docs/layout.md#forms");
    assert_eq!(shown["proposals"][0]["paths"][0], "apps/web/**");

    repo.write(
        "nested/AGENTS.md",
        "- /apps/web: [Escape](/../docs/layout.md)\n- /apps/web: [External](//docs/layout.md)",
    );
    let outside = repo.json(&[]);
    assert_eq!(outside["proposals"], serde_json::json!([]), "{outside}");
    assert_eq!(
        outside["guides_left_out"][0]["document"], "/../docs/layout.md",
        "{outside}"
    );
}

#[test]
fn paths_in_rows_and_first_paragraphs_start_beside_the_document() {
    let repo = Repo::new();
    repo.track(&[
        (
            "packages/a/AGENTS.md",
            "| Area | Read |\n|---|---|\n| `src/api` | [API](docs/api.md) |",
        ),
        ("packages/a/docs/api.md", "Use JSON."),
        ("packages/a/README.md", "The code is in `src`."),
        ("packages/a/src/api/main", ""),
        ("src/api/main", ""),
    ]);
    let shown = repo.json(&[]);
    assert_eq!(
        shown["proposals"][0]["paths"][0], "packages/a/src/api/**",
        "{shown}"
    );
    assert_eq!(
        shown["proposals"][1]["paths"][0], "packages/a/src/**",
        "{shown}"
    );
    repo.track(&[(
        "packages/a/guides/api.md",
        "+++\ncue = 'API'\npaths = ['src/api/**']\nfrom = 'docs/api.md'\n+++\n",
    )]);
    let later = repo.json(&[]);
    assert_eq!(later["in_the_file"], 1);
    assert_eq!(later["proposals"][0]["from"], "packages/a/README.md");
}

#[test]
fn setup_reads_only_our_documents_even_when_one_file_in_a_folder_is_vendored() {
    let repo = Repo::new();
    repo.track(&[
        (
            ".gitattributes",
            "docs/vendor.md linguist-vendored\ndocs/index.md linguist-generated\n",
        ),
        ("docs/vendor.md", "See `src`.\n\n- `src`: [Gone](gone.md)"),
        ("docs/index.md", "See `src`."),
        ("node_modules/other/README.md", "See `src`."),
        ("docs/ours.md", "See `src`."),
        ("src/main", ""),
    ]);
    let shown = repo.json(&[]);
    assert_eq!(shown["proposals"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["proposals"][0]["from"], "docs/ours.md");
    assert_eq!(shown["guides_left_out"], serde_json::json!([]));
}

#[test]
fn a_folder_link_is_exact_even_when_its_name_alone_is_ambiguous() {
    let repo = Repo::new();
    repo.track(&[
        ("AGENTS.md", "| Area | Read |\n|---|---|\n| [web](web/) | [Rules](docs/web.md) |\n| Web | [Rules](docs/web.md) |"),
        ("docs/web.md", "Align labels."),
        ("web/main", ""),
        ("apps/web/main", ""),
    ]);
    let shown = repo.json(&[]);
    assert_eq!(shown["proposals"][0]["paths"][0], "web/**", "{shown}");
    assert_eq!(shown["guides_left_out"].as_array().unwrap().len(), 1);
}

#[test]
fn guides_and_missing_documents_past_six_are_counted_until_all_is_given() {
    let repo = Repo::new();
    let mut table = String::from("| Area | Read |\n|---|---|\n");
    for n in 1..=8 {
        table.push_str(&format!(
            "| src | [Read]({n}.md) |\n| src | [Missing](gone-{n}.md) |\n"
        ));
        repo.write(&format!("{n}.md"), "Keep it small.");
    }
    repo.track(&[("AGENTS.md", &table), ("src/a", "")]);
    let shown = repo.json(&[]);
    assert_eq!(shown["proposals"].as_array().unwrap().len(), 6);
    assert_eq!(shown["guides_left_out"].as_array().unwrap().len(), 6);
    assert_eq!(shown["guides_not_shown"], 2);
    assert_eq!(shown["guides_left_out_not_shown"], 2);
    let said = repo.says(&[]);
    assert!(
        said.contains("2 more guides and 2 more guides left out. --all shows them."),
        "{said}"
    );
    let all = repo.json(&["--all"]);
    assert_eq!(all["proposals"].as_array().unwrap().len(), 8);
    assert_eq!(all["guides_left_out"].as_array().unwrap().len(), 8);
    repo.says(&["--accept", "none"]);
    assert_eq!(repo.json(&[])["proposals"].as_array().unwrap().len(), 2);
}

const RENDER: &str = "#!/bin/sh\nset -e\necho rendered > marker\n";
const PUBLISHES: &str = "#!/bin/sh\necho published > marker\nnpm publish\n";
const COMPARE: &str =
    "def main():\n    open('marker', 'w')\n\nif __name__ == \"__main__\":\n    main()\n";

impl Repo {
    fn track_programs(&self, files: &[(&str, &str)]) {
        for (file, text) in files {
            let path = self.root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            os::write_program(&path, text).unwrap();
        }
        self.track(&[]);
    }

    fn to_inspect(&self, args: &[&str]) -> Vec<String> {
        let said = self.json(args);
        let scripts = said["scripts_to_inspect"].as_array().unwrap().iter();
        scripts
            .map(|script| script["file"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn scripts_no_recipe_runs_are_named_with_their_evidence_and_never_run_or_proposed() {
    let repo = Repo::new();
    repo.track_programs(&[
        ("tools/render-preview", RENDER),
        ("scripts/check-release", PUBLISHES),
    ]);
    repo.track(&[("scripts/compare.py", COMPARE)]);
    let said = repo.says(&[]);
    for expected in [
        "\nscripts/check-release: executable, starts with #!/bin/sh\n",
        "\ntools/render-preview: executable, starts with #!/bin/sh\n",
        "\nscripts/compare.py: entry point on line 4: if __name__ == \"__main__\":",
    ] {
        assert!(said.contains(expected), "{expected}\nis not in\n{said}");
    }
    let json = repo.json(&["--all"]);
    assert_eq!(
        json["scripts_to_inspect"],
        serde_json::json!([
            {
                "file": "scripts/check-release",
                "executable": true,
                "shebang": "#!/bin/sh",
                "entry_point": null,
            },
            {
                "file": "tools/render-preview",
                "executable": true,
                "shebang": "#!/bin/sh",
                "entry_point": null,
            },
            {
                "file": "scripts/compare.py",
                "executable": false,
                "shebang": null,
                "entry_point": { "line": 4, "text": "if __name__ == \"__main__\":" },
            },
        ])
    );
    assert_eq!(repo.proposed(), []);
    assert_eq!(json["left_out"], serde_json::json!([]));

    repo.track(&[("package.json", &package(&FOUR))]);
    assert_eq!(repo.proposed().len(), 3);
    let wrote = repo.says(&["--accept", "1"]);
    let file = repo.file().unwrap();
    for name in ["render-preview", "check-release", "compare"] {
        assert!(!wrote.contains(name) && !file.contains(name), "{name}");
    }
    assert_eq!(repo.to_inspect(&[]).len(), 3);
    assert!(!repo.root.join("marker").exists(), "a script was run");
}

#[test]
fn scripts_to_inspect_past_the_sixth_are_counted_until_all_is_given() {
    let repo = Repo::new();
    let names: Vec<String> = (1..=8).map(|nth| format!("tools/render-{nth}")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), RENDER)).collect();
    repo.track_programs(&files);
    assert_eq!(repo.to_inspect(&[]), names[..6]);
    assert_eq!(repo.json(&[])["scripts_to_inspect_not_shown"], 2);
    let said = repo.says(&[]);
    assert!(
        said.contains("Not shown: 2 more scripts to inspect. --all shows them."),
        "{said}"
    );
    assert_eq!(repo.to_inspect(&["--all"]), names);
    assert_eq!(repo.json(&["--all"])["scripts_to_inspect_not_shown"], 0);
}

#[test]
fn a_script_the_harness_runs_or_wf_wrote_is_not_one_to_inspect() {
    let repo = Repo::new();
    repo.track_programs(&[
        ("tools/render-preview", RENDER),
        ("tools/seed", RENDER),
        ("tools/left", RENDER),
        (
            "nested/wf.sh",
            "#!/bin/sh\n# wf's launcher for this repository, written by wf write-launcher\n",
        ),
        (
            "harness/mcp.sh",
            "#!/bin/sh\n# a wf factory's MCP launcher, written by its mcp --install: f\n",
        ),
    ]);
    repo.write(
        "wf.toml",
        "format = 1\n[job.render]\ncommand = \"cd tools && ./render-preview\"\ntime = \"1m\"\n[tool.seed]\ndescription = \"Seeds the data\"\ncommand = [\"sh\", \"tools/seed\"]\n",
    );
    assert_eq!(repo.to_inspect(&[]), ["tools/left"]);
}
