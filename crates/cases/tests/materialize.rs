#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use cases::{
    ASSIGNMENT_DIR, CASES_DIR, Candidate, Field, GIVEN_CHECKSUM_FILE, GIVEN_FILE, Given, REPO_DIR,
    Use, VALIDITY_FILE, check, materialize, materialize_from, pack, record, show,
};
use jiff::{SignedDuration, Timestamp};
use lane::{Ask, ClaudeCode, Cx, Repo, Run, Settings, Setup, VirtualClock, WorkerChoice};
use os::{End, How, Observed};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use store::Store;
use tracing_subscriber::layer::SubscriberExt;
use tracker::{Claim, NewUnit, Tracker};

const ID: &str = "greet-the-world";
const TITLE: &str = "Greet the world";
const KEY: &str = "issue:7";
const BODY: &str = "The unit's body is not what the worker was given.";
const GREETING: &str = "greeting.txt";
const ISSUE: &str = "{\"title\":\"Greet\",\r\n\"body\":\"h\u{e9}llo\\u0000\"}\t \n\n";
const ONE_BYTE_OFF: &str = "{\"title\":\"greet\",\r\n\"body\":\"h\u{e9}llo\\u0000\"}\t \n\n";
const RULES: &str = "no newline at the end";

const BUILD: &[u8] = b"the build under test";
const DEFAULT_MODEL: &str = "the-model-of-the-day";
const PROMPT: &str = "Greet the world.";
const FEEDBACK: &str = "The review asks for a louder greeting.";

fn ask(prompt: &str) -> Ask {
    Ask {
        prompt: prompt.to_owned(),
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
    }
}

fn unknown(field: &Field) -> &str {
    match field {
        Field::Unknown(why) => why,
        Field::Known(value) => panic!("the journal does not hold {value}"),
    }
}

fn known(field: &Field) -> &Value {
    match field {
        Field::Known(value) => value,
        Field::Unknown(why) => panic!("{why}"),
    }
}

fn ran(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = ran(dir, args);
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(dir: &Path, greeting: &str) -> String {
    std::fs::write(dir.join(GREETING), greeting).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", greeting]);
    git(dir, &["rev-parse", "HEAD"])
}

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

struct Fixture {
    dir: tempfile::TempDir,
    root: PathBuf,
    state_dir: PathBuf,
    earlier: String,
    base: String,
}

impl Fixture {
    fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("factory");
        let state_dir = root.join(".wf");
        git(dir.path(), &["init", "-q", "--bare", "origin.git"]);
        git(dir.path(), &["clone", "-q", "origin.git", "factory"]);
        std::fs::write(root.join(".git/info/exclude"), ".wf/\ncases/\n").unwrap();
        git(&root, &["checkout", "-q", "-B", "main"]);
        let earlier = commit(&root, "hi");
        let base = commit(&root, "hello");
        git(&root, &["push", "-q", "origin", "main"]);
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::create_dir_all(root.join(CASES_DIR)).unwrap();
        Fixture {
            dir,
            root,
            state_dir,
            earlier,
            base,
        }
    }

    fn store(&self) -> Store {
        Store::open(&self.state_dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap()
    }

    fn sql(&self, statement: &str) {
        self.store()
            .sql()
            .unwrap()
            .execute_batch(statement)
            .unwrap();
    }

    fn claims(&self, starts_from: Option<&str>) -> Claim {
        let mut store = self.store();
        let mut tracker = Tracker::new(&mut store);
        let new = NewUnit {
            title: TITLE,
            body: BODY,
            kind: "issue",
            needs: &[],
            starts_from,
            payload: None,
            labels: &[],
            priority: Default::default(),
        };
        tracker.ensure(KEY, &new, now()).unwrap();
        tracker
            .claim("lane", SignedDuration::from_mins(30), now())
            .unwrap()
            .unwrap()
    }

    fn works(&self, claim: &Claim, gathers: &[(&str, &str)]) {
        self.works_in_sessions(claim, gathers, &[]);
    }

    fn works_in_sessions(&self, claim: &Claim, gathers: &[(&str, &str)], asks: &[Ask]) {
        let (os, clock) = (os::Scripted::new(), VirtualClock::new(now()));
        os.on_start(|_| {
            vec![Observed::Ended(End {
                how: How::Exited { code: 0 },
                ended_at: None,
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
            })]
        });
        let worker = ClaudeCode::new(DEFAULT_MODEL);
        let mut store = self.store();
        let mut setup = Setup {
            store: &mut store,
            os: &os,
            clock: &clock,
            worker: &worker,
            named_workers: Default::default(),
            repo: Repo::new(&self.root),
            state_dir: self.state_dir.clone(),
            settings: Settings::new(
                "lane",
                Vec::new(),
                os::Build::of(BUILD),
                lane::Gh::on(lane::VirtualClock::new(now())),
            ),
            passed_env: BTreeMap::new(),
            prepare: None,
            watched: lane::Watched::default(),
            between_polls: None,
            kind: None,
            taken_by: None,
            scopes: None,
        };
        let mut cx = Cx::new(&mut setup, claim);
        let workspace = cx.workspace().unwrap();
        let mut read_first = Vec::new();
        for (name, content) in gathers {
            let gathered = cx
                .gather(&workspace, name, |_| Ok::<_, String>((*content).to_owned()))
                .unwrap();
            read_first.push(gathered);
        }
        for ask in asks {
            let ask = Ask {
                read_first: read_first.clone(),
                ..ask.clone()
            };
            cx.session(&workspace, &ask).unwrap();
        }
    }

    fn lands(&self) -> String {
        let landed = commit(&self.root, "hello, world");
        git(&self.root, &["tag", "landed"]);
        landed
    }

    fn describes(&self, attempt: u32, base: &str, landed: &str) {
        let text = format!(
            "title = \"{TITLE}\"\nunit = \"{KEY}\"\ngoal = \"{KEY}\"\nattempt = {attempt}\nbase = \"{base}\"\nlanded = \"{landed}\"\nsplit = \"development\"\n"
        );
        std::fs::write(self.root.join(CASES_DIR).join(format!("{ID}.toml")), text).unwrap();
    }

    fn given(&self) -> Given {
        materialize(&self.root, &self.state_dir, ID, Use::Development).unwrap();
        self.shows(Use::Development).unwrap()
    }

    fn shows(&self, purpose: Use) -> Result<Given, String> {
        show(&self.root, &self.state_dir, ID, purpose)
            .map(|shown| shown.given)
            .map_err(|error| format!("{error:#}"))
    }

    fn holds_out_the_case(&self) {
        let path = self.root.join(CASES_DIR).join(format!("{ID}.toml"));
        let text = std::fs::read_to_string(&path).unwrap();
        let held_out = text.replace("split = \"development\"", "split = \"held-out\"");
        assert_ne!(held_out, text);
        std::fs::write(path, held_out).unwrap();
    }

    fn openings_logged_by(&self, work: impl FnOnce()) -> Vec<Value> {
        let log = self.dir.path().join("log.db");
        let (layer, guard) =
            logdb::open(&log, String::from("fixture"), |error| panic!("{error}")).unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), work);
        drop(guard);
        logdb::Reader::open(&log, None)
            .unwrap()
            .events(&logdb::Filter {
                name: Some(String::from("case.opened")),
                limit: 100,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .map(|event| event.fields)
            .collect()
    }

    fn case(&self) -> PathBuf {
        self.state_dir.join(CASES_DIR).join(ID)
    }

    fn written_in_state(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.state_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.starts_with("state.db"))
            .collect();
        names.sort();
        names
    }

    fn refused(&self) -> String {
        let before = self.written_in_state();
        let error = materialize(&self.root, &self.state_dir, ID, Use::Development).unwrap_err();
        let said = format!("{error:#}");
        assert!(said.contains(&format!("{TITLE} ({ID})")), "{said}");
        assert_eq!(self.written_in_state(), before, "a refusal writes nothing");
        said
    }
}

