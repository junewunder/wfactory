#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use pulls::{Done, Every, Fate, LeftNotes, Part, done, every_merged};
use serde_json::{Value, json};
use wf::{AnswerPart, CheckRecord, Checkout, DefaultBranch, Gh, Starting, Timestamp, ToolFn};

const URL: &str = "https://github.com/o/r.git";
const MERGED_AT: &str = "2026-01-02T03:00:00Z";
const GH: &str = r#"#!/bin/sh
cd 'DIR'
echo "$*" >> calls
number=$(printf '%s\n' "$*" | sed -n 's/.*number=\([0-9]*\).*/\1/p' | tail -n 1)
case "$*" in
  "issue close "*) if [ -f "refuses-close.$3" ]; then echo no >&2; exit 1; fi; echo closed > "closed.$3"; exit 0;;
  "pr edit "*) for given in "$@"; do body=$given; done; printf %s "$body" > sent; [ ! -f refuses-edits ]; exit;;
  "api -X POST repos/o/r/issues "*)
    if [ -f refuses-issues ]; then echo no >&2; exit 1; fi
    filed=$(($(cat filed 2>/dev/null || echo 20) + 1)); echo $filed > filed
    printf %s "${6#title=}" > "title.$filed"; printf %s "${8#body=}" > "body.$filed"
    echo "{\"number\": $filed, \"html_url\": \"https://github.com/o/r/issues/$filed\"}"; exit 0;;
  *"query IssuesSince("*) asked=IssuesSince; if [ -f filed ] && [ -f IssuesSince.filed ]; then asked=IssuesSince.filed; fi;;
  *"query OpenIssues("*) asked=OpenIssues;;
  *"query PullRequestNotes("*) asked=PullRequestNotes;;
  *"query IssueStands("*) if [ -f "closed.$number" ]; then asked=closed; else asked="IssueStands.$number"; fi;;
  *"query PullRequestMerged("*) asked="PullRequestMerged.$number";;
  *"query UsesOfTheHead("*) asked=UsesOfTheHead;;
  *"query MergedOfBranches("*) asked=MergedOfBranches;;
  *"query PullRequestsOfBranch("*"state=MERGED"*) asked=PullRequestsOfBranch;;
esac
if [ ! -f "$asked" ]; then echo "GraphQL: Could not resolve to an issue or pull request with the number of $number." >&2; exit 1; fi
exec cat "$asked"
"#;

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn at() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

fn ran(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = ran(dir, args);
    assert!(ran.status.success(), "{args:?} {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn commits(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", file]);
    git(dir, &["rev-parse", "HEAD"])
}

fn of_repository(repository: Value) -> Value {
    json!({"data": {"repository": repository}})
}

