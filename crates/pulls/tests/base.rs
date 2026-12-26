#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use pulls::{BaseTold, base_undone, bring_in_base};
use serde_json::{Value, json};
use wf::{
    AnswerPart, CheckRecord, Checkout, DefaultBranch, Gh, Resolver, Starting, Timestamp, ToolFn,
    WordsFrom,
};

const REPOSITORY: &str = "RepositoryAsks";
const BRANCH_RULES: &str = "RulesOfTheBranch";
const OF_BRANCH: &str = "PullRequestsOfBranch";
const OF_COMMITS: &str = "PullRequestsOfCommits";
const LAMP: &str = "lamp.txt";
const LIST: &str = "list.txt";

fn at() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(["-c", "user.name=ada", "-c", "user.email=ada@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{args:?} {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn commit(dir: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
    lands_on: DefaultBranch,
}

fn page(nodes: Value) -> Value {
    json!({"totalCount": nodes.as_array().unwrap().len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn of_repository(repository: Value) -> Value {
    json!({"data": {"repository": repository}})
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let (origin, here) = (dir.path().join("origin"), dir.path().join("here"));
        std::fs::create_dir(&origin).unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        commit(&origin, LAMP, "dark\n", "Start");
        commit(&origin, LIST, "one\n", "List");
        git(&origin, &["branch", "release"]);
        git(dir.path(), &["clone", "-q", "origin", "here"]);
        git(&here, &["config", "user.name", "ada"]);
        git(&here, &["config", "user.email", "ada@example.com"]);
        let github = "https://github.com/o/r.git";
        git(&here, &["remote", "set-url", "--push", "origin", github]);
        git(&here, &["switch", "-q", "-c", "fix-lamp"]);
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\nasked=protected\nfor query in {REPOSITORY} {BRANCH_RULES} {OF_BRANCH} {OF_COMMITS} Writers; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\necho \"$asked\" >> calls\nif [ ! -f \"$asked\" ]; then echo \"no answer to $asked\" >&2; exit 1; fi\nexec cat \"$asked\"\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at()))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World {
            dir,
            gh,
            lands_on: DefaultBranch {
                remote: String::from("origin"),
                name: String::from("main"),
                ..DefaultBranch::default()
            },
        };
        world.merges_by(true, true);
        world.answers(
            BRANCH_RULES,
            of_repository(json!({"ref": {"refUpdateRule": null, "rules": page(json!([]))}})),
        );
        world.answers(
            "protected",
            json!({"protected": false, "protection": {"enabled": false}}),
        );
        world.open_into(&[]);
        world
    }

    fn answers(&self, asked: &str, answer: Value) {
        std::fs::write(self.dir.path().join(asked), answer.to_string()).unwrap();
    }

    fn says_nothing_to(&self, asked: &str) {
        std::fs::remove_file(self.dir.path().join(asked)).unwrap();
    }

    fn merges_by(&self, merge: bool, squash: bool) {
        self.answers(
            REPOSITORY,
            of_repository(json!({
                "nameWithOwner": "o/r", "url": "https://github.com/o/r",
                "mergeCommitAllowed": merge, "squashMergeAllowed": squash, "rebaseMergeAllowed": true,
                "webCommitSignoffRequired": false, "defaultBranchRef": null, "ref": null,
            })),
        );
    }

    fn open_into(&self, bases: &[&str]) {
        let nodes: Vec<Value> = (7..)
            .zip(bases)
            .map(|(number, base)| {
                json!({"number": number, "baseRefName": base, "headRepository": {"nameWithOwner": "o/r"}})
            })
            .collect();
        self.answers(
            OF_BRANCH,
            json!({"data": {"head": {"nameWithOwner": "o/r"}, "repository": {"pullRequests": page(json!(nodes))}}}),
        );
    }

    fn origin(&self) -> PathBuf {
        self.dir.path().join("origin")
    }

    fn here(&self) -> PathBuf {
        self.dir.path().join("here")
    }

    fn head(&self) -> String {
        git(&self.here(), &["rev-parse", "HEAD"])
    }

    fn calls(&self) -> usize {
        let calls = std::fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
        calls.lines().count()
    }

    fn on_the_checkout<T>(&self, call: impl FnOnce(&Checkout<'_>) -> T) -> T {
        call(&Checkout {
            root: &self.here(),
            gh: &self.gh,
            state_dir: &self.dir.path().join("state"),
            default_branch: &self.lands_on,
            session: None,
            record: CheckRecord::none(),
            starting: &Starting::of(lane::Repo::new(self.here())),
        })
    }

    fn call(&self, branch: Option<&str>) -> Result<BaseTold, String> {
        self.on_the_checkout(|checkout| bring_in_base(checkout, branch))
            .map_err(|error| format!("{error:#}"))
    }

    fn conflicts(&self) -> String {
        commit(
            &self.origin(),
            LAMP,
            "bright\n",
            "Make the lamp bright\n\nPeople could not see it.",
        );
        commit(&self.here(), LAMP, "dim\n", "Dim it");
        git(&self.origin(), &["rev-parse", "--short", "HEAD"])
    }

    fn merged_the_commit(&self, commit: &str) {
        let merged = json!({"id": "PR_3", "number": 3, "title": "A brighter lamp", "url": "https://github.com/o/r/pull/3", "state": "MERGED", "baseRefName": "main"});
        let open = json!({"id": "PR_4", "number": 4, "title": "Not merged", "url": "https://github.com/o/r/pull/4", "state": "OPEN", "baseRefName": "main"});
        let mut repository = json!({});
        repository[format!("c{commit}")] =
            json!({"associatedPullRequests": {"nodes": [open, merged]}});
        self.answers(OF_COMMITS, of_repository(repository));
    }
}

#[test]
fn a_file_left_names_the_bases_commit_with_its_title_and_pull_request() {
    let world = World::new();
    let commit = world.conflicts();
    world.merged_the_commit(&commit);
    let said = world.call(None).unwrap().human();
    assert!(
        said.contains(&format!(
            "- lamp.txt\n  The base's commits that changed it since the two parted, newest first:\n  - {commit} Make the lamp bright (pull request #3 \"A brighter lamp\" https://github.com/o/r/pull/3)\n      People could not see it."
        )),
        "{said}"
    );
    let asked = world.calls();
    let refused = world.call(None).unwrap_err();
    assert!(
        refused.contains("lamp.txt: conflict markers at lines 1, 3, 5"),
        "{refused}"
    );
    std::fs::write(world.here().join(LAMP), "both\n").unwrap();
    let finished = world.call(None).unwrap().human();
    assert!(finished.contains("Nothing was pushed"), "{finished}");
    assert_eq!(world.calls(), asked, "finishing asks GitHub nothing");
}

#[test]
fn a_title_of_an_account_the_factory_does_not_read_is_left_out() {
    let mut world = World::new();
    world.gh.words_from = WordsFrom::Nobody;
    let commit = world.conflicts();
    world.merged_the_commit(&commit);
    world.answers(
        "Writers",
        json!({"data": {"viewer": {"__typename": "User", "login": "ada"}, "nodes": []}}),
    );
    let said = world.call(None).unwrap().human();
    assert!(said.contains("(pull request #3 https://"), "{said}");
    assert!(!said.contains("A brighter lamp"), "{said}");
}

#[test]
fn a_repository_that_merges_only_by_rebasing_is_named_so_and_nothing_is_done() {
    let world = World::new();
    world.conflicts();
    world.merges_by(false, false);
    let before = world.head();
    let refused = world.call(None).unwrap_err();
    assert!(refused.contains("asks for rebased branches"), "{refused}");
    assert_eq!(world.head(), before);
    assert_eq!(git(&world.here(), &["status", "--porcelain"]), "");
    let fetched = git(&world.here(), &["rev-parse", "origin/main"]);
    assert_ne!(fetched, git(&world.origin(), &["rev-parse", "main"]));

    world.merges_by(true, false);
    let protection = json!({
        "requiredApprovingReviewCount": 0, "requiredStatusCheckContexts": [], "requiresCodeOwnerReviews": false,
        "requiresConversationResolution": false, "requiresLinearHistory": true, "requiresSignatures": false,
    });
    world.answers(
        BRANCH_RULES,
        of_repository(json!({"ref": {"refUpdateRule": protection, "rules": page(json!([]))}})),
    );
    assert!(world.call(None).unwrap_err().contains("rebased branches"));
    world.merges_by(true, true);
    world.call(None).unwrap();
}

#[test]
fn what_github_does_not_say_is_told_and_does_not_stop_a_merge_whose_base_is_named() {
    let world = World::new();
    world.conflicts();
    for asked in [REPOSITORY, OF_BRANCH] {
        world.says_nothing_to(asked);
    }
    let refused = world.call(None).unwrap_err();
    assert!(refused.contains("so name it"), "{refused}");
    let said = world.call(Some("main")).unwrap().human();
    assert!(
        said.contains("Note: whether this repository asks for rebased branches could not be read"),
        "{said}"
    );
    assert!(
        said.contains("Note: the pull requests of the base's commits could not be read"),
        "{said}"
    );
}

#[test]
fn the_base_is_that_of_the_open_pull_request_before_that_of_the_factory() {
    let world = World::new();
    commit(&world.here(), "mine.txt", "mine\n", "Mine");
    commit(&world.origin(), LAMP, "bright\n", "Only on main");
    git(&world.origin(), &["switch", "-q", "release"]);
    commit(&world.origin(), LIST, "two\n", "Only on release");
    world.open_into(&["release"]);
    let told = world.call(None).unwrap();
    assert_eq!(told.merge.base, "origin/release");
    let read = |file: &str| std::fs::read_to_string(world.here().join(file)).unwrap();
    assert_eq!((read(LAMP), read(LIST)), ("dark\n".into(), "two\n".into()));
    world.open_into(&["release", "main"]);
    let refused = world.call(None).unwrap_err();
    assert!(refused.contains("into several: main, release"), "{refused}");
    git(&world.here(), &["switch", "-q", "main"]);
    world.open_into(&[]);
    assert!(world.call(None).unwrap_err().contains("the base itself"));
}

#[test]
fn the_tool_settles_with_the_factorys_resolvers_and_undoes_the_merge() {
    let mut world = World::new();
    world.lands_on.resolvers = vec![Resolver::writes_again(
        "lamp again",
        LAMP,
        "sh",
        ["-c", "echo written > lamp.txt"],
    )];
    world.conflicts();
    let before = world.head();
    let ToolFn::WithData(tool) = pulls::tool().call else {
        panic!("the tool needs no unit");
    };
    let answer = world
        .on_the_checkout(|checkout| tool.call(checkout, &json!({"verb": "base"})))
        .unwrap();
    let [AnswerPart::Own(said)] = answer.parts() else {
        panic!("base gives its own words alone: {answer:?}")
    };
    assert!(
        said.contains("Settled by the factory: lamp.txt (by lamp again)"),
        "{said}"
    );
    assert_ne!(world.head(), before);
    let undone = world.on_the_checkout(base_undone).unwrap();
    assert_eq!(undone.commit, before);
    assert_eq!(world.head(), before);
    let both = json!({"verb": "base", "undo": true, "branch": "main"});
    assert!(
        world
            .on_the_checkout(|checkout| tool.call(checkout, &both))
            .is_err()
    );
}