struct Content {
    issue: &'static str,
    prompt: &'static str,
    base: &'static str,
    sealed: &'static str,
}

const CONTENT: Content = Content {
    issue: ISSUE,
    prompt: PROMPT,
    base: "good day",
    sealed: "good day, world",
};

impl Fixture {
    fn sealed(content: &Content) -> Fixture {
        let mut fixture = Fixture::new();
        fixture.base = commit(&fixture.root, content.base);
        git(&fixture.root, &["push", "-q", "origin", "main"]);
        fixture.works_in_sessions(
            &fixture.claims(None),
            &[("issue.json", content.issue), ("rules.md", RULES)],
            &[ask(content.prompt)],
        );
        let landed = commit(&fixture.root, content.sealed);
        fixture.describes(1, &fixture.base, &landed);
        let sealed_check = format!(
            "# kept\n[sealed_check]\ncommand = [\"true\"]\ntime_limit = \"1m\"\nfiles = [\"{GREETING}\"]\n"
        );
        fixture.rewrites_manifest(|text| text + &sealed_check);
        fixture
    }

    fn manifest(&self) -> String {
        std::fs::read_to_string(self.root.join(CASES_DIR).join(format!("{ID}.toml"))).unwrap()
    }

    fn rewrites_manifest(&self, rewrite: impl FnOnce(String) -> String) {
        let path = self.root.join(CASES_DIR).join(format!("{ID}.toml"));
        std::fs::write(path, rewrite(self.manifest())).unwrap();
    }

    fn records(&self) -> String {
        let made = record(&self.root, &self.state_dir, ID, Use::Development).unwrap();
        assert!(made.recorded);
        made.fingerprint
    }

    fn compares(&self) -> String {
        materialize(&self.root, &self.state_dir, ID, Use::Development)
            .unwrap()
            .fingerprint
    }

    fn state_on_another_machine(&self) -> PathBuf {
        let other = self.dir.path().join("elsewhere/state");
        std::fs::create_dir_all(&other).unwrap();
        for name in ["state.db", "state.db-wal"] {
            let from = self.state_dir.join(name);
            if from.exists() {
                std::fs::copy(from, other.join(name)).unwrap();
            }
        }
        other
    }
}

fn digest(text: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text))
}

fn listing(case: &Path) -> String {
    let mut files: Vec<PathBuf> = std::fs::read_dir(case.join(ASSIGNMENT_DIR))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    format!("{files:?}")
}

fn modification_times(case: &Path) -> String {
    let time = |name| {
        std::fs::metadata(case.join(ASSIGNMENT_DIR).join(name))
            .unwrap()
            .modified()
            .unwrap()
    };
    format!("{:?}", ["issue.json", "rules.md"].map(time))
}

fn content_of(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, std::fs::read(entry.path()).unwrap())
        })
        .collect()
}

#[test]
fn a_case_holds_the_files_as_journaled_and_a_repository_at_the_base_without_the_landed_revision() {
    let fixture = Fixture::new();
    let claim = fixture.claims(None);
    fixture.works(&claim, &[("issue.json", ISSUE), ("rules.md", RULES)]);
    let landed = fixture.lands();
    fixture.describes(1, &fixture.base, &landed);
    let made = materialize(&fixture.root, &fixture.state_dir, ID, Use::Development).unwrap();
    assert_eq!(made.at, fixture.case());
    let journaled = BTreeMap::from([
        (String::from("issue.json"), ISSUE.as_bytes().to_vec()),
        (String::from("rules.md"), RULES.as_bytes().to_vec()),
    ]);
    assert_eq!(content_of(&made.at.join(ASSIGNMENT_DIR)), journaled);
    let repo = made.at.join(REPO_DIR);
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), fixture.base);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(repo.join(GREETING)).unwrap(),
        "hello"
    );
    assert_eq!(
        git(&repo, &["rev-parse", "HEAD~1"]),
        fixture.earlier,
        "the base keeps its history"
    );
    git(&fixture.root, &["cat-file", "-e", &landed]);
    assert!(
        !ran(&repo, &["cat-file", "-e", &landed]).status.success(),
        "the landed revision must not be readable from inside the case"
    );
    assert_eq!(
        Path::new(&git(
            &repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"]
        ))
        .canonicalize()
        .unwrap(),
        repo.join(".git").canonicalize().unwrap(),
        "the repository is no work tree of the factory's"
    );
    assert!(!repo.join(".git/objects/info/alternates").exists());
    assert_eq!(git(&repo, &["remote"]), "");
    assert_eq!(git(&repo, &["tag"]), "");
    let leftovers: Vec<String> = fixture
        .written_in_state()
        .into_iter()
        .filter(|name| name.starts_with(".case-"))
        .collect();
    assert_eq!(leftovers, Vec::<String>::new());
}