fn issue(state: &str, reopened: Option<&str>) -> Value {
    let reopened: Vec<Value> = reopened.iter().map(|at| json!({"createdAt": at})).collect();
    of_repository(json!({"issueOrPullRequest": {
        "__typename": "Issue", "state": state, "timelineItems": {"nodes": reopened},
    }}))
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        let script = GH.replace("DIR", &dir.path().display().to_string());
        os::write_program(&program, script).unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at()))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World { dir, gh };
        git(world.dir(), &["init", "-q", "--bare", "-b", "main", "hub"]);
        git(world.dir(), &["init", "-q", "-b", "main", "here"]);
        let root = world.root();
        let instead = format!("url.{}.insteadOf", world.hub().display());
        git(&root, &["config", &instead, URL]);
        git(&root, &["remote", "add", "origin", URL]);
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        commits(&root, "first");
        git(&root, &["push", "-q", "-u", "origin", "main"]);
        std::fs::create_dir(world.state_dir()).unwrap();
        world.answers("closed", issue("CLOSED", None));
        world.used_by(json!([]), json!([]));
        world
    }

    fn dir(&self) -> &Path {
        self.dir.path()
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir().canonicalize().unwrap().join(name)
    }

    fn root(&self) -> PathBuf {
        self.at("here")
    }

    fn hub(&self) -> PathBuf {
        self.at("hub")
    }

    fn state_dir(&self) -> PathBuf {
        self.at("state")
    }

    fn answers(&self, asked: &str, answer: Value) {
        std::fs::write(self.at(asked), answer.to_string()).unwrap();
    }

    fn used_by(&self, into: Value, from: Value) {
        self.answers(
            "UsesOfTheHead",
            of_repository(json!({"into": {"nodes": into}, "from": {"nodes": from}})),
        );
    }

    fn tree(&self, branch: &str) -> PathBuf {
        let path = self.at(&format!("tree-{}", branch.replace('/', "-")));
        let shown = path.to_str().unwrap();
        git(
            &self.root(),
            &["worktree", "add", "-q", "-b", branch, shown, "main"],
        );
        path
    }

    fn pushed(&self, branch: &str) -> (PathBuf, String) {
        let tree = self.tree(branch);
        let file = branch.replace('/', "-");
        commits(&tree, &format!("{file}-1"));
        let head = commits(&tree, &format!("{file}-2"));
        git(&tree, &["push", "-q", "-u", "origin", branch]);
        (tree, head)
    }

    fn squashes(&self, branch: &str) {
        let other = self.at("other");
        if !other.exists() {
            git(self.dir(), &["clone", "-q", "hub", "other"]);
        }
        commits(&other, &format!("squashed-{}", branch.replace('/', "-")));
        git(&other, &["push", "-q", "origin", "main"]);
    }

    fn pull_request(&self, number: u64, branch: &str, head: &str, changes: &[(&str, Value)]) {
        let mut one = json!({
            "number": number, "url": format!("https://github.com/o/r/pull/{number}"),
            "state": "MERGED", "mergedAt": MERGED_AT, "body": "", "viewerDidAuthor": true,
            "headRefName": branch, "headRefOid": head, "baseRefName": "main",
            "headRepository": {"nameWithOwner": "o/r", "defaultBranchRef": {"name": "main"}},
            "closingIssuesReferences": {"nodes": []},
        });
        for (field, value) in changes {
            one[*field] = value.clone();
        }
        self.answers(
            &format!("PullRequestMerged.{number}"),
            of_repository(json!({
                "nameWithOwner": "o/r", "defaultBranchRef": {"name": "main"}, "pullRequest": one,
            })),
        );
    }

    fn merged(&self, number: u64, branch: &str, changes: &[(&str, Value)]) -> (PathBuf, String) {
        let (tree, head) = self.pushed(branch);
        self.squashes(branch);
        self.pull_request(number, branch, &head, changes);
        (tree, head)
    }

    fn from<T>(&self, root: &Path, asks: impl FnOnce(&Checkout<'_>) -> T) -> T {
        let state_dir = self.state_dir();
        asks(&Checkout {
            root,
            gh: &self.gh,
            state_dir: &state_dir,
            default_branch: &DefaultBranch::default(),
            session: None,
            record: CheckRecord::none(),
            starting: &Starting::of(lane::Repo::new(root)),
        })
    }

    fn done(&self, number: u64) -> Done {
        self.from(&self.root(), |checkout| {
            done(checkout, LeftNotes::Shown, Some(number))
        })
        .unwrap()
    }

    fn files(&self, number: u64) -> Done {
        self.from(&self.root(), |checkout| {
            done(checkout, LeftNotes::Filed, Some(number))
        })
        .unwrap()
    }

    fn left(&self, body: &str, changes: &[(&str, Value)]) {
        let mut one = vec![("body", json!(body))];
        one.extend(changes.iter().cloned());
        let head = "0".repeat(40);
        self.pull_request(7, "gone", &head, &one);
        let mut merged: Value =
            serde_json::from_slice(&std::fs::read(self.at("PullRequestMerged.7")).unwrap())
                .unwrap();
        merged["data"]["repository"]["viewerPermission"] = json!("WRITE");
        self.answers("PullRequestMerged.7", merged.clone());
        self.answers("PullRequestNotes", merged);
    }

    fn issues(&self, asked: &str, issues: &[Value]) {
        self.answers(
            asked,
            of_repository(json!({"issues": {
                "totalCount": issues.len(), "nodes": issues,
                "pageInfo": {"hasNextPage": false, "endCursor": null},
            }})),
        );
    }

    fn issues_cut(&self, asked: &str) {
        self.answers(
            asked,
            of_repository(json!({"issues": {
                "totalCount": 2400, "nodes": [],
                "pageInfo": {"hasNextPage": true, "endCursor": "more"},
            }})),
        );
    }

    fn filed(&self, number: u64) -> Value {
        let said =
            |what: &str| std::fs::read_to_string(self.at(&format!("{what}.{number}"))).unwrap();
        listed_issue(number, &said("title"), &said("body"))
    }

    fn last_filed(&self) -> Option<String> {
        let last = std::fs::read_to_string(self.at("filed")).ok()?;
        Some(last.trim().to_owned())
    }

    fn sent(&self) -> String {
        std::fs::read_to_string(self.at("sent")).unwrap()
    }

    fn every(&self, yes: bool) -> Every {
        self.from(&self.root(), |checkout| {
            every_merged(checkout, LeftNotes::Shown, yes)
        })
        .unwrap()
    }

    fn has(&self, branch: &str) -> bool {
        has(&self.root(), branch)
    }

    fn hub_has(&self, branch: &str) -> bool {
        has(&self.hub(), branch)
    }

    fn closes(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.at("calls")).unwrap_or_default();
        calls
            .lines()
            .filter(|call| call.starts_with("issue close"))
            .map(str::to_owned)
            .collect()
    }
}

fn listed_issue(number: u64, title: &str, body: &str) -> Value {
    json!({
        "number": number, "url": format!("https://github.com/o/r/issues/{number}"),
        "title": title, "body": body, "state": "OPEN", "viewerDidAuthor": true,
    })
}

fn mark(name: &str) -> String {
    format!("<!-- wf:left-by #7 {name} -->")
}

const TWO_NOTES: &str = "It is on.\n\n<!-- wf:left -->\n\n## Left for later\n\n- Retry the upload <!-- wf:note aaa -->\n  - Why: It needs a clock\n  - Where: `src/send.rs:40`\n- Name the lamp <!-- wf:note bbb -->\n  - Why: It has none\n  - Where: `src/lamp.rs`\n\n<!-- /wf:left -->";

fn has(repository: &Path, branch: &str) -> bool {
    let name = format!("refs/heads/{branch}");
    ran(repository, &["show-ref", "--verify", "--quiet", &name])
        .status
        .success()
}

fn fates(done: &Done) -> Vec<(Part, Fate)> {
    done.lines
        .iter()
        .map(|line| (line.part, line.fate))
        .collect()
}

fn kept(done: &Done, part: Part) -> &pulls::DoneLine {
    done.lines
        .iter()
        .find(|line| line.part == part && line.fate == Fate::Kept)
        .unwrap_or_else(|| panic!("{}", done.human()))
}

