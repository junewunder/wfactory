use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};
use test_services::MadeOnce;

use super::{EDITED, World, answers, git, issue, succeeds};

const REPO: &str = "o/r";
const READY: &str = "wf-ready";
const ISSUE: u64 = 42;
const ASKED_AT: &str = "2026-02-03T04:05:06Z";
const OWNER: &str = r#"{"login":"keeper","__typename":"User"}"#;

static SMALL_STACK_GATE: MadeOnce = MadeOnce::new();

pub struct GitHub {
    pub world: World,
}

impl GitHub {
    pub fn with_a_ready_issue() -> GitHub {
        Self::with_issue(issue())
    }

    pub fn with_a_ready_issue_on_real_systemd() -> GitHub {
        Self::with_issue_in(World::on_real_systemd(), issue())
    }

    pub fn with_issue(asked: Value) -> GitHub {
        Self::with_issue_in(World::new(), asked)
    }

    fn with_issue_in(world: World, asked: Value) -> GitHub {
        let github = GitHub { world };
        if github.world.stand_in.is_some() {
            SMALL_STACK_GATE
                .put_in(&github.world.at("state"), |state| {
                    let first = GitHub {
                        world: World::new(),
                    };
                    first.remembers_a_small_stack_gate();
                    first.world.leaves_its_journal_in(state);
                })
                .unwrap();
        } else {
            github.remembers_a_small_stack_gate();
        }
        github.answers_for(asked)
    }

    pub fn whose_stack_gate_never_runs(asked: Value) -> GitHub {
        let world = World::new();
        GitHub { world }.answers_for(asked)
    }

    fn answers_for(self, asked: Value) -> GitHub {
        let github = self;
        github.keeps_no_memory_back();
        github.answers_ssh();
        github.answers_gh(asked);
        github.world.installs("claude", &github.world.worker());
        github
    }

    fn remembers_a_small_stack_gate(&self) {
        let world = &self.world;
        world.installs("cargo", "exit 0");
        for verb in ["check", "quick"] {
            self.remembers_the_memory_of(&["cargo", "--locked", "xtask", verb]);
        }
        world.installs("cargo", &world.gate());
    }