#[test]
fn what_a_case_also_tells_ends_the_issues_body_and_changes_the_assignment_of_its_fingerprint() {
    let fixture = Fixture::new();
    let issue = json!({"number": 7, "title": "Greet", "body": "Greet the world.\n"}).to_string();
    let gathered = [("assignment.json", issue.as_str()), ("rules.md", RULES)];
    fixture.works(&fixture.claims(None), &gathered);
    let landed = fixture.lands();
    fixture.describes(1, &fixture.base, &landed);
    let untold = fixture.records();
    fixture.rewrites_manifest(|text| format!("also_told = \"The file is `hail.txt`.\"\n{text}"));
    let refused = fixture.refused();
    assert!(refused.contains("differs in its assignment"), "{refused}");
    assert_ne!(fixture.records(), untold);

    let made = materialize(&fixture.root, &fixture.state_dir, ID, Use::Development).unwrap();
    let files = content_of(&made.at.join(ASSIGNMENT_DIR));
    assert_eq!(files["rules.md"], RULES.as_bytes());
    let told: Value = serde_json::from_slice(&files["assignment.json"]).unwrap();
    assert_eq!(told["number"], 7);
    let body = told["body"].as_str().unwrap();
    assert!(body.starts_with("Greet the world.\n\n## "), "{body}");
    assert!(body.ends_with("\n\nThe file is `hail.txt`.\n"), "{body}");

    let (from, elsewhere) = (fixture.packs(), fixture.empty_state());
    materialize_from(&fixture.root, &elsewhere, ID, &from, Use::Development).unwrap();
    fixture.rewrites_manifest(|text| text.replace("hail.txt", "ahoy.txt"));
    let stale = fixture.refuses_carried(&elsewhere, &from);
    assert!(stale.contains("does not end with that text"), "{stale}");
    fixture.rewrites_manifest(|text| text.replace("also_told", "# also_told"));
    let stale = fixture.refuses_carried(&elsewhere, &from);
    assert!(stale.contains("no longer has"), "{stale}");
}

#[test]
fn a_case_that_also_tells_nothing_or_has_no_issue_to_add_it_to_is_refused() {
    for (gathered, told, why) in [
        ("assignment.json", " ", "its also_told is empty"),
        ("issue.json", "Call it hail.", "gathered no assignment.json"),
    ] {
        let fixture = Fixture::new();
        fixture.works(&fixture.claims(None), &[(gathered, "{}")]);
        let landed = fixture.lands();
        fixture.describes(1, &fixture.base, &landed);
        fixture.rewrites_manifest(|text| format!("also_told = \"{told}\"\n{text}"));
        let refused = fixture.refused();
        assert!(refused.contains(why), "{refused}");
    }
}

#[test]
fn a_case_validated_first_can_still_be_materialized_and_keeps_its_result() {
    let fixture = Fixture::new();
    fixture.works(&fixture.claims(None), &[("issue.json", ISSUE)]);
    fixture.describes(1, &fixture.base, &fixture.lands());
    let validity = fixture.case().join(VALIDITY_FILE);
    std::fs::create_dir_all(fixture.case()).unwrap();
    std::fs::write(&validity, "the result").unwrap();
    let refused = show(&fixture.root, &fixture.state_dir, ID, Use::Development).unwrap_err();
    assert!(
        format!("{refused:#}").contains("it is not materialized"),
        "{refused:#}"
    );
    materialize(&fixture.root, &fixture.state_dir, ID, Use::Development).unwrap();
    assert_eq!(std::fs::read_to_string(validity).unwrap(), "the result");
    assert!(fixture.case().join(REPO_DIR).is_dir());
    std::fs::remove_dir_all(fixture.case().join(ASSIGNMENT_DIR)).unwrap();
    assert!(fixture.refused().contains("was edited, added or removed"));
}

#[test]
fn an_attempt_with_no_finished_gather_is_refused_though_its_unit_has_a_body() {
    let fixture = Fixture::new();
    fixture.works(&fixture.claims(None), &[]);
    fixture.describes(1, &fixture.base, &fixture.lands());
    let said = fixture.refused();
    assert!(said.contains("no finished gather"), "{said}");
    fixture.sql(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         VALUES (1, 1, 1, 'gather', '{\"name\":\"issue.json\"}', 0)",
    );
    let said = fixture.refused();
    assert!(
        said.contains("never finished gathering issue.json"),
        "{said}"
    );
    fixture.sql(
        "UPDATE effect SET result = '{\"gathered\":\"failed\",\"why\":\"offline\"}', ended_at = 1 WHERE seq = 1",
    );
    let said = fixture.refused();
    assert!(
        said.contains("could not gather issue.json: offline"),
        "{said}"
    );
}

#[test]
fn a_manifest_the_journal_or_git_does_not_bear_out_is_refused() {
    let fixture = Fixture::new();
    fixture.works(&fixture.claims(None), &[("issue.json", ISSUE)]);
    let landed = fixture.lands();
    let unknown = "1".repeat(40);
    for (attempt, base, landed, why) in [
        (2, &fixture.base, &landed, "holds no attempt 2"),
        (
            1,
            &fixture.earlier,
            &landed,
            "the journal has the attempt at",
        ),
        (1, &fixture.base, &unknown, "its landed revision"),
        (
            1,
            &fixture.base,
            &fixture.earlier,
            "in the history of its base",
        ),
        (
            1,
            &fixture.base,
            &fixture.base,
            "in the history of its base",
        ),
    ] {
        fixture.describes(attempt, base, landed);
        let said = fixture.refused();
        assert!(said.contains(why), "{why}: {said}");
    }
    fixture.describes(1, &fixture.base[..12], &landed);
    assert!(fixture.refused().contains("write the full commit id"));
}