#[test]
fn a_squashed_branch_goes_with_its_tree_and_remote_branch_and_a_second_call_has_nothing_to_do() {
    let world = World::new();
    let (tree, head) = world.merged(7, "fix-lamp", &[("body", json!("Closes #5"))]);
    world.answers("IssueStands.5", issue("OPEN", None));
    std::fs::create_dir(tree.join("target")).unwrap();
    std::fs::write(tree.join("target/built"), "built").unwrap();
    let ancestor = ["merge-base", "--is-ancestor", &head, "origin/main"];
    git(&world.root(), &["fetch", "-q", "origin", "main"]);
    assert!(!ran(&world.root(), &ancestor).status.success());

    let done = world.done(7);
    assert_eq!(
        fates(&done),
        [
            (Part::Issue, Fate::Did),
            (Part::WorkTree, Fate::Did),
            (Part::LocalBranch, Fate::Did),
            (Part::RemoteBranch, Fate::Did),
            (Part::Base, Fate::Did),
        ],
        "{}",
        done.human()
    );
    assert!(!tree.exists() && !world.has("fix-lamp") && !world.hub_has("fix-lamp"));
    assert_eq!(
        git(&world.root(), &["rev-parse", "main"]),
        git(&world.hub(), &["rev-parse", "main"])
    );
    assert!(world.root().join("squashed-fix-lamp").exists());
    assert_eq!(
        world.closes(),
        ["issue close 5 --repo o/r --comment #7 was merged into main."]
    );

    let again = world.done(7);
    assert_eq!(again.lines, [], "{}", again.human());
    assert!(again.human().contains("nothing is left to do"));
    assert_eq!(world.closes().len(), 1);
}

#[test]
fn what_was_half_done_by_hand_is_finished() {
    let world = World::new();
    let (tree, _) = world.merged(7, "fix-lamp", &[]);
    std::fs::remove_dir_all(&tree).unwrap();
    git(&world.hub(), &["branch", "-q", "-D", "fix-lamp"]);
    git(&world.root(), &["pull", "-q", "--ff-only"]);
    let done = world.done(7);
    assert_eq!(
        fates(&done),
        [(Part::WorkTree, Fate::Did), (Part::LocalBranch, Fate::Did)],
        "{}",
        done.human()
    );
    assert!(!world.has("fix-lamp"));
}

#[test]
fn a_branch_with_one_more_commit_than_the_pull_request_is_kept_and_the_commit_named() {
    let world = World::new();
    let (tree, _) = world.merged(7, "fix-lamp", &[]);
    let more = commits(&tree, "one-more");
    let done = world.done(7);
    let line = kept(&done, Part::LocalBranch);
    assert!(
        line.what.contains("1 commit") && line.what.contains(&more[..9]),
        "{}",
        line.what
    );
    assert!(world.has("fix-lamp") && tree.join("one-more").exists());
}

#[test]
fn a_remote_branch_pushed_to_since_is_kept_and_its_commit_named() {
    let world = World::new();
    let (tree, head) = world.merged(7, "fix-lamp", &[]);
    let more = commits(&tree, "one-more");
    git(&tree, &["push", "-q"]);
    git(&tree, &["reset", "-q", "--hard", &head]);
    let done = world.done(7);
    let line = kept(&done, Part::RemoteBranch);
    assert!(line.what.contains(&more[..9]), "{}", line.what);
    assert!(world.hub_has("fix-lamp") && !world.has("fix-lamp"));
}

#[test]
fn a_tree_with_uncommitted_or_untracked_files_is_kept_and_they_are_named() {
    let world = World::new();
    let (tree, _) = world.merged(7, "fix-lamp", &[]);
    std::fs::write(tree.join("first"), "changed").unwrap();
    std::fs::write(tree.join("notes"), "new").unwrap();
    let done = world.done(7);
    let line = kept(&done, Part::WorkTree);
    assert!(
        line.what.contains("2 uncommitted files: first, notes"),
        "{}",
        line.what
    );
    assert!(tree.join("notes").exists() && world.has("fix-lamp"));
}

#[test]
fn the_tree_this_is_asked_from_stays_and_the_command_for_later_removes_it() {
    let world = World::new();
    let (tree, head) = world.merged(7, "fix-lamp", &[]);
    world.answers(
        "PullRequestsOfBranch",
        json!({"data": {"head": {"nameWithOwner": "o/r"}, "repository": {"pullRequests": {
            "totalCount": 1, "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": [{"number": 7, "headRepository": {"nameWithOwner": "o/r"}}],
        }}}}),
    );
    let done = world
        .from(&tree, |checkout| done(checkout, LeftNotes::Shown, None))
        .unwrap();
    assert_eq!(done.number, 7);
    let later = kept(&done, Part::WorkTree).later.clone().unwrap();
    assert!(tree.exists() && world.has("fix-lamp"));
    assert!(later.contains(&head), "{later}");
    let ran = Command::new("sh").args(["-c", &later]).output().unwrap();
    assert!(ran.status.success(), "{later}: {ran:?}");
    assert!(!tree.exists() && !world.has("fix-lamp"));
}

#[test]
fn what_the_tree_this_is_asked_from_holds_is_named_and_no_command_removes_it() {
    let world = World::new();
    let (tree, _) = world.merged(7, "fix-lamp", &[]);
    let says = |held: &str| {
        let done = world
            .from(&tree, |checkout| done(checkout, LeftNotes::Shown, Some(7)))
            .unwrap();
        let line = kept(&done, Part::WorkTree);
        assert!(line.what.contains("asked from inside it"), "{}", line.what);
        assert!(line.what.contains(held), "{}", line.what);
        assert_eq!(line.later, None);
        assert!(tree.exists() && world.has("fix-lamp"));
    };
    std::fs::write(tree.join("notes"), "new").unwrap();
    says("1 uncommitted file: notes");
    std::fs::remove_file(tree.join("notes")).unwrap();
    git(&tree, &["update-index", "--skip-worktree", "first"]);
    std::fs::write(tree.join("first"), "changed").unwrap();
    says("not to look at for changes: first");
}