    pub fn remembers_the_memory_of(&self, argv: &[&str]) {
        let world = &self.world;
        let start = [&["--json", "job", "start", "--"], argv].concat();
        let id = answers(world.usual(&start))["id"].to_string();
        let waited = world.usual(&["job", "wait", &id]).output().unwrap();
        let job = answers(world.usual(&["--json", "job", "show", &id]));
        assert!(
            job.to_string().contains(r#""memory_peak":"#),
            "with no peak on record the next {argv:?} waits for all the memory it declares: {waited:?}: {job:#}"
        );
    }

    pub fn main_holds_a_test(&self, name: &str, wants: &str) {
        let repo = self.world.repo();
        std::fs::create_dir_all(repo.join("tests")).unwrap();
        std::fs::write(
            repo.join(format!("tests/{name}.rs")),
            greeting_test(name, wants),
        )
        .unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "a test"]);
        git(&repo, &["push", "-q", "origin", "main"]);
        std::fs::remove_file(self.world.at("calls")).unwrap();
    }

    pub fn tests_answer_from_the_greeting(&self) {
        self.tests_run(&format!(
            r#"status=0
for file in tests/*.rs; do
  name=$(sed -n 's/^fn \(.*\)() .*/\1/p' "$file")
  wants=$(sed -n 's/.*contains("\(.*\)").*/\1/p' "$file")
  if [ -z "$wants" ] || grep -qs "$wants" {EDITED}; then
    echo "test $name ... ok"
  else
    echo "test $name ... FAILED"
    status=101
  fi
done
exit $status"#
        ));
    }

    pub fn tests_run(&self, script: &str) {
        let world = &self.world;
        world.gate_first(&format!(
            "if [ \"$1\" = test ]; then\n{}\n{script}\nfi",
            world.records("cargo $*")
        ));
        self.remembers_small_test_proofs();
    }

    fn remembers_small_test_proofs(&self) {
        let world = &self.world;
        let base = git(&world.repo(), &["rev-parse", "main"]);
        let tables_in = lane::gathered_dir(&self.work_tree()).display().to_string();
        for proof in ["new-tests", "base-tests"] {
            let proves = [env!("CARGO_BIN_EXE_wfactory"), "proof", proof];
            let on = ["--base", &base, "--table-in", &tables_in, "--"];
            let tests = ["cargo", "test", "--workspace", "--no-fail-fast"];
            self.remembers_the_memory_of(&[&proves[..], &on, &tests].concat());
        }
        world.once_a_review_finds_something(&format!(
            r#"reviewed=$(git rev-parse HEAD)
(
  unset WF_UNIT WF_ATTEMPT WF_EFFECT WF_PROMPT_FILE WF_SUBMIT
  cd '{repo}'
  started=$('{factory}' --json job start -- '{factory}' proof new-tests --base "$reviewed" --table-in '{tables_in}' -- cargo test --workspace --no-fail-fast)
  '{factory}' job wait "$(printf '%s' "$started" | tr -d ' \n' | sed 's/.*"id":\([0-9]*\).*/\1/')" || true
) >&2"#,
            repo = world.repo().display(),
            factory = env!("CARGO_BIN_EXE_wfactory"),
        ));
    }

    pub fn work_tree(&self) -> PathBuf {
        lane::work_tree(&self.world.at("state"), wf::UnitId(1), 1)
    }

    pub fn proofs_waited_for_the_little_they_use(&self) {
        let launched = super::logged(&self.world.at("state"), "job.launched");
        let mut sized = launched
            .iter()
            .filter(|job| job["argv"].as_str().unwrap().contains("--table-in"))
            .filter_map(|job| job["memory_basis"].as_str())
            .peekable();
        assert!(sized.peek().is_some(), "{launched:#?}");
        assert!(
            sized.all(|basis| basis.starts_with("earlier runs")),
            "Give remembers_small_test_proofs the arguments the harness gives a proof, or each one waits for all the memory it declares: {launched:#?}"
        );
    }

    fn keeps_no_memory_back(&self) {
        let world = &self.world;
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

    fn answers_gh(&self, asked: Value) {
        let world = &self.world;
        let state = world.at("gh");
        std::fs::create_dir_all(state.join("pr")).unwrap();
        let pieces = world.at("pieces");
        std::fs::create_dir_all(&pieces).unwrap();
        test_github::install_issue_api(&pieces.join("gh"), &pieces).unwrap();
        let fake = world.at("fake-gh");
        test_github::install(&fake, &state, &world.at("origin.git")).unwrap();
        world.installs(
            "gh",
            &format!(
                r#"{}
case "$*" in *" repos/{REPO}/issues"*)
  '{pieces}/gh' "$@"
  case "$*" in *POST*/blocked_by*)
    if [ -f '{pieces}/holds' ]; then
      touch '{pieces}/filed'
      holds='{pieces}/holds'
      {let_go}
    fi ;;
  esac
  exit 0 ;;
esac
exec '{fake}' "$@""#,
                world.records("gh $*"),
                fake = fake.display(),
                pieces = pieces.display(),
                let_go = test_services::wait_in_sh!(until r#"[ ! -f "$holds" ]"#, "the test to let the filing go on"),
            ),
        );
        std::fs::write(state.join("viewer"), OWNER).unwrap();
        std::fs::create_dir_all(state.join("accounts")).unwrap();
        std::fs::write(
            state.join("accounts/keeper"),
            r#"{"permission":"write","role_name":"write"}"#,
        )
        .unwrap();
        self.last_edited_by("keeper");
        std::fs::write(state.join("notices-pushed-merges"), "").unwrap();
        self.shows_the_issue(asked, &[READY]);
    }

    pub fn shows_the_issue(&self, mut asked: Value, labels: &[&str]) {
        let state = self.world.at("gh");
        let owner: Value = serde_json::from_str(OWNER).unwrap();
        let labels = labels.iter().map(|name| json!({ "name": name }));
        asked["id"] = json!("I_wf_42");
        asked["labels"].as_array_mut().unwrap().extend(labels);
        asked["author"] = owner.clone();
        let mut record = asked.clone();
        record["labels"] = json!({"nodes": asked["labels"]});
        record["editor"] = Value::Null;
        record["lastEditedAt"] = Value::Null;
        let mut listed = asked.clone();
        listed["createdAt"] = json!(ASKED_AT);
        let graph = json!({"data": {"viewer": owner, "repository": {"i42": record}}}).to_string();
        for (file, text) in [
            ("issues", &json!([listed]).to_string()),
            ("issue_text", &asked.to_string()),
            ("listing", &graph),
            ("fresh", &graph),
        ] {
            std::fs::write(state.join(file), text).unwrap();
        }
    }

    pub fn renders_the_issue(&self, html: &str) {
        let rendered = json!([{
            "id": 42,
            "node_id": "I_wf_42",
            "number": 42,
            "title": "Say hello",
            "body": "",
            "by": "keeper",
            "body_html": html,
        }]);
        std::fs::write(self.world.at("pieces/issues"), rendered.to_string()).unwrap();
    }

    pub fn runs(&self, args: &[&str]) -> Command {
        let mut command = self.world.usual(args);
        command
            .env("XDG_CONFIG_HOME", self.world.at("config"))
            .env_remove("GIT_SSH_COMMAND")
            .env_remove("GIT_SSH");
        command
    }

    pub fn last_edited_by(&self, login: &str) {
        let written = self.world.at("gh/written");
        std::fs::create_dir_all(&written).unwrap();
        let editor = json!({"login": login, "__typename": "User"});
        std::fs::write(
            written.join("I_42"),
            format!(r#""author":{OWNER},"editor":{editor},"lastEditedAt":"2026-02-03T04:05:06Z""#),
        )
        .unwrap();
    }

    pub fn shows_an_experiment_issue(&self, labels: &[&str]) {
        self.shows_the_issue(experiment_issue(), labels);
    }

    pub fn admits_experiments(&self) -> std::process::Output {
        self.runs(&["schedule", "run", "admit-experiments"])
            .env("WF_FRESH_ISSUES", "1")
            .output()
            .unwrap()
    }

    pub fn units(&self) -> Vec<Value> {
        let listed = answers(self.runs(&["--json", "tracker", "list"]));
        listed.as_array().unwrap().clone()
    }

    pub fn comments_on_the_issue(&self) -> Vec<String> {
        std::fs::read_to_string(self.world.at("gh/issue_comments-42"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn works_the_issue(&self) {
        succeeds(self.runs(&["lane", "--name", "t", "--once"]));
    }

    pub fn the_stack_lander_finds_nothing_to_land(&self) {
        succeeds(self.runs(&["stack-lander", "--once"]));
    }

    pub fn lands_what_is_finished(&self) {
        succeeds(self.runs(&["stack-lander", "--once"]));
        succeeds(self.runs(&["schedule", "run", "probes"]));
        succeeds(self.runs(&["lane", "--name", "t", "--until-empty"]));
    }

    pub fn sessions_ask_their_server(&self, messages: &[Value], then: &str) {
        let asks = self.asks_a_server(messages, "messages", "answers");
        self.world.workers_edit_by(&format!("{asks}\n{then}"));
    }

    pub fn reviews_ask_their_server(&self, messages: &[Value]) {
        let asks = self.asks_a_server(messages, "review-messages", "review-answers");
        self.world.reviews_first(&asks);
    }

    fn asks_a_server(&self, messages: &[Value], asked: &str, answered: &str) -> String {
        let world = &self.world;
        let lines: String = messages
            .iter()
            .map(|message| format!("{message}\n"))
            .collect();
        std::fs::write(world.at(asked), lines).unwrap();
        format!(
            r#"wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
"$wf" mcp < '{}' > '{}'"#,
            world.at(asked).display(),
            world.at(answered).display(),
        )
    }

    pub fn answers_of_their_server(&self) -> Vec<Value> {
        self.answers_in("answers")
    }

    pub fn answers_of_the_reviews_server(&self) -> Vec<Value> {
        self.answers_in("review-answers")
    }

    fn answers_in(&self, name: &str) -> Vec<Value> {
        std::fs::read_to_string(self.world.at(name))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn issues_filed_by_command(&self) -> Vec<Value> {
        let held = std::fs::read(self.world.at("gh/issues")).unwrap();
        let mut issues: Vec<Value> = serde_json::from_slice(&held).unwrap();
        issues.retain(|issue| issue["number"] != ISSUE);
        issues
    }

    pub fn writes_to_issues(&self) -> Vec<String> {
        self.world
            .gh_calls()
            .into_iter()
            .filter(|call| {
                call.starts_with("issue ")
                    && !call.starts_with("issue view ")
                    && !call.starts_with("issue list ")
                    || call.contains("POST repos/o/r/issues")
            })
            .collect()
    }

    pub fn pieces(&self, name: &str) -> Value {
        std::fs::read(self.world.at("pieces").join(name))
            .map(|held| serde_json::from_slice(&held).unwrap())
            .unwrap_or(Value::Null)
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

    pub fn another_change_lands(&self) {
        self.lands_on_main(&[("another.txt", "x")]);
    }

    pub fn lands_on_main(&self, files: &[(&str, &str)]) {
        let elsewhere = self.world.at("elsewhere");
        let origin = self.world.at("origin.git");
        if !elsewhere.exists() {
            let [from, to] = [&origin, &elsewhere].map(|path| path.to_str().unwrap());
            git(&self.world.at(""), &["clone", "-q", from, to]);
        }
        git(&elsewhere, &["pull", "-q", "--ff-only", "origin", "main"]);
        for (file, text) in files {
            let file = elsewhere.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        git(&elsewhere, &["add", "-A"]);
        git(&elsewhere, &["commit", "-q", "-m", "another change"]);
        let elsewhere = elsewhere.to_str().unwrap();
        git(&origin, &["fetch", "-q", elsewhere, "HEAD:main"]);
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

pub fn experiment_issue() -> Value {
    let mut asked = issue();
    asked["body"] = json!("Does the reminder help?\n\nExperiment: E-001");
    asked
}

pub fn greeting_test(name: &str, wants: &str) -> String {
    let asserts = match wants {
        "" => String::from("assert!(true);"),
        wants => format!("assert!(greeting().contains(\"{wants}\"));"),
    };
    format!("#[test]\nfn {name}() {{ {asserts} }}\n")
}

pub fn tools_in(listed: &Value) -> Vec<String> {
    listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

fn step_of(call: &str) -> Option<&'static str> {
    let words: Vec<&str> = call.split_whitespace().collect();
    Some(match words[..] {
        ["session", "work"] => "work",
        ["session", "review"] => "review",
        ["cargo", "xtask", "check"] => "gate",
        ["cargo", "--locked", "xtask", "check"] => "stack gate",
        ["cargo", "test", ..] => "tests",
        ["gh", "api", ..] if words.contains(&"context=wfactory/xtask") => "status",
        ["gh", "pr", "create", ..] if words.contains(&"--draft") => "claim",
        ["gh", "pr", "create" | "ready", ..] => "pull request",
        ["gh", "pr", "merge", ..] | ["push", "refs/heads/main"] => "merge",
        _ => return None,
    })
}

impl GitHub {
    pub fn asks_for_a_fresh_factory_token(&self) {
        let world = &self.world;
        let token = world.at("bin/get-token");
        let expired = world.at("expired");
        world.installs(
            "get-token",
            &format!(
                r#"
if test -f '{expired}'; then echo synthetic-factory-new; else echo synthetic-factory-old; fi
"#,
                expired = expired.display()
            ),
        );
        std::fs::write(
            world.at("config/wf/github.toml"),
            format!("[wfactory]\nfactory = [{token:?}]\nsession = [\"false\"]\n"),
        )
        .unwrap();
        let gh = world.at("before-token");
        std::fs::rename(world.at("bin/gh"), &gh).unwrap();
        world.installs(
            "gh",
            &format!(
                r#"
case "$*" in
  "issue comment "*|*"repos/o/r/statuses/"*)
    case "${{GH_TOKEN:-}}" in
      synthetic-factory-old)
        touch '{expired}'
        echo "gh: Bad credentials (HTTP 401) $GH_TOKEN" >&2
        exit 1 ;;
      synthetic-factory-new)
        echo "$1 $2" >> '{sent}'
        echo "$GH_TOKEN" >&2 ;;
      *) exit 4 ;;
    esac ;;
  "api graphql "*" --jq .data.repository.viewerPermission")
    test -n "${{GH_TOKEN:-}}" || exit 4 ;;
esac
exec '{gh}' "$@"
"#,
                expired = expired.display(),
                sent = world.at("sent").display(),
                gh = gh.display()
            ),
        );
    }

    pub fn sent_as_factory(&self, expected: &str) {
        assert_eq!(
            std::fs::read_to_string(self.world.at("sent"))
                .unwrap()
                .trim(),
            expected
        );
        fn check(dir: &std::path::Path) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    check(&entry.path());
                } else if kind.is_file() {
                    let contents = std::fs::read(entry.path()).unwrap();
                    assert!(
                        !String::from_utf8_lossy(&contents).contains("synthetic-factory-"),
                        "keep both job tokens out of {}",
                        entry.path().display()
                    );
                }
            }
        }
        check(&self.world.at("state"));
    }
}
