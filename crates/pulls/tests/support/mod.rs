use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::num::NonZero;
use std::os::unix::process::ExitStatusExt;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use lane::{Backoff, Clock, Repo, VirtualClock};
use pulls::{MergeMethod, Merging, Wait, Which};
use serde_json::{Value, json};
use test_github::{FakeGh, GoesWrong, Place};
use wf::{
    AnswerPart, CheckRecord, Checkout, DefaultBranch, Gh, SignedDuration, Starting, Timestamp,
    ToolFn, VerifiedHere, WordsFrom,
};

const SERVED: &str = "WF_TEST_WALK_SERVED";
const SESSION: &str = "claude-session-walk";
const PROJECT: &str = "https://github.com/o/r.git";
const COLLEAGUE: &str = "ada";
const LAMP: &str = "lamp.txt";
const ISSUE: u64 = 101;
const PULL_REQUEST: u64 = 1;
const TRIES: usize = 4;
const SIGKILL: i32 = 9;
const CONFLICT_IS_LEFT: &str = "- lamp.txt: conflict markers at lines";
const MOST_WORKERS: usize = 4;
const SECONDS_IN_A_MINUTE: i64 = 60;
const SHORTEST_COMMIT: usize = 7;
pub const LIT_AT_LAST: &str = "the lamp is lit, safe, bright and green\n";
const WHAT_A_RETRY_MAY_CHANGE: [&str; 5] = ["calls", "fault", "github.json", "known", "lock"];
const PASSED_THROUGH: [&str; 5] = [
    "DYLD_FALLBACK_LIBRARY_PATH",
    "LD_LIBRARY_PATH",
    "PATH",
    "RUST_BACKTRACE",
    "TMPDIR",
];
const GIT_CONFIG: &str = "[user]
\tname = walker
\temail = walker@example.com
[core]
\tfsync = none
[maintenance]
\tauto = false
[gc]
\tauto = 0
";

struct World {
    served_by: &'static str,
    dir: PathBuf,
    fake: FakeGh,
}

fn fake_in(dir: &Path, clock: Arc<VirtualClock>) -> FakeGh {
    FakeGh {
        state: test_github::state_in(dir),
        origin: dir.join("origin.git"),
        program: dir.join("fake-gh"),
        patience: Duration::from_secs(30),
        words_from: WordsFrom::Everyone,
        clock,
    }
}

fn now_in(dir: &Path) -> Timestamp {
    let now = std::fs::read_to_string(test_github::state_in(dir).join("now")).unwrap();
    now.parse().unwrap()
}