#[test]
fn a_local_branch_with_another_name_than_the_one_it_is_pushed_to_goes_too() {
    for every in [false, true] {
        let world = World::new();
        let tree = world.tree("work");
        let head = commits(&tree, "lamp");
        git(&tree, &["push", "-q", "-u", "origin", "work:fix-lamp"]);
        world.squashes("fix-lamp");
        world.pull_request(7, "fix-lamp", &head, &[]);
        let of_seven = json!({"nodes": [
            {"number": 7, "headRefOid": head, "headRepository": {"nameWithOwner": "o/r"}},
        ]});
        world.answers(
            "MergedOfBranches",
            of_repository(json!({
                "b0": of_seven, "b1": {"nodes": []}, "b2": {"nodes": []},
            })),
        );
        let said = match every {
            true => world.every(true).human(),
            false => world.done(7).human(),
        };
        assert!(!tree.exists() && !world.has("work"), "{said}");
        assert!(!world.hub_has("fix-lamp"), "{said}");
        let calls = std::fs::read_to_string(world.at("calls")).unwrap();
        assert_eq!(calls.contains("b0=fix-lamp -f b1=main -f b2=work"), every);
    }
}

#[test]
fn a_base_is_looked_for_where_its_remote_fetches_from_and_not_where_it_pushes_to() {
    let world = World::new();
    let root = world.root();
    git(&root, &["branch", "-q", "release", "main"]);
    git(&root, &["push", "-q", "-u", "origin", "release"]);
    git(world.dir(), &["init", "-q", "--bare", "fork"]);
    let fork = "https://github.com/me/r.git";
    let instead = format!("url.{}.insteadOf", world.at("fork").display());
    git(&root, &["config", &instead, fork]);
    git(&root, &["config", "remote.origin.pushurl", fork]);
    let (tree, head) = world.pushed("fix-lamp");
    world.squashes("fix-lamp");
    let other = world.at("other");
    git(&other, &["push", "-q", "origin", "main:release"]);
    let of_the_fork = json!({"nameWithOwner": "me/r", "defaultBranchRef": {"name": "main"}});
    world.pull_request(
        7,
        "fix-lamp",
        &head,
        &[
            ("baseRefName", json!("release")),
            ("headRepository", of_the_fork),
        ],
    );
    let done = world.done(7);
    assert!(
        fates(&done).contains(&(Part::Base, Fate::Did)),
        "{}",
        done.human()
    );
    assert_eq!(
        git(&root, &["rev-parse", "release"]),
        git(&world.hub(), &["rev-parse", "release"])
    );
    assert!(!tree.exists() && !has(&world.at("fork"), "fix-lamp"));
}

#[test]
fn a_tree_a_process_works_in_stays() {
    let world = World::new();
    let (tree, _) = world.merged(7, "fix-lamp", &[]);
    let mut works = Command::new("sleep")
        .arg("60")
        .current_dir(&tree)
        .spawn()
        .unwrap();
    let done = world.done(7);
    works.kill().unwrap();
    works.wait().unwrap();
    let line = kept(&done, Part::WorkTree);
    assert!(line.what.contains("works in it"), "{}", line.what);
    assert!(line.later.is_some() && tree.exists() && world.has("fix-lamp"));
}

#[test]
fn trees_and_branches_of_units_are_never_touched() {
    let world = World::new();
    let (tree, head) = world.merged(7, "wf/unit-1", &[]);
    let done = world.done(7);
    assert!(kept(&done, Part::LocalBranch).what.contains("unit"));
    assert!(tree.exists() && world.has("wf/unit-1") && world.hub_has("wf/unit-1"));
    let of_the_lane = world.state_dir().join("work/unit-2-a1");
    let shown = of_the_lane.to_str().unwrap();
    git(
        &world.root(),
        &["worktree", "add", "-q", "-b", "odd", shown, &head],
    );
    git(&of_the_lane, &["push", "-q", "-u", "origin", "odd"]);
    world.pull_request(8, "odd", &head, &[]);
    let done = world.done(8);
    assert!(kept(&done, Part::WorkTree).what.contains("factory"));
    assert!(kept(&done, Part::RemoteBranch).what.contains("factory"));
    assert!(of_the_lane.exists() && world.has("odd") && world.hub_has("odd"));
    commits(&of_the_lane, "more");
    let done = world.done(8);
    assert!(kept(&done, Part::RemoteBranch).what.contains("factory"));
    assert!(world.hub_has("odd"));
    git(&world.root(), &["worktree", "remove", "--force", shown]);
    git(&world.root(), &["branch", "-D", "odd"]);
    world.answers(
        "MergedOfBranches",
        of_repository(json!({"b0": {"nodes": []}})),
    );
    assert_eq!(world.every(true).pull_requests, []);
    assert!(tree.exists() && world.has("wf/unit-1"));
}

fn claimed(tree: &Path, claim: &str) {
    let message = format!("Start it\n\n{claim}");
    let claim = ["commit", "-q", "--allow-empty", "-m", &message];
    git(tree, &claim);
}