#[test]
fn a_base_git_no_longer_has_is_refused() {
    let fixture = Fixture::new();
    fixture.works(&fixture.claims(None), &[("issue.json", ISSUE)]);
    fixture.describes(1, &fixture.base, &fixture.lands());
    let other = fixture.dir.path().join("other");
    git(fixture.dir.path(), &["init", "-q", "other"]);
    std::fs::rename(fixture.root.join(CASES_DIR), other.join(CASES_DIR)).unwrap();
    let error = materialize(&other, &fixture.state_dir, ID, Use::Development).unwrap_err();
    let said = format!("{error:#}");
    assert!(
        said.contains(&format!("{TITLE} ({ID})")) && said.contains("git has no commit"),
        "{said}"
    );
    assert!(!fixture.state_dir.join(CASES_DIR).exists());
}

#[test]
fn an_attempt_that_did_not_start_from_its_base_is_refused() {
    let starts_from = Fixture::new();
    let claim = starts_from.claims(Some(&starts_from.earlier));
    starts_from.works(&claim, &[("issue.json", ISSUE)]);
    starts_from.describes(1, &starts_from.base, &starts_from.lands());
    let said = starts_from.refused();
    assert!(said.contains("which its unit was added with"), "{said}");

    let left = Fixture::new();
    let claim = left.claims(None);
    let branch = lane::unit_branch(&left.store(), claim.unit.id).unwrap();
    git(&left.root, &["checkout", "-q", "-b", &branch]);
    commit(&left.root, "half done");
    git(&left.root, &["checkout", "-q", "main"]);
    left.works(&claim, &[("issue.json", ISSUE)]);
    left.describes(1, &left.base, &left.lands());
    let said = left.refused();
    assert!(said.contains("work an earlier attempt left"), "{said}");

    let candidate = Fixture::new();
    candidate.claims(None);
    let base = &candidate.base;
    candidate.sql(&format!(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES
         (1, 2, 0, 'workspace', '{{\"remote\":\"origin\",\"branch\":\"main\",\"from_candidate\":{{\"id\":1,\"attempt\":1,\"commit\":\"{base}\"}}}}', 0),
         (1, 2, 1, 'gather', '{{\"name\":\"issue.json\"}}', 0);
         UPDATE effect SET result = '{{\"path\":\"p\",\"branch\":\"b\",\"base\":\"{base}\",\"head\":\"{base}\"}}', ended_at = 1 WHERE seq = 0;
         UPDATE effect SET result = '{{\"gathered\":\"content\",\"content\":\"x\"}}', ended_at = 1 WHERE seq = 1;"
    ));
    candidate.describes(2, base, &candidate.lands());
    let said = candidate.refused();
    assert!(said.contains("earlier attempt's candidate"), "{said}");
}

#[test]
fn an_empty_claim_commit_on_the_base_still_counts_as_starting_there() {
    let fixture = Fixture::new();
    let claim = fixture.claims(None);
    let branch = lane::unit_branch(&fixture.store(), claim.unit.id).unwrap();
    git(&fixture.root, &["checkout", "-q", "-b", &branch]);
    git(
        &fixture.root,
        &["commit", "-q", "--allow-empty", "-m", "Take the issue"],
    );
    git(&fixture.root, &["checkout", "-q", "main"]);
    fixture.works(&claim, &[("issue.json", ISSUE)]);
    fixture.describes(1, &fixture.base, &fixture.lands());
    let made = materialize(&fixture.root, &fixture.state_dir, ID, Use::Development).unwrap();
    assert_eq!(
        git(&made.at.join(REPO_DIR), &["rev-parse", "HEAD"]),
        fixture.base
    );
}

#[test]
fn a_key_used_again_is_told_apart_by_the_base() {
    let fixture = Fixture::new();
    fixture.works(&fixture.claims(None), &[("issue.json", ISSUE)]);
    fixture.sql("UPDATE unit SET state = 'done', holder = NULL, lease_until = NULL");
    let next_base = fixture.lands();
    git(&fixture.root, &["push", "-q", "origin", "main"]);
    let again = fixture.claims(None);
    assert_eq!(again.unit.id.0, 2);
    fixture.works(&again, &[("issue.json", "asked again")]);
    let landed = commit(&fixture.root, "hello again");
    fixture.describes(1, &next_base, &landed);
    let made = materialize(&fixture.root, &fixture.state_dir, ID, Use::Development).unwrap();
    assert_eq!(
        std::fs::read_to_string(made.at.join(ASSIGNMENT_DIR).join("issue.json")).unwrap(),
        "asked again"
    );
}

#[test]
fn what_the_first_session_was_given_is_recorded_and_nothing_of_a_later_one() {
    let fixture = Fixture::new();
    let sweep = Run {
        name: String::from("sweep"),
        command: vec![String::from("cargo"), String::from("test")],
        time_limit: SignedDuration::from_mins(30),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    };
    let first = Ask {
        may_start: vec![sweep.clone()],
        worker: Some(WorkerChoice::model("the-model-asked-for")),
        ..ask(PROMPT)
    };
    let later = Ask {
        time_limit: SignedDuration::from_mins(3),
        ..ask(FEEDBACK)
    };
    fixture.works_in_sessions(
        &fixture.claims(None),
        &[("issue.json", ISSUE)],
        &[first, later],
    );
    fixture.describes(1, &fixture.base, &fixture.lands());
    let given = fixture.given();
    assert_eq!(known(&given.prompt), PROMPT);
    let sent = known(&given.sent_prompt).as_str().unwrap();
    assert!(
        sent.starts_with(PROMPT) && sent.contains("--outcome done"),
        "{sent}"
    );
    assert_eq!(
        known(&given.read_first),
        &json!([{"name": "issue.json", "bytes": ISSUE.len()}])
    );
    assert_eq!(known(&given.may_run), &json!([]));
    assert_eq!(known(&given.may_start), &json!([sweep]));
    assert_eq!(
        known(&given.time_limit),
        &json!(SignedDuration::from_mins(10))
    );
    assert_eq!(
        known(&given.worker),
        &json!({"model": "the-model-asked-for"})
    );
    assert_eq!(known(&given.wf_build), os::Build::of(BUILD).hex());
    let written = std::fs::read_to_string(fixture.case().join(GIVEN_FILE)).unwrap();
    assert!(!written.contains(FEEDBACK), "{written}");
}

