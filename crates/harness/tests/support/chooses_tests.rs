use std::process::Command;

use serde_json::{Value, json};

use super::github::GitHub;
use super::{EDITED, logged, succeeds};

pub const CLASHES_WITH_HELLO: &str = "clashes.txt";
pub const DOES_NOT_COMPILE: &str = "error[E0063]: missing field in initializer";
pub const LEFT_OUT: &str = "failed test: tests/loud.rs: shouts";

pub struct Factory {
    pub github: GitHub,
}

impl Factory {
    pub fn whose_sessions(edit: &str) -> Factory {
        Factory::whose_tests_and_sessions(r#"*"--test quiet") exit 0 ;;"#, edit)
    }

    pub fn whose_tests_and_sessions(tests: &str, edit: &str) -> Factory {
        let github = GitHub::with_a_ready_issue();
        let world = &github.world;
        let target = |name: &str| json!({"kind": ["test"], "name": name, "test": true, "src_path": format!("/w/tests/{name}.rs")});
        let metadata = json!({
            "workspace_root": "/w",
            "packages": [{
                "name": "greets",
                "manifest_path": "/w/Cargo.toml",
                "targets": [target("quiet"), target("loud"), target("new")],
            }, {
                "name": "toy",
                "manifest_path": "/w/examples/toy/Cargo.toml",
                "targets": [target("readme"), target("up")],
            }, {
                "name": "tool-factory",
                "manifest_path": "/w/examples/tool-factory/Cargo.toml",
                "targets": [target("take"), target("owner")],
            }, {
                "name": "wfactory",
                "manifest_path": "/w/crates/harness/Cargo.toml",
                "targets": [target("follow_ups")],
            }, {
                "name": "test-factory",
                "manifest_path": "/w/crates/test-factory/Cargo.toml",
                "targets": [target("own_runner")],
            }],
        });
        std::fs::write(world.at("metadata"), metadata.to_string()).unwrap();
        world.gate_first(&format!(
            r#"if [ "$1" = metadata ]; then exec cat '{metadata}'; fi
echo "cargo $*" >> '{calls}'
case "$*" in
  *quick)
    if [ -f {CLASHES_WITH_HELLO} ] && grep -qs hello {EDITED}; then
      echo '{DOES_NOT_COMPILE}'
      exit 1
    fi
    exit 0 ;;
  {tests}
esac
if [ -f {EDITED} ] && ! grep -q HELLO {EDITED}; then
  echo '{LEFT_OUT}'
  exit 1
fi
exit 0"#,
            metadata = world.at("metadata").display(),
            calls = world.at("calls").display(),
        ));
        world.workers_edit_by(&format!(
            r#"wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
runs_check() {{
  echo '{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"run_check","arguments":{{"check":"'"$1"'"}}}}}}' | "$wf" mcp
}}
chooses() {{
  echo '{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"choose_tests","arguments":'"$1"'}}}}' | "$wf" mcp
}}
{edit}"#
        ));
        Factory { github }
    }

    pub fn runs(&self, args: &[&str]) -> Command {
        let mut command = self.github.runs(args);
        command.env("WFACTORY_CHOSEN_TESTS", "all");
        command
    }

    pub fn xtask_takes_several_targets(&self) {
        let reads_them = ("xtask/src/test_run/targets.rs", "");
        self.github.lands_on_main(&[reads_them]);
    }

    pub fn works(&self) {
        succeeds(self.runs(&["lane", "--name", "t", "--once"]));
    }

    pub fn merge_check(&self) {
        succeeds(self.runs(&["stack-lander", "--once"]));
        succeeds(self.runs(&["schedule", "run", "probes"]));
    }

    pub fn checks(&self) -> Vec<String> {
        self.github
            .world
            .cargo_calls()
            .into_iter()
            .filter(|call| call.contains("xtask"))
            .collect()
    }

    pub fn prompts_of(&self, wanted: &str) -> Vec<String> {
        let prompts = self.github.world.prompts();
        prompts
            .into_iter()
            .filter(|(role, _)| role == wanted)
            .map(|(_, prompt)| prompt)
            .collect()
    }

    pub fn logged(&self, name: &str) -> Vec<Value> {
        logged(&self.github.world.at("state"), name)
    }
}