#[test]
fn a_branch_a_session_started_is_tidied_up_like_any_other_branch_of_its_own() {
    let by_a_session = "Wf-Claim: o/r#5\nWf-Claimed-By: claude-1 0\nWf-Started-By: ada";
    let by_a_lane = "Wf-Claim: o/r#5\nWf-Claimed-By: lane-1 0";
    let of_another = "Wf-Claim: o/r#6\nWf-Claimed-By: claude-1 0\nWf-Started-By: ada";
    let branch = "wf/o-r-5";
    for (claims, goes) in [
        (&[by_a_session][..], true),
        (&[by_a_session, of_another], true),
        (&[by_a_lane], false),
        (&[by_a_session, by_a_lane], false),
        (&[of_another], false),
    ] {
        let world = World::new();
        let (tree, _) = world.pushed(branch);
        for claim in claims {
            claimed(&tree, claim);
        }
        git(&tree, &["push", "-q", "origin", branch]);
        let head = git(&tree, &["rev-parse", "HEAD"]);
        world.squashes(branch);
        world.pull_request(7, branch, &head, &[]);
        world.answers(
            "MergedOfBranches",
            of_repository(json!({"b0": {"nodes": []}, "b1": {"nodes": [
                {"number": 7, "headRefOid": head, "headRepository": null},
            ]}})),
        );
        let listed = world.every(false).pull_requests;
        assert_eq!(listed.len(), usize::from(goes), "{claims:?}");
        let done = world.done(7);
        assert_eq!(!tree.exists(), goes, "{claims:?}: {}", done.human());
        assert_eq!(!world.has(branch), goes, "{claims:?}: {}", done.human());
        assert_eq!(!world.hub_has(branch), goes, "{claims:?}: {}", done.human());
    }
}

#[test]
fn only_an_open_issue_the_pull_request_closes_is_closed() {
    let world = World::new();
    let linked = json!({"nodes": [
        {"number": 9, "state": "OPEN", "repository": {"nameWithOwner": "o/r"}},
        {"number": 3, "state": "OPEN", "repository": {"nameWithOwner": "o/else"}},
    ]});
    let body = "Closes #5, fixes #6 and resolves #404.\nSee #8. <!-- closes #10 -->";
    world.merged(
        7,
        "fix-lamp",
        &[("body", json!(body)), ("closingIssuesReferences", linked)],
    );
    world.answers("IssueStands.5", issue("OPEN", Some("2026-01-01T00:00:00Z")));
    world.answers("IssueStands.6", issue("OPEN", Some("2026-01-02T04:00:00Z")));
    for number in [8, 9, 10] {
        world.answers(&format!("IssueStands.{number}"), issue("OPEN", None));
    }
    let done = world.done(7);
    let closed: Vec<String> = world
        .closes()
        .iter()
        .map(|call| call.split(' ').nth(2).unwrap().to_owned())
        .collect();
    assert_eq!(closed, ["5", "9"], "{}", done.human());
    let human = done.human();
    assert!(human.contains("#6 was reopened after the merge"), "{human}");
    assert!(human.contains("gh issue close 3 --repo o/else"), "{human}");
    assert!(!done.failed(), "{human}");
}

#[test]
fn every_lists_first_and_does_it_with_yes() {
    let world = World::new();
    let (lamp, lamp_head) = world.merged(7, "fix-lamp", &[("body", json!("Closes #5"))]);
    let (door, door_head) = world.merged(8, "paint-door", &[]);
    let open = world.tree("still-open");
    world.answers("IssueStands.5", issue("OPEN", None));
    std::fs::write(door.join("notes"), "new").unwrap();
    let of = |number: u64, head: &str| json!({"nodes": [{"number": number, "headRefOid": head, "headRepository": {"nameWithOwner": "o/r"}}]});
    world.answers(
        "MergedOfBranches",
        of_repository(json!({
            "b0": of(7, &lamp_head), "b1": {"nodes": []},
            "b2": of(8, &door_head), "b3": {"nodes": []},
        })),
    );
    let refs = |world: &World| {
        let list = |dir: &Path| git(dir, &["for-each-ref"]);
        (list(&world.root()), list(&world.hub()))
    };
    let before = refs(&world);
    let listed = world.every(false);
    assert_eq!(refs(&world), before);
    assert!(lamp.exists() && world.closes().is_empty());
    let human = listed.human();
    for would in [
        "would: close issue #5",
        "would: remove work tree",
        "would: delete branch fix-lamp here",
        "would: delete branch fix-lamp on origin",
        "would: bring branch main here up to origin",
        "1 uncommitted file: notes",
        "Nothing was changed",
    ] {
        assert!(human.contains(would), "{would}: {human}");
    }

    let did = world.every(true);
    assert!(!did.failed(), "{}", did.human());
    assert!(!lamp.exists() && !world.has("fix-lamp") && !world.hub_has("fix-lamp"));
    assert!(door.exists() && world.has("paint-door"));
    assert!(open.exists() && world.has("still-open"));
    assert_eq!(world.closes().len(), 1);
}

#[test]
fn no_branch_of_anyone_else_is_deleted() {
    let world = World::new();
    let (_, head) = world.merged(7, "fix-lamp", &[("viewerDidAuthor", json!(false))]);
    let done = world.done(7);
    assert!(
        kept(&done, Part::RemoteBranch)
            .what
            .contains("another account")
    );
    assert!(world.hub_has("fix-lamp"));

    let fork = json!({"nameWithOwner": "bob/r", "defaultBranchRef": {"name": "trunk"}});
    git(&world.root(), &["branch", "-q", "patch-1", "main"]);
    git(&world.root(), &["push", "-q", "origin", "patch-1"]);
    world.pull_request(8, "patch-1", &head, &[("headRepository", fork)]);
    let done = world.done(8);
    assert_eq!(done.lines, [], "{}", done.human());
    assert!(world.has("patch-1") && world.hub_has("patch-1"));
}