#[test]
fn what_the_journal_is_silent_on_is_unknown_and_never_a_default_of_today() {
    let fixture = Fixture::new();
    fixture.works_in_sessions(
        &fixture.claims(None),
        &[("issue.json", ISSUE)],
        &[ask(PROMPT)],
    );
    fixture.describes(1, &fixture.base, &fixture.lands());
    std::fs::remove_dir_all(fixture.state_dir.join(lane::PROMPTS_DIR)).unwrap();
    let given = fixture.given();
    assert_eq!(
        known(&given.may_run),
        &json!([]),
        "written as an empty list"
    );
    assert!(unknown(&given.may_start).contains("holds no may_start"));
    assert!(unknown(&given.worker).contains("holds no worker"));
    assert!(unknown(&given.provider).contains("holds no provider"));
    assert!(unknown(&given.ground_rules).contains("not journaled apart from the prompt"));
    assert!(unknown(&given.sent_prompt).contains("no saved file"));
    let written = std::fs::read_to_string(fixture.case().join(GIVEN_FILE)).unwrap();
    assert!(!written.contains(DEFAULT_MODEL), "{written}");
}

#[test]
fn a_session_step_that_lacks_even_the_usual_fields_is_not_read_through_the_types_of_today() {
    let fixture = Fixture::new();
    fixture.works(&fixture.claims(None), &[("issue.json", ISSUE)]);
    fixture.describes(1, &fixture.base, &fixture.lands());
    let none = fixture.given();
    assert!(unknown(&none.prompt).contains("no session step"));
    assert!(unknown(&none.may_run).contains("no session step"));
    std::fs::remove_dir_all(fixture.case()).unwrap();
    fixture.sql(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         VALUES (1, 1, 2, 'session', '{\"prompt\":\"Greet the world.\",\"worker\":{\"tone\":\"loud\"}}', 0)",
    );
    let prompts = fixture.state_dir.join(lane::PROMPTS_DIR);
    std::fs::create_dir_all(&prompts).unwrap();
    std::fs::write(prompts.join("t1.a1.s2.txt"), FEEDBACK).unwrap();
    let given = fixture.given();
    assert_eq!(known(&given.prompt), PROMPT);
    assert_eq!(known(&given.worker), &json!({"tone": "loud"}));
    for (field, why) in [
        (&given.may_run, "holds no may_run"),
        (&given.time_limit, "holds no time_limit"),
        (&given.read_first, "holds no read_first"),
        (&given.wf_build, "names no wf build"),
        (&given.sent_prompt, "may belong to another session"),
    ] {
        assert!(unknown(field).contains(why), "{why}: {field:?}");
    }
}

#[test]
fn a_case_with_no_record_says_how_to_get_one() {
    let fixture = Fixture::new();
    fixture.describes(1, &fixture.base, &fixture.base);
    let said = fixture.shows(Use::Development).unwrap_err();
    let command = format!("case materialize {ID} --use development");
    assert!(said.contains(&format!("run {command} first")), "{said}");
    std::fs::create_dir_all(fixture.case()).unwrap();
    let said = fixture.shows(Use::Development).unwrap_err();
    assert!(
        said.contains(&format!("remove it and run {command} again")),
        "{said}"
    );
}

#[test]
fn a_held_out_case_is_refused_to_development_and_each_evaluation_of_it_is_logged_once() {
    let fixture = Fixture::new();
    fixture.works(&fixture.claims(None), &[("issue.json", ISSUE)]);
    fixture.describes(1, &fixture.base, &fixture.lands());
    fixture.holds_out_the_case();
    let opened = fixture.openings_logged_by(|| {
        let said = fixture.refused();
        assert!(said.contains("is held out"), "{said}");
        assert!(!fixture.state_dir.join(CASES_DIR).exists());
    });
    assert_eq!(opened, Vec::<serde_json::Value>::new());
    let opened = fixture.openings_logged_by(|| {
        let made = materialize(&fixture.root, &fixture.state_dir, ID, Use::Evaluation).unwrap();
        assert_eq!(made.at, fixture.case());
        assert_eq!(made.split, "held-out");
    });
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert_eq!(opened[0]["case"], ID);
    assert_eq!(opened[0]["title"], TITLE);
    assert_eq!(opened[0]["use"], "evaluation");
}

#[test]
fn what_a_held_out_case_was_given_is_refused_to_development_and_shown_to_an_evaluation() {
    let fixture = Fixture::new();
    fixture.works_in_sessions(
        &fixture.claims(None),
        &[("issue.json", ISSUE)],
        &[ask(PROMPT)],
    );
    fixture.describes(1, &fixture.base, &fixture.lands());
    fixture.holds_out_the_case();
    materialize(&fixture.root, &fixture.state_dir, ID, Use::Evaluation).unwrap();
    let opened = fixture.openings_logged_by(|| {
        let said = fixture.shows(Use::Development).unwrap_err();
        assert!(said.contains("is held out"), "{said}");
        assert!(!said.contains(PROMPT), "{said}");
    });
    assert_eq!(opened, Vec::<Value>::new());
    let opened = fixture.openings_logged_by(|| {
        let given = fixture.shows(Use::Evaluation).unwrap();
        assert_eq!(known(&given.prompt), PROMPT);
    });
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert_eq!(opened[0]["use"], "evaluation");
}