impl World {
    fn new(served_by: &'static str, dir: PathBuf) -> World {
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("gitconfig"), GIT_CONFIG).unwrap();
        let clock = Arc::new(VirtualClock::new("2026-01-02T05:00:00Z".parse().unwrap()));
        let fake = FakeGh::new(Place {
            dir: dir.clone(),
            origin: dir.join("origin.git"),
            clock,
        });
        let world = World {
            served_by,
            dir,
            fake,
        };
        let origin = world.fake.origin.display().to_string();
        world.git(
            &world.dir,
            &["init", "-q", "--template=", "--bare", "-b", "main", &origin],
        );
        world.git(
            &world.dir,
            &["init", "-q", "--template=", "-b", "main", COLLEAGUE],
        );
        let colleague = world.dir.join(COLLEAGUE);
        world.git(&colleague, &["remote", "add", "origin", &origin]);
        world.commits(&colleague, "the lamp is dark\n");
        world.git(&colleague, &["push", "-q", "origin", "main"]);
        std::fs::create_dir(world.dir.join("place")).unwrap();
        let root = world.root();
        world.git(
            &world.dir,
            &["clone", "-q", "--template=", &origin, "place/r"],
        );
        world.git(&root, &["config", "remote.origin.url", PROJECT]);
        let rewrites = format!("url.{origin}.insteadOf");
        world.git(&root, &["config", &rewrites, PROJECT]);
        std::fs::create_dir(root.join(".git/info")).unwrap();
        std::fs::write(root.join(".git/info/exclude"), ".wf/\n").unwrap();
        world.fake.holds_issues();
        world.fake.issue_opened("Mend the lamp", "It is dark.", &[]);
        world
    }

    fn copied_to(&self, dir: PathBuf) -> World {
        let (from, to) = (self.dir.to_str().unwrap(), dir.to_str().unwrap());
        assert_eq!(from.len(), to.len(), "a path is replaced where it stands");
        copy(&self.dir, &dir, (from.as_bytes(), to.as_bytes()));
        let fake = fake_in(&dir, self.fake.clock.clone());
        World {
            served_by: self.served_by,
            dir,
            fake,
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.join("place/r")
    }

    fn tree(&self) -> PathBuf {
        self.dir.join("place/r-wf-github-o-r-101")
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        let now = now_in(&self.dir).to_string();
        let passed_through = PASSED_THROUGH
            .iter()
            .filter_map(|name| Some((name, std::env::var_os(name)?)));
        command
            .env_clear()
            .envs(passed_through)
            .env("HOME", &self.dir)
            .env("GIT_CONFIG_GLOBAL", self.dir.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_DATE", &now)
            .env("GIT_COMMITTER_DATE", &now);
        command
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let ran = self
            .command(Path::new("git"))
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn commits(&self, dir: &Path, lamp: &str) {
        std::fs::write(dir.join(LAMP), lamp).unwrap();
        self.git(dir, &["add", LAMP]);
        self.git(dir, &["commit", "-q", "-m", lamp.trim()]);
    }

    fn the_next_minute_starts(&self) {
        let now = now_in(&self.dir);
        let into_the_minute = now.as_second() % SECONDS_IN_A_MINUTE;
        let next = SignedDuration::from_secs(SECONDS_IN_A_MINUTE - into_the_minute);
        self.fake.now(now + next);
    }

    fn checks_end(&self, conclusion: &str) {
        let check = json!([{
            "__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": conclusion,
            "detailsUrl": "https://github.test/o/r/runs/1", "workflowName": "ci", "startedAt": now_in(&self.dir),
        }]);
        self.fake.checks_on_head(PULL_REQUEST, &check.to_string());
    }

    fn colleague_lands(&self, lamp: &str) {
        let colleague = self.dir.join(COLLEAGUE);
        self.commits(&colleague, lamp);
        self.git(&colleague, &["push", "-q", "origin", "main"]);
    }
}

fn copy(from: &Path, to: &Path, (old, new): (&[u8], &[u8])) {
    std::fs::create_dir(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy(&from, &to, (old, new));
            continue;
        }
        if from.components().any(|part| part.as_os_str() == "objects") {
            std::fs::hard_link(&from, &to).unwrap();
            continue;
        }
        std::fs::copy(&from, &to).unwrap();
        let mut held = std::fs::read(&from).unwrap();
        let names_it: Vec<usize> = held
            .windows(old.len())
            .enumerate()
            .filter_map(|(at, bytes)| (bytes == old).then_some(at))
            .collect();
        if names_it.is_empty() {
            continue;
        }
        for at in names_it {
            held[at..at + new.len()].copy_from_slice(new);
        }
        std::fs::write(&to, held).unwrap();
    }
}

pub fn serves_if_a_walk_started_this() -> bool {
    let Some(dir) = std::env::var_os(SERVED) else {
        return false;
    };
    serves(Path::new(&dir));
    true
}

fn serves(dir: &Path) {
    let clock = Arc::new(VirtualClock::new(now_in(dir)));
    let fake = fake_in(dir, clock.clone());
    let told = fake.clone();
    clock.on_sleep(move |now| told.now(now));
    let gh = Gh {
        program: fake.program.clone(),
        backoff: Backoff {
            file: Some(dir.join("github.json")),
            ..Backoff::default()
        },
        ..Gh::on(clock.clone())
    };
    let main = dir.join("place/r");
    let merging = Merging::BySessions {
        which: Which::WithNothingInTheWay,
        if_several_methods: MergeMethod::Squash,
    };
    let ToolFn::WithData(tool) = pulls::tool_merging(merging).call else {
        panic!("the tool needs no unit");
    };
    for asked in std::io::stdin().lines() {
        let asked: Value = serde_json::from_str(&asked.unwrap()).unwrap();
        clock.advance(now_in(dir).duration_since(clock.now()));
        let root = PathBuf::from(asked["root"].as_str().unwrap());
        let verified = || Ok(verified_in(&root));
        let checkout = Checkout {
            root: &root,
            gh: &gh,
            state_dir: &main.join(".wf"),
            default_branch: &DefaultBranch {
                remote: String::from("origin"),
                name: String::from("main"),
                ..DefaultBranch::default()
            },
            starting: &Starting {
                holder: Some(SESSION.to_owned()),
                ..Starting::of(Repo::new(&main))
            },
            session: Some(SESSION),
            record: CheckRecord::answered_by(&verified),
        };
        let answer = match asked["name"].as_str().unwrap() {
            "wait" => {
                let wait = Wait {
                    number: None,
                    after: asked["arguments"]["after"].as_i64().unwrap(),
                    at_most: SignedDuration::from_hours(1),
                };
                pulls::waited(&checkout, wait)
                    .map(|waited| json!({"said": waited.human(), "after": waited.after}))
                    .map_err(|error| format!("{error:#}"))
            }
            _ => tool.call(&checkout, &asked["arguments"]).map(|answer| {
                let parts = answer.parts().iter().map(|part| match part {
                    AnswerPart::Own(words) => words.as_str(),
                    AnswerPart::Outside { text, .. } => text.as_str(),
                });
                json!({"said": parts.collect::<Vec<_>>().join("\n")})
            }),
        };
        let answer = answer.unwrap_or_else(|why| json!({"failed": why}));
        let mut to_the_agent = std::io::stdout().lock();
        writeln!(to_the_agent, "\n{answer}").unwrap();
        to_the_agent.flush().unwrap();
    }
}

fn verified_in(root: &Path) -> VerifiedHere {
    let tree = Command::new("git")
        .args(["rev-parse", "HEAD^{tree}"])
        .current_dir(root)
        .output()
        .unwrap();
    VerifiedHere {
        headline: String::from("everything passed"),
        tree: String::from_utf8(tree.stdout).unwrap().trim().to_owned(),
        for_a_pull_request: String::from("Everything passed"),
    }
}

struct Server {
    process: Child,
    asks: ChildStdin,
    answers: BufReader<ChildStdout>,
}

impl Server {
    fn of(world: &World) -> Server {
        let mut process = world
            .command(&os::executable().unwrap())
            .args([world.served_by, "--exact", "--nocapture"])
            .env(SERVED, &world.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Server {
            asks: process.stdin.take().unwrap(),
            answers: BufReader::new(process.stdout.take().unwrap()),
            process,
        }
    }

    fn answers(&mut self, asked: &Value) -> Option<Value> {
        writeln!(self.asks, "{asked}").ok()?;
        loop {
            let mut line = String::new();
            if self.answers.read_line(&mut line).ok()? == 0 {
                return None;
            }
            if line.starts_with('{') {
                return Some(serde_json::from_str(&line).unwrap());
            }
        }
    }

    fn ends(mut self) -> ExitStatus {
        drop(self.asks);
        self.process.wait().unwrap()
    }
}

#[derive(Clone, Default)]
struct Notes {
    looked: i64,
    in_the_thread: String,
    in_a_comment: String,
}

#[derive(Clone, Default)]
struct GoneOnFrom(Arc<Mutex<HashSet<String>>>);

impl GoneOnFrom {
    fn has_no_walk_at(&self, place: &str, stood: &str) -> bool {
        self.0.lock().unwrap().insert(format!("{place}\n{stood}"))
    }
}

struct AnotherWalkGoesOnFromHere;

pub struct Walk {
    world: World,
    server: Option<Server>,
    notes: Notes,
    heard: Vec<String>,
    gone_on_from: GoneOnFrom,
    has_failed: bool,
    was_killed: bool,
}

pub type Step = (&'static str, usize, fn(&mut Walk));

pub const STEPS: [Step; 17] = [
    ("start", 7, Walk::starts),
    ("open", 10, Walk::opens),
    ("wait for a check", 4, Walk::hears_of_the_check),
    ("open with the fix", 9, Walk::mends_what_the_check_found),
    ("wait for remarks", 4, Walk::hears_of_the_remarks),
    ("open for the remark", 9, Walk::mends_what_was_remarked),
    ("remarks", 3, Walk::lists_the_remarks),
    ("answer in the thread", 7, Walk::answers_in_the_thread),
    ("answer the comment", 6, Walk::answers_the_comment),
    ("wait for the conflict", 4, Walk::hears_of_the_conflict),
    ("base", 5, Walk::brings_in_the_base),
    ("base once settled", 0, Walk::finishes_the_merge_of_the_base),
    ("open with the base", 9, Walk::opens_with_the_base),
    ("wait until ready", 4, Walk::hears_that_it_is_ready),
    ("show", 3, Walk::shows),
    ("merge", 11, Walk::merges),
    ("done", 3, Walk::tidies_up),
];

fn tells_what_is_left(answer: &Value) -> bool {
    let failed = answer["failed"].as_str().unwrap_or_default();
    failed.contains(CONFLICT_IS_LEFT)
}

impl Walk {
    fn of(world: World, notes: Notes, gone_on_from: GoneOnFrom) -> Walk {
        Walk {
            world,
            server: None,
            notes,
            heard: Vec::new(),
            gone_on_from,
            has_failed: false,
            was_killed: false,
        }
    }

    fn goes_on_unless_another_does(&mut self, asked: &Value) {
        if self.has_failed {
            return;
        }
        let stood = self.world.stands(&self.notes);
        let place = asked["arguments"].to_string();
        let is_the_first = self.gone_on_from.has_no_walk_at(&place, &stood);
        self.has_failed = true;
        if !is_the_first {
            resume_unwind(Box::new(AnotherWalkGoesOnFromHere));
        }
    }

    fn asks(&mut self, root: &Path, name: &str, arguments: &Value) -> Value {
        for _ in 0..TRIES {
            let asked = json!({"name": name, "root": root, "arguments": arguments});
            let world = &self.world;
            let server = self.server.get_or_insert_with(|| Server::of(world));
            let Some(answer) = server.answers(&asked) else {
                self.heard.push(format!("{arguments}: the server died"));
                self.ends();
                self.goes_on_unless_another_does(&asked);
                continue;
            };
            self.heard.push(format!("{arguments}: {answer}"));
            if answer.get("said").is_some() || tells_what_is_left(&answer) {
                return answer;
            }
            self.goes_on_unless_another_does(&asked);
        }
        panic!(
            "{name} {arguments} fails however often it is asked:\n{}",
            self.heard.join("\n")
        );
    }

    fn ends(&mut self) {
        if let Some(server) = self.server.take() {
            self.was_killed |= server.ends().signal() == Some(SIGKILL);
        }
    }

    fn pr_in(&mut self, root: &Path, verb: &str, mut arguments: Value) -> String {
        arguments["verb"] = json!(verb);
        let answer = self.asks(root, "pr", &arguments);
        let said = answer.get("said").unwrap_or(&answer["failed"]);
        said.as_str().unwrap().to_owned()
    }

    fn pr(&mut self, verb: &str, arguments: Value) -> String {
        self.pr_in(&self.world.tree(), verb, arguments)
    }

    fn pr_until(&mut self, is_enough: fn(&str) -> bool, verb: &str, arguments: &Value) {
        for _ in 0..TRIES {
            if is_enough(&self.pr(verb, arguments.clone())) {
                return;
            }
        }
        panic!("{verb} never says enough:\n{}", self.heard.join("\n"));
    }

    fn waits_for(&mut self, what: &str) {
        let looked = json!({"after": self.notes.looked});
        let answer = self.asks(&self.world.tree(), "wait", &looked);
        self.notes.looked = answer["after"].as_i64().unwrap();
        let said = answer["said"].as_str().unwrap();
        assert!(said.contains(what), "waited for {what:?}: {said}");
    }

    fn commits(&self, lamp: &str) {
        self.world.commits(&self.world.tree(), lamp);
    }

    fn starts(&mut self) {
        let root = self.world.root();
        self.pr_in(&root, "start", json!({"issue": ISSUE, "tree": true}));
    }

    fn opens(&mut self) {
        self.commits("the lamp is lit\n");
        let sections = [
            ("What changed", "The lamp is lit."),
            ("Why", "It was dark."),
            ("How to try it", "Look at the lamp."),
        ];
        let sections = sections.map(|(heading, text)| json!({"heading": heading, "text": text}));
        self.pr(
            "open",
            json!({"title": "Light the lamp", "sections": sections, "closes": ISSUE, "ready": true}),
        );
    }

    fn hears_of_the_check(&mut self) {
        self.world.the_next_minute_starts();
        self.world.checks_end("FAILURE");
        self.waits_for("the check build failed");
    }

    fn mends_what_the_check_found(&mut self) {
        self.commits("the lamp is lit and safe\n");
        self.pr("open", json!({}));
    }

    fn hears_of_the_remarks(&mut self) {
        self.world.the_next_minute_starts();
        let fake = &self.world.fake;
        fake.reviews_a_line_as(COLLEAGUE, PULL_REQUEST, (LAMP, 1), "Say how bright.");
        fake.comments_as(COLLEAGUE, PULL_REQUEST, "Does it burn oil?");
        self.waits_for("Say how bright.");
    }

    fn mends_what_was_remarked(&mut self) {
        self.world.the_next_minute_starts();
        self.commits("the lamp is lit, safe and bright\n");
        self.pr("open", json!({}));
    }

    fn lists_the_remarks(&mut self) {
        let open = self.pr("remarks", json!({}));
        let named = |made: &str| -> String {
            open.lines()
                .filter(|line| line.contains(made))
                .find_map(|line| line.strip_prefix("- ")?.split(':').next())
                .unwrap_or_else(|| panic!("no remark is {made}: {open}"))
                .to_owned()
        };
        self.notes.in_the_thread = named("at lamp.txt:1");
        self.notes.in_a_comment = named("a comment by ada");
    }

    fn answers_in_the_thread(&mut self) {
        let fix = self.world.git(&self.world.tree(), &["rev-parse", "HEAD"]);
        let remark = self.notes.in_the_thread.clone();
        self.pr("answer", json!({"remark": remark, "fixed": fix}));
    }

    fn answers_the_comment(&mut self) {
        let remark = self.notes.in_a_comment.clone();
        let answered = "No, it runs on power.";
        self.pr_until(
            |said| !said.contains("could not be asked to look again"),
            "answer",
            &json!({"remark": remark, "answered": answered}),
        );
    }

    fn hears_of_the_conflict(&mut self) {
        self.world.the_next_minute_starts();
        self.world.colleague_lands("the lamp is dark and green\n");
        self.waits_for("it conflicts with main");
    }

    fn brings_in_the_base(&mut self) {
        self.pr("base", json!({}));
        let left = std::fs::read_to_string(self.world.tree().join(LAMP)).unwrap();
        assert!(left.contains("<<<<<<<"), "{left}");
    }

    fn finishes_the_merge_of_the_base(&mut self) {
        let tree = self.world.tree();
        std::fs::write(tree.join(LAMP), LIT_AT_LAST).unwrap();
        self.world.git(&tree, &["add", LAMP]);
        self.pr("base", json!({}));
    }

    fn opens_with_the_base(&mut self) {
        self.pr("open", json!({}));
    }

    fn hears_that_it_is_ready(&mut self) {
        self.world.the_next_minute_starts();
        self.world.checks_end("SUCCESS");
        self.waits_for("it is ready to merge");
    }

    fn shows(&mut self) {
        self.pr_until(
            |said| said.contains("nothing keeps it from merging"),
            "show",
            &json!({}),
        );
    }

    fn merges(&mut self) {
        self.pr("merge", json!({}));
    }

    fn tidies_up(&mut self) {
        let root = self.world.root();
        self.pr_in(&root, "done", json!({"number": PULL_REQUEST}));
    }
}

fn is_a_second(word: &str) -> bool {
    let second = word.strip_suffix('Z').unwrap_or_default();
    second.len() == 2 && second.parse::<u8>().is_ok()
}

fn without_commits_and_seconds(text: &str) -> String {
    let mut seen: Vec<String> = Vec::new();
    let is_hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
    let mut shown = String::new();
    let mut left = text;
    while let Some(first) = left.chars().next() {
        let end = left.find(|c: char| !c.is_ascii_alphanumeric());
        let (word, after) = left.split_at(end.unwrap_or(left.len()).max(first.len_utf8()));
        left = after;
        if is_a_second(word) {
            shown.push_str("<second>");
            continue;
        }
        if word.len() < SHORTEST_COMMIT || !word.chars().all(is_hex) {
            shown.push_str(word);
            continue;
        }
        let short = &word[..SHORTEST_COMMIT];
        let nth = seen.iter().position(|one| one == short).unwrap_or_else(|| {
            seen.push(short.to_owned());
            seen.len() - 1
        });
        shown.push_str(&format!("<commit {nth}>"));
    }
    shown
}

impl World {
    fn history(&self) -> String {
        let format = "--format=%H %P %T %D %s";
        self.git(&self.root(), &["log", "--all", "--topo-order", format])
    }

    fn reads_all_in(&self, folder: &Path, read: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
        paths.sort();
        for path in paths {
            let name = path.file_name().unwrap().to_str().unwrap();
            if WHAT_A_RETRY_MAY_CHANGE.contains(&name) {
                continue;
            }
            if path.is_dir() {
                self.reads_all_in(&path, read);
            } else {
                let named = path.strip_prefix(&self.dir).unwrap().display().to_string();
                let held = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                read.push(format!("{named}\n{held}"));
            }
        }
    }

    fn stands(&self, notes: &Notes) -> String {
        let root = self.root();
        let mut stands = vec![self.history(), notes.looked.to_string()];
        let tree = self.tree();
        if tree.exists() {
            stands.push(self.git(&tree, &["status", "--porcelain=v2", "--branch"]));
        }
        for file in [LAMP, ".git/HEAD"] {
            stands.push(std::fs::read_to_string(root.join(file)).unwrap());
        }
        let read = [
            test_github::state_in(&self.dir),
            self.fake.origin.join("refs"),
            root.join(".wf"),
            root.join(".git/logs/refs/remotes"),
        ];
        for folder in read {
            self.reads_all_in(&folder, &mut stands);
        }
        let stands = stands.join("\n").replace(self.dir.to_str().unwrap(), "");
        without_commits_and_seconds(&stands)
    }

    fn ended(&self) -> Value {
        let root = self.root();
        let refs = ["for-each-ref", "--format=%(refname)"];
        let fake = &self.fake;
        let of_one = |number: u64| {
            json!({
                "state": fake.pr_file(number, "state"),
                "title": fake.pr_file(number, "title"),
                "body": without_commits_and_seconds(&fake.pr_file(number, "body")),
                "threads": without_commits_and_seconds(&json!(said_in(&fake.list_of(number, "threads"))).to_string()),
                "comments": fake.list_of(number, "comments").iter().map(|one| &one["body"]).collect::<Vec<_>>(),
                "asked to look again": fake.list_of(number, "review_requests"),
            })
        };
        let places = std::fs::read_dir(self.dir.join("place")).unwrap();
        let places = places.map(|place| place.unwrap().file_name().into_string().unwrap());
        json!({
            "lamp": self.git(&fake.origin, &["show", "main:lamp.txt"]),
            "landed": self.git(&fake.origin, &["log", "--format=%s", "main"]).lines().collect::<Vec<_>>(),
            "branches": self.git(&fake.origin, &refs).lines().collect::<Vec<_>>(),
            "refs here": self.git(&root, &refs).lines().collect::<Vec<_>>(),
            "is up to date here": self.git(&root, &["rev-parse", "main"]) == self.git(&fake.origin, &["rev-parse", "main"]),
            "work trees": places.collect::<Vec<_>>(),
            "issue": fake.issue(ISSUE)["state"],
            "said on the issue": fake.comments_on(ISSUE),
            "pull requests": fake.pull_requests().into_iter().map(of_one).collect::<Vec<_>>(),
        })
    }
}

fn said_in(threads: &[Value]) -> Vec<Value> {
    threads
        .iter()
        .map(|thread| {
            let comments = thread["comments"].as_array().unwrap();
            let said: Vec<&Value> = comments.iter().map(|one| &one["body"]).collect();
            json!({"is resolved": thread["isResolved"], "said": said})
        })
        .collect()
}

struct Before {
    world: World,
    notes: Notes,
    asked: usize,
    stood: String,
}

pub struct Plain {
    _dir: tempfile::TempDir,
    befores: Vec<Before>,
    pub asked: Vec<(&'static str, usize)>,
    changed: Vec<usize>,
    pub ended: Value,
}

static PLAIN: Mutex<Weak<Plain>> = Mutex::new(Weak::new());

pub fn plain(served_by: &'static str) -> Arc<Plain> {
    let mut shared = PLAIN.lock().unwrap();
    shared.upgrade().unwrap_or_else(|| {
        let plain = Arc::new(walked_plainly(served_by));
        *shared = Arc::downgrade(&plain);
        plain
    })
}

fn walked_plainly(served_by: &'static str) -> Plain {
    let dir = tempfile::tempdir().unwrap();
    let mut walk = Walk::of(
        World::new(served_by, dir.path().join("w-00000")),
        Notes::default(),
        GoneOnFrom::default(),
    );
    let mut befores = Vec::new();
    let mut asked = Vec::new();
    for (at, (named, _, goes)) in STEPS.iter().enumerate() {
        let before = walk.world.fake.times_asked();
        befores.push(Before {
            stood: walk.world.stands(&walk.notes),
            world: walk.world.copied_to(dir.path().join(format!("b-{at:05}"))),
            notes: walk.notes.clone(),
            asked: before,
        });
        goes(&mut walk);
        asked.push((*named, walk.world.fake.times_asked() - before));
    }
    walk.ends();
    Plain {
        befores,
        asked,
        changed: walk.world.fake.calls_that_changed_something(),
        ended: walk.world.ended(),
        _dir: dir,
    }
}

#[derive(Clone, Copy, Debug)]
struct Fault {
    how: GoesWrong,
    step: usize,
    nth: usize,
}

impl Plain {
    fn goes_on(&self, walk: &mut Walk, step: usize) -> Result<(), String> {
        for (nth, (named, _, goes)) in STEPS.iter().enumerate().skip(step) {
            if nth > step {
                let stood = walk.world.stands(&walk.notes);
                if !walk.gone_on_from.has_no_walk_at(named, &stood) {
                    return Ok(());
                }
            }
            goes(walk);
        }
        let ended = walk.world.ended();
        if ended == self.ended {
            return Ok(());
        }
        Err(format!("{ended:#}"))
    }

    fn with(&self, fault: Fault, gone_on_from: &GoneOnFrom) -> Result<(), String> {
        let Fault { how, step, nth } = fault;
        let before = &self.befores[step];
        let call = before.asked + nth;
        let kind = match how {
            GoesWrong::KillsTheCaller => "k",
            GoesWrong::Refuses => "r",
            GoesWrong::LosesTheAnswer => "l",
        };
        let dir = before.world.dir.with_file_name(format!("{kind}-{call:05}"));
        let world = before.world.copied_to(dir.clone());
        world.fake.goes_wrong(how, call);
        let mut walk = Walk::of(world, before.notes.clone(), gone_on_from.clone());
        let went = catch_unwind(AssertUnwindSafe(|| self.goes_on(&mut walk, step)));
        walk.ends();
        let went_wrong = walk.world.fake.went_wrong(how, call);
        std::fs::remove_dir_all(dir).unwrap();
        let why = match went {
            _ if !went_wrong => String::from("the fault never happened"),
            _ if walk.was_killed != (how == GoesWrong::KillsTheCaller) => {
                format!("the server was killed: {}", walk.was_killed)
            }
            Ok(Ok(())) => return Ok(()),
            Ok(Err(ended)) => ended,
            Err(stopped) if stopped.is::<AnotherWalkGoesOnFromHere>() => return Ok(()),
            Err(_) => String::from("it did not get to the end"),
        };
        let heard = walk.heard.join("\n");
        let named = STEPS[step].0;
        Err(format!(
            "{how:?}, call {nth} of {named}: {why}\nafter\n{heard}"
        ))
    }

    fn wrong_with_each(&self, faults: &[Fault]) -> Vec<String> {
        let gone_on_from = self.gone_on_from();
        let next = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism().map_or(1, NonZero::get);
        std::thread::scope(|scope| {
            let works = || {
                let mut wrong = Vec::new();
                while let Some(fault) = faults.get(next.fetch_add(1, Ordering::Relaxed)) {
                    wrong.extend(self.with(*fault, &gone_on_from).err());
                }
                wrong
            };
            let running: Vec<_> = (0..workers.min(MOST_WORKERS))
                .map(|_| scope.spawn(works))
                .collect();
            let ended = running.into_iter().map(|one| one.join().unwrap());
            ended.flatten().collect()
        })
    }

    fn gone_on_from(&self) -> GoneOnFrom {
        let gone_on_from = GoneOnFrom::default();
        for ((named, _, _), before) in STEPS.iter().zip(&self.befores) {
            gone_on_from.has_no_walk_at(named, &before.stood);
        }
        gone_on_from
    }

    fn at_every_call_it_can_tell_from_another(&self, how: GoesWrong) -> Vec<Fault> {
        let is_like_a_refusal =
            |call| how == GoesWrong::LosesTheAnswer && !self.changed.contains(&call);
        let steps = self.befores.iter().zip(&self.asked).enumerate();
        steps
            .flat_map(|(step, (before, (_, asked)))| {
                (1..=*asked)
                    .filter(move |nth| !is_like_a_refusal(before.asked + nth))
                    .map(move |nth| Fault { how, step, nth })
            })
            .collect()
    }

    pub fn always_ends_the_same_when_github(&self, how: GoesWrong) {
        let faults = self.at_every_call_it_can_tell_from_another(how);
        assert!(!faults.is_empty(), "{how:?} meets no call");
        let wrong = self.wrong_with_each(&faults);
        assert!(
            wrong.is_empty(),
            "the plain walk ends as\n{:#}\nand {} of {} others do not:\n{}",
            self.ended,
            wrong.len(),
            faults.len(),
            wrong.join("\n\n")
        );
    }
}