#[test]
fn a_branch_with_another_use_is_kept() {
    let world = World::new();
    let (tree, head) = world.merged(7, "develop", &[]);
    let both_stay = |says: &str| {
        let done = world.done(7);
        let what = &kept(&done, Part::LocalBranch).what;
        assert!(what.contains(says), "{what}");
        assert!(tree.exists() && world.has("develop") && world.hub_has("develop"));
    };
    world.used_by(json!([{"number": 4}]), json!([]));
    both_stay("the base of another pull request, #4");
    world.used_by(
        json!([]),
        json!([{"number": 9, "headRepository": {"nameWithOwner": "o/r"}}]),
    );
    both_stay("#9, which is open");
    world.used_by(json!([]), json!([]));
    let default = json!({"nameWithOwner": "o/r", "defaultBranchRef": {"name": "develop"}});
    world.pull_request(7, "develop", &head, &[("headRepository", default)]);
    both_stay("a default branch");
}

#[test]
fn a_pull_request_that_is_not_merged_is_refused_and_nothing_is_touched() {
    let world = World::new();
    let (tree, head) = world.pushed("fix-lamp");
    world.pull_request(7, "fix-lamp", &head, &[("state", json!("OPEN"))]);
    let refused = world.from(&world.root(), |checkout| {
        done(checkout, LeftNotes::Shown, Some(7))
    });
    assert!(refused.unwrap_err().to_string().contains("not merged"));
    assert!(tree.exists() && world.hub_has("fix-lamp"));
}

#[test]
fn a_base_with_commits_of_its_own_or_a_change_in_the_way_is_left_as_it_is() {
    let world = World::new();
    world.merged(7, "fix-lamp", &[]);
    let in_the_way = world.root().join("squashed-fix-lamp");
    std::fs::write(&in_the_way, "mine").unwrap();
    let done = world.done(7);
    assert!(
        kept(&done, Part::Base)
            .what
            .contains("git does not move it")
    );
    assert_eq!(std::fs::read_to_string(&in_the_way).unwrap(), "mine");
    std::fs::remove_file(&in_the_way).unwrap();
    let own = commits(&world.root(), "mine");
    let done = world.done(7);
    assert!(kept(&done, Part::Base).what.contains(&own[..9]));
    assert_eq!(git(&world.root(), &["rev-parse", "main"]), own);
}

#[test]
fn a_branch_checked_out_in_the_main_checkout_stays_with_a_command_that_ends_it() {
    let world = World::new();
    let (tree, _) = world.merged(7, "fix-lamp", &[]);
    git(
        &world.root(),
        &["worktree", "remove", tree.to_str().unwrap()],
    );
    git(&world.root(), &["switch", "-q", "fix-lamp"]);
    let done = world.done(7);
    let later = kept(&done, Part::WorkTree).later.clone().unwrap();
    assert!(world.has("fix-lamp"));
    let ran = Command::new("sh").args(["-c", &later]).output().unwrap();
    assert!(ran.status.success() && !world.has("fix-lamp"), "{ran:?}");
}