#[test]
fn one_case_under_two_state_directories_has_one_fingerprint_and_no_listing_or_times_pass_for_it() {
    let fixture = Fixture::sealed(&CONTENT);
    let elsewhere = fixture.state_on_another_machine();
    let here = fixture.records();
    let made = materialize(&fixture.root, &elsewhere, ID, Use::Development).unwrap();
    assert_eq!(made.fingerprint, here);
    let given = show(&fixture.root, &elsewhere, ID, Use::Development)
        .unwrap()
        .given;
    assert!(unknown(&given.sent_prompt).contains("no saved file"));
    known(&fixture.shows(Use::Development).unwrap().sent_prompt);

    std::fs::File::open(made.at.join(ASSIGNMENT_DIR).join("rules.md"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    let recorded = fixture.manifest();
    for read in [listing, modification_times] {
        let wrong = digest(&read(&fixture.case()));
        assert_ne!(wrong, digest(&read(&made.at)));
        fixture.rewrites_manifest(|_| recorded.replace(&here, &wrong));
        assert!(fixture.refused().contains("fingerprint of the whole"));
    }
    fixture.rewrites_manifest(|_| recorded);
    assert_eq!(fixture.compares(), here);
}

#[test]
fn a_changed_byte_in_any_part_changes_the_fingerprint_and_the_part_is_named() {
    let recorded = Fixture::sealed(&CONTENT);
    let first = recorded.records();
    let text = recorded.manifest();
    let table = &text[text.find("[fingerprint]").unwrap()..];
    let again = Fixture::sealed(&CONTENT);
    assert_eq!(again.records(), first, "commit ids and times are left out");
    for (content, part) in [
        (
            Content {
                issue: ONE_BYTE_OFF,
                ..CONTENT
            },
            "assignment",
        ),
        (
            Content {
                prompt: "Greet the world!",
                ..CONTENT
            },
            "record of what its session was given",
        ),
        (
            Content {
                base: "good dax",
                ..CONTENT
            },
            "base tree",
        ),
        (
            Content {
                sealed: "good day, worle",
                ..CONTENT
            },
            "sealed check",
        ),
    ] {
        let changed = Fixture::sealed(&content);
        assert_ne!(changed.compares(), first, "{part}");
        changed.rewrites_manifest(|text| format!("{text}\n{table}"));
        let said = changed.refused();
        assert!(
            said.contains(&format!("differs in its {part}. ")),
            "{part}: {said}"
        );
    }
}

#[test]
fn the_sealed_command_and_named_results_are_in_the_fingerprint() {
    let fixture = Fixture::sealed(&CONTENT);
    fixture.records();
    let recorded = fixture.manifest();
    let results = "\n[sealed_check.results]\nnames = [\"greets\"]\npassed = \"ok (.+)\"\nfailed = \"bad (.+)\"\n";
    for changed in [
        recorded.replace("[\"true\"]", "[\"false\"]"),
        format!("{recorded}{results}"),
    ] {
        assert_ne!(changed, recorded);
        fixture.rewrites_manifest(|_| changed);
        let said = fixture.refused();
        assert!(said.contains("differs in its sealed check. "), "{said}");
    }
}

#[test]
fn recording_changes_nothing_else_in_the_manifest() {
    let fixture = Fixture::sealed(&CONTENT);
    let before = fixture.manifest();
    fixture.records();
    let recorded = fixture.manifest();
    assert!(recorded.starts_with(&before), "{recorded}");
    fixture.rewrites_manifest(|text| text.replace("sha256:", "stale:") + "# also kept\n");
    fixture.records();
    assert_eq!(fixture.manifest(), format!("{recorded}# also kept\n"));
}

#[test]
fn an_edited_case_folder_is_refused_by_the_part_and_left_as_it_was() {
    let fixture = Fixture::sealed(&CONTENT);
    fixture.records();
    let assignment = fixture.case().join(ASSIGNMENT_DIR);
    let trial = commit(&fixture.case().join(REPO_DIR), "left by a trial");
    let refused = |part: &str| {
        let before = (content_of(&assignment), fixture.manifest());
        let said = fixture.refused();
        assert!(said.contains(part), "{said}");
        assert_eq!((content_of(&assignment), fixture.manifest()), before);
        let head = git(&fixture.case().join(REPO_DIR), &["rev-parse", "HEAD"]);
        assert_eq!(head, trial);
    };
    std::fs::write(assignment.join("issue.json"), "edited").unwrap();
    refused("its assignment in");
    std::fs::write(assignment.join("issue.json"), ISSUE).unwrap();
    std::fs::write(assignment.join("answer.md"), "added").unwrap();
    refused("answer.md");
    std::fs::remove_file(assignment.join("answer.md")).unwrap();
    std::fs::rename(assignment.join("rules.md"), fixture.case().join("moved")).unwrap();
    refused("rules.md");
    std::fs::rename(fixture.case().join("moved"), assignment.join("rules.md")).unwrap();
    let given = fixture.case().join(GIVEN_FILE);
    let written = std::fs::read_to_string(&given).unwrap();
    std::fs::write(&given, written.replace(PROMPT, "Say nothing.")).unwrap();
    refused("its record of what its session was given");
    std::fs::write(&given, written).unwrap();
    fixture.compares();
}

#[test]
fn materializing_again_rebuilds_the_repository_and_keeps_what_else_is_there() {
    let fixture = Fixture::sealed(&CONTENT);
    fixture.records();
    let repo = fixture.case().join(REPO_DIR);
    let trial = commit(&repo, "left by a trial");
    let notes = fixture.case().join("notes");
    std::fs::write(&notes, "kept").unwrap();
    std::fs::remove_dir_all(fixture.state_dir.join(lane::PROMPTS_DIR)).unwrap();
    let before = fixture.written_in_state();
    fixture.compares();
    assert_eq!(fixture.written_in_state(), before);
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), fixture.base);
    assert!(!ran(&repo, &["cat-file", "-e", &trial]).status.success());
    assert_eq!(std::fs::read_to_string(notes).unwrap(), "kept");
    known(&fixture.shows(Use::Development).unwrap().sent_prompt);
}

