use std::process::Command;

use serde_json::{Value, json};

use super::{EDITED, World, answers, git, issue, succeeds};

const REPO: &str = "o/r";
const READY: &str = "wf-ready";
const OWNER: &str = r#"{"login":"keeper","__typename":"User"}"#;
const GH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../lane/tests/support/gh.sh");

pub struct GitHub {
    pub world: World,
}

impl GitHub {
    pub fn with_a_ready_issue() -> GitHub {
        Self::with_issue(issue())
    }

    pub fn with_issue(asked: Value) -> GitHub {
        let github = GitHub {
            world: World::new(),
        };
        github.remembers_a_small_stack_gate();
        github.sees_no_other_factorys_jobs();
        github.answers_ssh();
        github.answers_gh(asked);
        github.world.installs("claude", &github.world.worker());
        github
    }

    fn remembers_a_small_stack_gate(&self) {
        let world = &self.world;
        world.installs("cargo", "exit 0");
        succeeds(world.usual(&["job", "start", "--", "cargo", "--locked", "xtask", "check"]));
        succeeds(world.usual(&["job", "wait", "1"]));
        let job = answers(world.usual(&["--json", "job", "show", "1"]));
        assert!(
            job.to_string().contains(r#""memory_peak":"#),
            "with no peak on record the stack gate waits for the 8 GiB it declares: {job:#}"
        );
        world.installs("cargo", &world.gate());
    }

    fn sees_no_other_factorys_jobs(&self) {
        let world = &self.world;
        let systemctl = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("systemctl"))
            .find(|program| program.is_file())
            .expect("systemctl is on the PATH");
        world.installs(
            "systemctl",
            &format!(
                "for asked; do :; done\nif [ \"$asked\" = 'wf-*.service' ]; then exit 0; fi\nexec '{}' \"$@\"",
                systemctl.display()
            ),
        );
        std::fs::create_dir_all(world.at("config/wf")).unwrap();
        std::fs::write(world.at("config/wf/machine.toml"), "memory_reserve = 0\n").unwrap();
    }

    fn answers_ssh(&self) {
        let world = &self.world;
        let origin = world.at("origin.git");
        world.installs(
            "ssh",
            &format!(
                r#"for asked; do :; done
case "$asked" in
  "git-upload-pack '{REPO}.git'" | "git-receive-pack '{REPO}.git'") exec "${{asked%% *}}" '{}' ;;
esac
echo "the stand-in ssh reaches no host: $*" >&2
exit 1"#,
                origin.display()
            ),
        );
        let ssh = world.at("bin").join("ssh");
        let repo = world.repo();
        git(
            &repo,
            &["config", "core.sshCommand", &ssh.display().to_string()],
        );
        git(
            &repo,
            &[
                "remote",
                "set-url",
                "origin",
                &format!("git@github.com:{REPO}.git"),
            ],
        );
        os::write_program(
            origin.join("hooks/post-receive"),
            format!(
                "#!/bin/sh\nset -eu\nwhile read -r old new ref; do\n{}\ndone\n",
                world.records("push $ref")
            ),
        )
        .unwrap();
    }

    fn answers_gh(&self, mut asked: Value) {
        let world = &self.world;
        let state = world.at("gh");
        std::fs::create_dir_all(state.join("pr")).unwrap();
        world.installs(
            "gh",
            &format!(
                "{}\nFAKE_GH_STATE='{}' FAKE_GH_ORIGIN='{}' exec bash '{GH}' \"$@\"",
                world.records("gh $*"),
                state.display(),
                world.at("origin.git").display(),
            ),
        );
        let owner: Value = serde_json::from_str(OWNER).unwrap();
        asked["id"] = json!("I_wf_42");
        asked["labels"] = json!([{"name": READY}]);
        let mut record = asked.clone();
        record["labels"] = json!({"nodes": asked["labels"]});
        record["author"] = owner.clone();
        record["editor"] = Value::Null;
        record["lastEditedAt"] = Value::Null;
        let graph = json!({"data": {"viewer": owner, "repository": {"i42": record}}}).to_string();
        for (file, text) in [
            ("viewer", OWNER),
            ("issues", &json!([asked]).to_string()),
            ("issue_text", &asked.to_string()),
            ("listing", &graph),
            ("fresh", &graph),
            ("notices-pushed-merges", ""),
        ] {
            std::fs::write(state.join(file), text).unwrap();
        }
    }

    pub fn runs(&self, args: &[&str]) -> Command {
        let mut command = self.world.usual(args);
        command
            .env("XDG_CONFIG_HOME", self.world.at("config"))
            .env_remove("GIT_SSH_COMMAND")
            .env_remove("GIT_SSH");
        command
    }

    pub fn works_the_issue(&self) {
        succeeds(self.runs(&["lane", "--name", "t", "--once"]));
    }

    pub fn lands_what_is_finished(&self) {
        succeeds(self.runs(&["stack-lander", "--once"]));
        succeeds(self.runs(&["schedule", "run", "probes"]));
        succeeds(self.runs(&["lane", "--name", "t", "--until-empty"]));
    }

    pub fn unit(&self) -> Value {
        answers(self.runs(&["--json", "tracker", "show", "1"]))
    }

    pub fn pull_request_body(&self) -> String {
        std::fs::read_to_string(self.world.at("gh/pr/1/body")).unwrap()
    }

    pub fn tip_of_main(&self) -> String {
        git(&self.world.at("origin.git"), &["rev-parse", "main"])
    }

    pub fn greeting_on_main(&self) -> Option<String> {
        let shown = Command::new("git")
            .args(["show", &format!("main:{EDITED}")])
            .current_dir(self.world.at("origin.git"))
            .output()
            .unwrap();
        shown
            .status
            .success()
            .then(|| String::from_utf8(shown.stdout).unwrap())
    }

    pub fn steps(&self) -> Vec<&'static str> {
        self.world
            .calls()
            .iter()
            .filter_map(|call| step_of(call))
            .collect()
    }
}

fn step_of(call: &str) -> Option<&'static str> {
    let words: Vec<&str> = call.split_whitespace().collect();
    Some(match words[..] {
        ["session", "work"] => "work",
        ["session", "review"] => "review",
        ["cargo", "xtask", "check"] => "gate",
        ["cargo", "--locked", "xtask", "check"] => "stack gate",
        ["gh", "api", ..] if words.contains(&"context=wfactory/xtask") => "status",
        ["gh", "pr", "create", ..] if words.contains(&"--draft") => "claim",
        ["gh", "pr", "create" | "ready", ..] => "pull request",
        ["gh", "pr", "merge", ..] | ["push", "refs/heads/main"] => "merge",
        _ => return None,
    })
}