#[test]
fn the_tool_says_what_failed_as_an_error_and_yes_needs_every() {
    let world = World::new();
    let (tree, _) = world.merged(7, "fix-lamp", &[]);
    let ToolFn::WithData(tool) = pulls::tool().call else {
        panic!("the tool needs no unit");
    };
    let asked =
        |arguments: Value| world.from(&world.root(), |checkout| tool.call(checkout, &arguments));
    let refused = asked(json!({"verb": "done", "number": 7, "yes": true}));
    assert!(refused.unwrap_err().contains("yes goes with every"));
    let refused = asked(json!({"verb": "done", "number": 7, "every": true}));
    assert!(refused.unwrap_err().contains("not both"));
    assert!(tree.exists());
    let hook = world.hub().join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    os::write_program(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
    let failed = asked(json!({"verb": "done", "number": 7})).unwrap_err();
    assert!(
        failed.contains("failed: branch fix-lamp on origin")
            && failed.contains("removed work tree"),
        "{failed}"
    );
    std::fs::remove_file(&hook).unwrap();
    let answer = asked(json!({"verb": "done", "number": 7})).unwrap();
    let [AnswerPart::Own(said)] = answer.parts() else {
        panic!("done gives its own words alone: {answer:?}");
    };
    assert!(said.contains("deleted branch fix-lamp on origin"), "{said}");
}

#[test]
fn each_note_is_filed_once_by_whichever_mark_a_later_session_finds() {
    let world = World::new();
    world.left(TWO_NOTES, &[]);
    world.issues("IssuesSince", &[]);
    world.issues("OpenIssues", &[]);
    let done = world.files(7);
    assert_eq!(
        fates(&done),
        [(Part::Note, Fate::Did), (Part::Note, Fate::Did)],
        "{}",
        done.human()
    );
    let first = world.filed(21);
    assert_eq!(first["title"], "Retry the upload");
    let body = first["body"].as_str().unwrap();
    for said in [
        "It needs a clock",
        "`src/send.rs:40`",
        "https://github.com/o/r/pull/7",
    ] {
        assert!(body.contains(said), "{said}: {body}");
    }
    let calls = std::fs::read_to_string(world.at("calls")).unwrap();
    assert!(!calls.contains("label"), "{calls}");
    let settled = world.sent();
    assert!(settled.starts_with("It is on."), "{settled}");
    assert!(
        settled.contains("- Issue: #21") && settled.contains("- Issue: #22"),
        "{settled}"
    );

    world.issues("IssuesSince", &[world.filed(22), first]);
    let without_the_description = world.files(7);
    assert_eq!(
        fates(&without_the_description),
        [(Part::Note, Fate::Kept), (Part::Note, Fate::Kept)]
    );
    assert_eq!(world.sent(), settled);

    world.left(&settled, &[]);
    world.issues("IssuesSince", &[]);
    assert_eq!(world.files(7).lines, []);
    assert_eq!(world.last_filed().as_deref(), Some("22"));
}

#[test]
fn an_edit_that_fails_or_an_issue_github_refuses_is_said_and_the_next_call_goes_on() {
    let world = World::new();
    world.left(TWO_NOTES, &[]);
    world.issues("IssuesSince", &[]);
    world.issues("OpenIssues", &[]);
    std::fs::write(world.at("refuses-issues"), "").unwrap();
    let failed = world.files(7);
    assert!(failed.failed() && world.last_filed().is_none());
    std::fs::remove_file(world.at("refuses-issues")).unwrap();
    std::fs::write(world.at("refuses-edits"), "").unwrap();
    let failed = world.files(7);
    assert!(failed.failed(), "{}", failed.human());
    std::fs::remove_file(world.at("refuses-edits")).unwrap();
    world.issues("IssuesSince", &[world.filed(21), world.filed(22)]);
    let done = world.files(7);
    assert!(!done.failed(), "{}", done.human());
    assert_eq!(world.last_filed().as_deref(), Some("22"));
    assert!(world.sent().contains("- Issue: #22"));
}

#[test]
fn of_two_sessions_that_file_a_note_at_once_the_later_closes_its_own_issue() {
    let world = World::new();
    world.left(TWO_NOTES, &[]);
    world.issues("IssuesSince", &[]);
    world.issues("OpenIssues", &[]);
    world.issues(
        "IssuesSince.filed",
        &[
            listed_issue(22, "Name the lamp", &mark("bbb")),
            listed_issue(21, "Retry the upload", &mark("aaa")),
            listed_issue(19, "Retry the upload", &mark("aaa")),
        ],
    );
    let done = world.files(7);
    let closed = world.closes();
    assert_eq!(closed.len(), 1, "{}", done.human());
    assert!(closed[0].starts_with("issue close 21 "), "{closed:?}");
    let sent = world.sent();
    assert!(
        sent.contains("- Issue: #19") && !sent.contains("#21"),
        "{sent}"
    );
}

#[test]
fn a_double_that_could_not_be_closed_is_named_and_the_next_call_closes_it() {
    let world = World::new();
    world.left(TWO_NOTES, &[]);
    world.issues("IssuesSince", &[]);
    world.issues("OpenIssues", &[]);
    let of_both = [
        listed_issue(22, "Name the lamp", &mark("bbb")),
        listed_issue(21, "Retry the upload", &mark("aaa")),
        listed_issue(19, "Retry the upload", &mark("aaa")),
        listed_issue(18, "Name the lamp", &mark("bbb")),
    ];
    world.issues("IssuesSince.filed", &of_both);
    std::fs::write(world.at("refuses-close.21"), "").unwrap();
    let failed = world.files(7);
    assert!(failed.failed());
    let human = failed.human();
    assert!(
        human.contains("later: gh issue close 21 --repo o/r") && human.contains("closed issue #22"),
        "{human}"
    );
    let settled = world.sent();
    assert!(
        settled.contains("- Issue: #19") && settled.contains("- Issue: #18"),
        "{settled}"
    );

    std::fs::remove_file(world.at("refuses-close.21")).unwrap();
    world.left(&settled, &[]);
    let mut left_open = of_both;
    left_open[0]["state"] = json!("CLOSED");
    world.issues("IssuesSince.filed", &left_open);
    let healed = world.files(7);
    assert_eq!(
        fates(&healed),
        [(Part::Note, Fate::Did)],
        "{}",
        healed.human()
    );
    assert!(
        world
            .closes()
            .last()
            .unwrap()
            .starts_with("issue close 21 ")
    );
    left_open[1]["state"] = json!("CLOSED");
    world.issues("IssuesSince.filed", &left_open);
    assert_eq!(world.files(7).lines, []);
    assert_eq!(world.last_filed().as_deref(), Some("22"));
}

#[test]
fn a_second_listing_that_fails_leaves_what_the_next_call_settles_to_one_open_issue() {
    for the_other_wrote in [None, Some("#19"), Some("#21")] {
        let world = World::new();
        world.left(TWO_NOTES, &[]);
        world.issues("IssuesSince", &[]);
        world.issues("OpenIssues", &[]);
        std::fs::write(world.at("IssuesSince.filed"), "not an answer").unwrap();
        let failed = world.files(7);
        assert!(failed.failed() && failed.human().contains("make the same call again"));
        assert!(world.closes().is_empty() && !world.at("sent").exists());

        if let Some(issue) = the_other_wrote {
            let place = "  - Where: `src/send.rs:40`";
            let written = TWO_NOTES.replace(place, &format!("{place}\n  - Issue: {issue}"));
            world.left(&written, &[]);
        }
        world.issues(
            "IssuesSince.filed",
            &[
                world.filed(22),
                world.filed(21),
                listed_issue(19, "Retry the upload", &mark("aaa")),
            ],
        );
        let healed = world.files(7);
        assert!(!healed.failed(), "{}", healed.human());
        let closed = world.closes();
        assert_eq!(closed.len(), 1, "{closed:?}");
        assert!(closed[0].starts_with("issue close 21 "), "{closed:?}");
        let sent = world.sent();
        assert!(
            sent.contains("- Issue: #19") && sent.contains("- Issue: #22") && !sent.contains("#21"),
            "{sent}"
        );
        assert_eq!(world.last_filed().as_deref(), Some("22"));
    }
}

#[test]
fn an_issue_closed_by_hand_in_favour_of_its_double_leaves_the_double_open() {
    let world = World::new();
    world.left(TWO_NOTES, &[]);
    let mut closed = listed_issue(19, "Retry the upload", &mark("aaa"));
    closed["state"] = json!("CLOSED");
    let open = listed_issue(21, "Retry the upload", &mark("aaa"));
    let lamp = listed_issue(22, "Name the lamp", &mark("bbb"));
    world.issues("IssuesSince", &[lamp, open, closed]);
    let done = world.files(7);
    assert!(world.closes().is_empty(), "{}", done.human());
    assert!(world.sent().contains("- Issue: #21"));
}

#[test]
fn a_list_of_issues_that_was_cut_is_said_and_files_nothing_that_may_be_filed_already() {
    let world = World::new();
    world.left(TWO_NOTES, &[]);
    world.issues("IssuesSince", &[]);
    world.issues_cut("OpenIssues");
    let done = world.files(7);
    let what = &kept(&done, Part::Note).what;
    assert!(
        what.contains("only the newest were compared") && what.contains("of 2400 were read"),
        "{what}"
    );
    assert_eq!(world.last_filed().as_deref(), Some("22"));

    world.issues_cut("IssuesSince");
    let failed = world.files(7);
    assert!(failed.failed());
    assert!(failed.human().contains("2 notes were not filed"));
    assert_eq!(world.last_filed().as_deref(), Some("22"));
    world.left(&world.sent(), &[]);
    let settled = world.files(7);
    assert!(!settled.failed(), "{}", settled.human());
    assert!(
        kept(&settled, Part::Note)
            .what
            .contains("may stand open unseen")
    );
}

#[test]
fn every_lists_the_double_it_would_close_and_the_note_it_would_file() {
    let world = World::new();
    world.merged(7, "fix-lamp", &[]);
    let mut merged: Value =
        serde_json::from_slice(&std::fs::read(world.at("PullRequestMerged.7")).unwrap()).unwrap();
    merged["data"]["repository"]["viewerPermission"] = json!("WRITE");
    merged["data"]["repository"]["pullRequest"]["body"] = json!(TWO_NOTES);
    let head = merged["data"]["repository"]["pullRequest"]["headRefOid"].clone();
    world.answers("PullRequestMerged.7", merged);
    world.answers(
        "MergedOfBranches",
        of_repository(json!({"b0": {"nodes": [
            {"number": 7, "headRefOid": head, "headRepository": {"nameWithOwner": "o/r"}},
        ]}, "b1": {"nodes": []}})),
    );
    let twice = [21, 19].map(|number| listed_issue(number, "Retry the upload", &mark("aaa")));
    world.issues("IssuesSince", &twice);
    let listed = world
        .from(&world.root(), |checkout| {
            every_merged(checkout, LeftNotes::Filed, false)
        })
        .unwrap()
        .human();
    assert!(
        listed.contains("would: close issue #21")
            && listed.contains("would: file the note \"Name the lamp\""),
        "{listed}"
    );
    assert!(world.closes().is_empty() && world.last_filed().is_none());
}

#[test]
fn an_open_issue_with_a_close_title_is_named_and_none_is_filed_for_that_note() {
    let world = World::new();
    world.left(TWO_NOTES, &[]);
    world.issues("IssuesSince", &[]);
    world.issues("OpenIssues", &[listed_issue(5, "Retry uploads", "")]);
    let done = world.files(7);
    let line = kept(&done, Part::Note);
    assert!(
        line.what.contains("Retry the upload")
            && line.what.contains("https://github.com/o/r/issues/5"),
        "{}",
        line.what
    );
    assert_eq!(world.last_filed().as_deref(), Some("21"));
    assert_eq!(world.filed(21)["title"], "Name the lamp");
    assert!(world.sent().contains("- Issue: #5"));
}

#[test]
fn nothing_is_filed_by_default_or_where_the_account_may_not_push_or_from_anothers_words() {
    let world = World::new();
    world.left(TWO_NOTES, &[]);
    let shown = world.done(7);
    assert!(
        shown
            .human()
            .contains("Retry the upload (src/send.rs:40): It needs a clock"),
        "{}",
        shown.human()
    );
    let mut merged: Value =
        serde_json::from_slice(&std::fs::read(world.at("PullRequestMerged.7")).unwrap()).unwrap();
    merged["data"]["repository"]["viewerPermission"] = json!("READ");
    world.answers("PullRequestMerged.7", merged);
    let of_a_contributor = world.files(7);
    let what = &kept(&of_a_contributor, Part::Note).what;
    assert!(what.contains("may not push to o/r"), "{what}");

    world.left(TWO_NOTES, &[("viewerDidAuthor", json!(false))]);
    let of_another = world.files(7).human();
    assert!(
        of_another.contains("another account opened #7")
            && !of_another.contains("Retry the upload"),
        "{of_another}"
    );
    world.left(TWO_NOTES, &[("state", json!("CLOSED"))]);
    let refused = world.from(&world.root(), |checkout| {
        done(checkout, LeftNotes::Filed, Some(7))
    });
    assert!(refused.unwrap_err().to_string().contains("not merged"));
    assert!(world.last_filed().is_none() && !world.at("sent").exists());
}

#[test]
fn keep_an_ignored_file_in_the_way_of_a_fast_forward() {
    let world = World::new();
    world.merged(7, "fix-lamp", &[]);
    std::fs::write(
        world.root().join(".git/info/exclude"),
        "squashed-fix-lamp\n",
    )
    .unwrap();
    let ignored = world.root().join("squashed-fix-lamp");
    std::fs::write(&ignored, "mine").unwrap();
    let before = git(&world.root(), &["rev-parse", "main"]);
    let done = world.done(7);
    assert_eq!(
        std::fs::read_to_string(&ignored).unwrap(),
        "mine",
        "leave the ignored file in place"
    );
    assert_eq!(git(&world.root(), &["rev-parse", "main"]), before);
    assert!(kept(&done, Part::Base).what.contains("squashed-fix-lamp"));
}