#[test]
fn a_manifest_pointed_at_another_attempt_is_refused_until_it_is_recorded() {
    let fixture = Fixture::sealed(&CONTENT);
    let first = fixture.records();
    let base = &fixture.base;
    fixture.sql(&format!(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES
         (1, 2, 0, 'workspace', '{{\"remote\":\"origin\",\"branch\":\"main\"}}', 0),
         (1, 2, 1, 'gather', '{{\"name\":\"issue.json\"}}', 0);
         UPDATE effect SET result = '{{\"base\":\"{base}\",\"head\":\"{base}\"}}', ended_at = 1 WHERE attempt = 2 AND seq = 0;
         UPDATE effect SET result = '{{\"gathered\":\"content\",\"content\":\"asked again\"}}', ended_at = 1 WHERE attempt = 2 AND seq = 1;"
    ));
    fixture.rewrites_manifest(|text| text.replace("attempt = 1", "attempt = 2"));
    let said = fixture.refused();
    assert!(
        said.contains("differs in its assignment, record of what") && said.contains("--record"),
        "{said}"
    );
    let assignment = fixture.case().join(ASSIGNMENT_DIR);
    assert_eq!(content_of(&assignment)["issue.json"], ISSUE.as_bytes());
    let second = fixture.records();
    assert_ne!(second, first);
    assert_eq!(
        content_of(&assignment),
        BTreeMap::from([(String::from("issue.json"), b"asked again".to_vec())])
    );
    assert_eq!(fixture.compares(), second);
}

#[test]
fn a_check_gives_the_fingerprint_beside_its_verdict_and_says_when_the_file_records_another() {
    let fixture = Fixture::sealed(&CONTENT);
    let recorded = fixture.records();
    let checked = |state_dir: &Path| {
        let candidate = Candidate {
            repo: &fixture.root,
            revision: "main",
        };
        check(&fixture.root, state_dir, ID, &candidate, Use::Development).unwrap()
    };
    let same = checked(&fixture.state_dir);
    assert_eq!(same.fingerprint.as_ref(), Ok(&recorded));
    assert_eq!(same.differs_from_recorded, Vec::<&str>::new());
    fixture.rewrites_manifest(|text| text.replace("[\"true\"]", "[\"true\", \"again\"]"));
    let drifted = checked(&fixture.state_dir);
    assert_ne!(drifted.fingerprint, Ok(recorded));
    assert_eq!(drifted.differs_from_recorded, ["sealed check"]);
    let no_journal = checked(&fixture.dir.path().join("nowhere"));
    assert!(no_journal.fingerprint.unwrap_err().contains("journal"));
    assert_eq!(no_journal.judged, drifted.judged);
}

impl Fixture {
    fn packs(&self) -> PathBuf {
        let out = self.dir.path().join("carried/case");
        pack(&self.root, &self.state_dir, ID, &out, Use::Development).unwrap();
        out
    }

    fn empty_state(&self) -> PathBuf {
        let empty = self.dir.path().join("empty/state");
        std::fs::create_dir_all(&empty).unwrap();
        empty
    }

    fn refuses_carried(&self, state_dir: &Path, from: &Path) -> String {
        let error =
            materialize_from(&self.root, state_dir, ID, from, Use::Development).unwrap_err();
        let said = format!("{error:#}");
        assert!(said.contains(&format!("{TITLE} ({ID})")), "{said}");
        said
    }
}

fn paths_under(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut unread = vec![dir.to_path_buf()];
    while let Some(next) = unread.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                unread.push(path);
            } else {
                let path = path.strip_prefix(dir).unwrap();
                found.push(path.to_str().unwrap().to_owned());
            }
        }
    }
    found.sort();
    found
}

#[test]
fn a_packed_case_materializes_where_no_journal_held_it_with_the_same_fingerprint_and_bytes() {
    let fixture = Fixture::sealed(&CONTENT);
    let recorded = fixture.records();
    let from = fixture.packs();
    let empty = fixture.empty_state();
    let refused = materialize(&fixture.root, &empty, ID, Use::Development).unwrap_err();
    assert!(format!("{refused:#}").contains("cannot read the journal"));
    let made = materialize_from(&fixture.root, &empty, ID, &from, Use::Development).unwrap();
    assert_eq!(made.fingerprint, recorded);
    assert!(made.at.starts_with(&empty));
    assert_eq!(
        content_of(&made.at.join(ASSIGNMENT_DIR)),
        content_of(&fixture.case().join(ASSIGNMENT_DIR))
    );
    let given = |case: &Path| std::fs::read(case.join(GIVEN_FILE)).unwrap();
    assert_eq!(given(&made.at), given(&fixture.case()));
    assert_eq!(
        git(&made.at.join(REPO_DIR), &["rev-parse", "HEAD"]),
        fixture.base
    );
    assert!(!empty.join("state.db").exists());
}

#[test]
fn a_packed_directory_holds_the_inputs_and_neither_a_sealed_file_nor_the_repository() {
    let fixture = Fixture::sealed(&CONTENT);
    fixture.records();
    let from = fixture.packs();
    assert_eq!(
        paths_under(&from),
        [
            "assignment/issue.json",
            "assignment/rules.md",
            GIVEN_FILE,
            GIVEN_CHECKSUM_FILE
        ]
    );
    for path in paths_under(&from) {
        let text = std::fs::read_to_string(from.join(&path)).unwrap();
        for kept_out in [CONTENT.sealed, CONTENT.base] {
            assert!(!text.contains(kept_out), "{path} holds {kept_out:?}");
        }
    }
}

#[test]
fn a_changed_byte_anywhere_in_the_carried_inputs_is_refused_by_the_part() {
    let fixture = Fixture::sealed(&CONTENT);
    fixture.records();
    let from = fixture.packs();
    let empty = fixture.empty_state();
    let given = std::fs::read(from.join(GIVEN_FILE)).unwrap();
    let place = |text: &str| {
        given
            .windows(text.len())
            .position(|window| window == text.as_bytes())
            .unwrap()
    };
    let record = "record of what its session was given";
    let issue = "assignment/issue.json";
    let accent = ISSUE.find('\u{e9}').unwrap();
    for (path, at, byte, part) in [
        (issue, 10, b'g', "assignment"),
        (issue, accent, b'x', "assignment"),
        (GIVEN_FILE, place(PROMPT), b'g', record),
        (GIVEN_FILE, place("--outcome done"), b'+', record),
        (GIVEN_FILE, place("ground rules are"), b'G', record),
        (GIVEN_FILE, given.len() - 1, b' ', record),
        (GIVEN_CHECKSUM_FILE, 0, b'z', record),
    ] {
        let path = from.join(path);
        let packed = std::fs::read(&path).unwrap();
        let mut changed = packed.clone();
        assert_ne!(changed[at], byte);
        changed[at] = byte;
        std::fs::write(&path, changed).unwrap();
        let said = fixture.refuses_carried(&empty, &from);
        assert!(said.contains(part), "{part}: {said}");
        assert_eq!(paths_under(&empty), Vec::<String>::new());
        std::fs::write(&path, packed).unwrap();
    }
    std::fs::write(from.join("assignment/answer.md"), "added").unwrap();
    let said = fixture.refuses_carried(&empty, &from);
    assert!(said.contains("differs in its assignment. "), "{said}");
}

