use std::path::{Path, PathBuf};
use std::time::Duration;

use lane::{Gh, WordsFrom};

use super::Harness;

pub struct FakeGh {
    pub branch: String,
    pub state: PathBuf,
    pub origin: PathBuf,
    pub program: PathBuf,
    pub patience: Duration,
    pub words_from: WordsFrom,
}

pub fn fork_opens_from(gh_state: &Path, branch: &str, body: &str, checks: &str) -> u64 {
    let opened = gh_state.join("pr");
    let number = std::fs::read_dir(&opened).unwrap().count() as u64 + 1;
    let head = "f".repeat(40);
    let at = opened.join(number.to_string());
    std::fs::create_dir_all(&at).unwrap();
    for (file, text) in [
        ("branch", branch),
        ("state", "OPEN"),
        ("merge_commit", ""),
        ("title", "from a fork"),
        ("body", body),
        ("fork", &head),
        (&format!("checks.{head}"), checks),
    ] {
        std::fs::write(at.join(file), text).unwrap();
    }
    number
}

impl FakeGh {
    pub fn new(harness: &Harness) -> FakeGh {
        let state = harness.dir.path().join("gh");
        std::fs::create_dir_all(state.join("pr")).unwrap();
        std::fs::write(state.join("calls"), "").unwrap();
        let program = harness.dir.path().join("fake-gh");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lane/tests/support/gh.sh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\nFAKE_GH_STATE='{}' FAKE_GH_ORIGIN='{}' exec bash '{}' \"$@\"\n",
                state.display(),
                harness.origin.display(),
                script.display()
            ),
        )
        .unwrap();
        FakeGh {
            branch: harness.store_branch(1),
            state,
            origin: harness.origin.clone(),
            program,
            patience: Duration::from_secs(30),
            words_from: WordsFrom::Everyone,
        }
    }

    pub fn gh(&self) -> Gh {
        Gh {
            program: self.program.clone(),
            backoff: lane::Backoff {
                file: Some(self.state.join("github.json")),
                first_wait: Duration::from_millis(20),
                longest_wait: Duration::from_millis(40),
                patience: self.patience,
                spread: Duration::ZERO,
            },
            words_from: self.words_from,
            ..Gh::default()
        }
    }

    pub fn written(&self, id: &str, by: &str) {
        let at = self.state.join("written");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join(id), by).unwrap();
    }

    pub fn hook_before(&self, command: &str, script: &str) {
        let hook = self.state.join(format!("before-{command}"));
        os::write_program(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
    }

    pub fn ran_hook_before(&self, command: &str) -> bool {
        self.state.join(format!("before-{command}.ran")).exists()
    }

    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.state.join("calls"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    pub fn called(&self, start: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.starts_with(start))
            .count()
    }

    pub fn pull_requests(&self) -> usize {
        std::fs::read_dir(self.state.join("pr")).unwrap().count()
    }

    pub fn pr(&self, number: u32) -> PathBuf {
        self.state.join("pr").join(number.to_string())
    }

    pub fn head(&self) -> String {
        super::git(
            &self.origin,
            &["rev-parse", &format!("refs/heads/{}", self.branch)],
        )
    }

    pub fn run(&self, args: &[&str]) {
        let ran = std::process::Command::new(&self.program)
            .args(args)
            .output()
            .unwrap();
        assert!(ran.status.success(), "gh {args:?}: {ran:?}");
    }

    pub fn owner_merges(&self, number: u32, method: &str) {
        self.run(&["pr", "merge", &number.to_string(), method]);
    }

    pub fn checks_on_head(&self, number: u32, checks: &str) {
        std::fs::write(
            self.pr(number).join(format!("checks.{}", self.head())),
            checks,
        )
        .unwrap();
    }

    pub fn merge_commit(&self, number: u32) -> String {
        std::fs::read_to_string(self.pr(number).join("merge_commit"))
            .unwrap()
            .trim()
            .to_owned()
    }

    pub fn notices_pushed_merges(&self) {
        std::fs::write(self.state.join("notices-pushed-merges"), "").unwrap();
    }

    pub fn has_not_noticed_pushed_merges(&self) {
        let _ = std::fs::remove_file(self.state.join("notices-pushed-merges"));
    }

    pub fn state_of(&self, number: u32) -> String {
        self.run(&["api", "rate_limit"]);
        std::fs::read_to_string(self.pr(number).join("state"))
            .unwrap()
            .trim()
            .to_owned()
    }

    pub fn status(&self, head: &str, context: &str, state: &str) {
        self.run(&[
            "api",
            &format!("repos/{{owner}}/{{repo}}/statuses/{head}"),
            "-f",
            &format!("state={state}"),
            "-f",
            &format!("context={context}"),
        ]);
    }
}