#[test]
fn carried_inputs_are_refused_when_the_manifest_records_no_fingerprint() {
    let fixture = Fixture::sealed(&CONTENT);
    let from = fixture.packs();
    for state_dir in [&fixture.empty_state(), &fixture.state_dir] {
        let said = fixture.refuses_carried(state_dir, &from);
        assert!(said.contains("records no fingerprint"), "{said}");
        assert!(!state_dir.join(CASES_DIR).exists());
    }
}

#[test]
fn a_journal_that_holds_the_unit_must_agree_with_the_carried_inputs() {
    let fixture = Fixture::sealed(&CONTENT);
    let recorded = fixture.records();
    let from = fixture.packs();
    let takes = |fixture: &Fixture| {
        materialize_from(
            &fixture.root,
            &fixture.state_dir,
            ID,
            &from,
            Use::Development,
        )
        .unwrap()
        .fingerprint
    };
    assert_eq!(takes(&fixture), recorded);

    let text = fixture.manifest();
    let table = &text[text.find("[fingerprint]").unwrap()..];
    let other = Fixture::sealed(&Content {
        issue: ONE_BYTE_OFF,
        ..CONTENT
    });
    other.rewrites_manifest(|text| format!("{text}\n{table}"));
    let said = other.refuses_carried(&other.state_dir, &from);
    assert!(
        said.contains("does not agree with it: differs in its assignment. "),
        "{said}"
    );
    other.rewrites_manifest(|text| text.replace("attempt = 1", "attempt = 2"));
    let said = other.refuses_carried(&other.state_dir, &from);
    assert!(
        said.contains("the journal holds its unit") && said.contains("holds no attempt 2"),
        "{said}"
    );
    assert!(!other.case().exists());
    other
        .rewrites_manifest(|text| text.replace(&format!("unit = \"{KEY}\""), "unit = \"issue:8\""));
    assert_eq!(takes(&other), recorded);
}

#[test]
fn packing_refuses_a_drifted_or_held_out_case_and_a_directory_with_something_in_it() {
    let fixture = Fixture::sealed(&CONTENT);
    fixture.records();
    let out = fixture.dir.path().join("out");
    let refused = || {
        let error = pack(
            &fixture.root,
            &fixture.state_dir,
            ID,
            &out,
            Use::Development,
        );
        format!("{:#}", error.unwrap_err())
    };
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("notes"), "kept").unwrap();
    let said = refused();
    assert!(said.contains("empty or not there yet"), "{said}");
    assert_eq!(paths_under(&out), ["notes"]);
    std::fs::remove_dir_all(&out).unwrap();
    let recorded = fixture.manifest();
    fixture.rewrites_manifest(|text| text.replace("[\"true\"]", "[\"false\"]"));
    assert!(refused().contains("differs in its sealed check. "));
    fixture.rewrites_manifest(|_| recorded);
    fixture.holds_out_the_case();
    assert!(refused().contains("is held out"));
    assert!(!out.exists());
}

#[test]
fn an_attempt_whose_worker_was_given_pictures_is_refused_since_a_case_holds_text_only() {
    let fixture = Fixture::new();
    fixture.works(&fixture.claims(None), &[("issue.json", "{}")]);
    fixture.describes(1, &fixture.base, &fixture.lands());
    fixture.sql(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         VALUES (1, 1, 90, 'gather_pictures', '{\"pictures\":[]}', 0)",
    );
    let said = fixture.refused();
    assert!(said.contains("was given pictures"), "{said}");
}

#[test]
fn a_recorded_case_keeps_the_later_gathers_its_fingerprint_covers_and_an_unrecorded_one_has_none() {
    let fixture = Fixture::sealed(&CONTENT);
    let unrecorded = fixture.manifest();
    fixture
        .sql("UPDATE effect SET input = json_remove(input, '$.read_first') WHERE kind = 'session'");
    record(&fixture.root, &fixture.state_dir, ID, Use::Development).unwrap();
    fixture.sql(
        "UPDATE effect SET seq = seq + 100 WHERE kind = 'gather' AND json_extract(input, '$.name') = 'rules.md'",
    );
    let held = || {
        let made = materialize(&fixture.root, &fixture.state_dir, ID, Use::Development).unwrap();
        let names: Vec<String> = content_of(&made.at.join(ASSIGNMENT_DIR))
            .into_keys()
            .collect();
        std::fs::remove_dir_all(made.at).unwrap();
        names
    };
    assert_eq!(held(), ["issue.json", "rules.md"]);

    fixture.rewrites_manifest(|_| unrecorded);
    assert_eq!(held(), ["issue.json"]);
}

#[test]
fn recording_a_case_again_takes_out_the_later_gathers_its_old_fingerprint_covers() {
    let fixture = Fixture::sealed(&CONTENT);
    fixture
        .sql("UPDATE effect SET input = json_remove(input, '$.read_first') WHERE kind = 'session'");
    let with_the_later_file = fixture.records();
    fixture.sql(
        "UPDATE effect SET seq = seq + 100 WHERE kind = 'gather' AND json_extract(input, '$.name') = 'rules.md'",
    );
    let held = || -> Vec<String> {
        content_of(&fixture.case().join(ASSIGNMENT_DIR))
            .into_keys()
            .collect()
    };
    assert_eq!(fixture.compares(), with_the_later_file);
    assert_eq!(held(), ["issue.json", "rules.md"]);

    let without = fixture.records();
    assert_ne!(without, with_the_later_file);
    assert_eq!(held(), ["issue.json"]);
    assert!(!fixture.manifest().contains(&with_the_later_file));
    assert_eq!(fixture.compares(), without);
    assert_eq!(held(), ["issue.json"]);
}
