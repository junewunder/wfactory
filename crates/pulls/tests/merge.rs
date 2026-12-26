#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use pulls::{MergeMethod, MergeOutcome, Merging, Which, merge};
use serde_json::{Value, json};
use wf::{CheckRecord, Checkout, Gh, Starting, Timestamp, ToolFn};

const STANDS: &str = "PullRequestMerging";
const SHOWN: &str = "PullRequestShown";
const REQUIRED: &str = "RequiredChecks";
const REPOSITORY: &str = "RepositoryAsks";
const BRANCH_RULES: &str = "RulesOfTheBranch";
const OF_BRANCH: &str = "PullRequestsOfBranch";
const VIEWED: &str = "viewed";
const PROTECTED: &str = "protected";
const COMPARED: &str = "compared";
const URL: &str = "https://github.com/o/r/pull/7";
const BASE_MOVED: &str = "GraphQL: Base branch was modified. Review and try the merge again.";
const CANNOT_BE_MADE: &str =
    "X Pull request #7 is not mergeable: the merge commit cannot be cleanly created.";
const POLICY: &str = "X Pull request #7 is not mergeable: the base branch policy prohibits the merge.\nTo use administrator privileges to immediately merge the pull request, add the `--admin` flag.";
const ANY: Merging = Merging::BySessions {
    which: Which::All,
    if_several_methods: MergeMethod::Squash,
};
const CLEAR: Merging = Merging::BySessions {
    which: Which::WithNothingInTheWay,
    if_several_methods: MergeMethod::Squash,
};

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn at() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

fn of_repository(repository: Value) -> Value {
    json!({"data": {"viewer": {"login": "ada"}, "repository": repository}})
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn merged_as(commit: &str) -> Value {
    json!({"state": "MERGED", "mergeCommit": {"oid": commit}})
}

fn failed_check(required: bool) -> Value {
    let check = json!({
        "__typename": "CheckRun", "id": "build", "name": "build", "startedAt": null, "conclusion": "FAILURE",
        "status": "COMPLETED", "detailsUrl": null, "isRequired": required,
        "checkSuite": {"app": null, "workflowRun": null},
    });
    json!({"commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": page(&[check])}}}]}})
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\nasked=unknown\nfor query in {STANDS} {SHOWN} {OF_BRANCH} {REQUIRED} {REPOSITORY} {BRANCH_RULES}; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\ncase \"$*\" in *state=MERGED*) asked=$asked.merged;; esac\ncase \"$*\" in\n  *compare/main...*) asked={COMPARED};;\n  *branches/main*) asked={PROTECTED};;\n  *'--jq .state') asked=state;;\n  'pr view'*) asked={VIEWED};;\n  'pr merge'*)\n    echo \"$*\" >> merges\n    after=after.$(wc -l < merges | tr -d ' ')\n    [ -d \"$after\" ] || after=after\n    cp \"$after\"/live/* .\n    cat \"$after/stderr\" >&2\n    exit \"$(cat \"$after/code\")\";;\nesac\nif [ ! -f \"$asked\" ]; then echo \"no answer to $*\" >&2; exit 1; fi\nexec cat \"$asked\"\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at()))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World { dir, gh };
        world.git(&["init", "-q", "-b", "fix-lamp"]);
        world.stands(json!({}));
        world.allows(&["MERGE", "SQUASH", "REBASE"]);
        world.answers(
            REQUIRED,
            &of_repository(
                json!({"pullRequest": {"baseRef": {"refUpdateRule": null, "rules": page(&[])}}}),
            ),
        );
        world.answers(
            PROTECTED,
            &json!({"protected": false, "protection": {"enabled": false}}),
        );
        std::fs::write(world.root().join(COMPARED), "behind\n").unwrap();
        world
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn commits(&self) {
        self.git(&["commit", "-q", "--allow-empty", "-m", "more"]);
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = Command::new("git")
            .arg("-C")
            .arg(self.root())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn answers(&self, asked: &str, answer: &Value) {
        std::fs::write(self.root().join(asked), answer.to_string()).unwrap();
    }

    fn stands(&self, changes: Value) {
        self.stands_in(self.root(), &changes);
    }

    fn stands_in(&self, folder: &Path, changes: &Value) {
        let mut stands = json!({
            "id": "PR_7", "number": 7, "url": URL, "title": "Fix the lamp", "body": "",
            "state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "reviewDecision": null, "headRefOid": "c1", "headRefName": "fix-lamp", "baseRefName": "main", "baseRef": null,
            "author": {"__typename": "User", "login": "ada"},
            "reviewRequests": page(&[]), "latestOpinionatedReviews": page(&[]), "reviewThreads": page(&[]),
            "commits": {"nodes": []},
            "isInMergeQueue": false, "mergeCommit": null, "autoMergeRequest": null,
        });
        for (field, value) in changes.as_object().unwrap() {
            stands[field] = value.clone();
        }
        let answer = of_repository(json!({"pullRequest": stands})).to_string();
        for query in [STANDS, SHOWN] {
            std::fs::write(folder.join(query), &answer).unwrap();
        }
        std::fs::write(folder.join(VIEWED), stands.to_string()).unwrap();
        std::fs::write(folder.join("state"), stands["state"].as_str().unwrap()).unwrap();
    }

    fn a_merge_leaves(&self, which: &str, code: u8, stderr: &str, changes: Value) {
        let after = self.root().join(which);
        std::fs::create_dir_all(after.join("live")).unwrap();
        self.stands_in(&after.join("live"), &changes);
        std::fs::write(after.join("stderr"), stderr).unwrap();
        std::fs::write(after.join("code"), code.to_string()).unwrap();
    }

    fn allows(&self, methods: &[&str]) {
        let allowed = |method: &str| methods.contains(&method);
        let branch = json!({"name": "main", "target": {"oid": "b1"}});
        self.answers(
            REPOSITORY,
            &of_repository(json!({
                "nameWithOwner": "o/r", "url": "https://github.com/o/r",
                "mergeCommitAllowed": allowed("MERGE"), "squashMergeAllowed": allowed("SQUASH"),
                "rebaseMergeAllowed": allowed("REBASE"), "webCommitSignoffRequired": false,
                "defaultBranchRef": branch, "ref": branch,
            })),
        );
        self.answers(
            BRANCH_RULES,
            &of_repository(json!({"ref": {"refUpdateRule": null, "rules": page(&[])}})),
        );
    }

    fn checkout_with<T>(&self, call: impl FnOnce(&Checkout<'_>) -> T) -> T {
        call(&Checkout {
            root: self.root(),
            gh: &self.gh,
            state_dir: &self.root().join("state-dir"),
            default_branch: &wf::DefaultBranch::default(),
            session: None,
            record: CheckRecord::none(),
            starting: &Starting::of(lane::Repo::new(self.root())),
        })
    }

    fn asked(&self, merging: Merging) -> Result<MergeOutcome, String> {
        self.checkout_with(|checkout| merge(checkout, merging, Some(7)))
            .map_err(|error| format!("{error:#}"))
    }

    fn shows(&self) {
        let ToolFn::WithData(tool) = pulls::tool().call else {
            panic!("the tool holds how the factory merges");
        };
        self.checkout_with(|checkout| tool.call(checkout, &json!({"verb": "show", "number": 7})))
            .unwrap();
    }

    fn merges(&self) -> Vec<String> {
        let merges = std::fs::read_to_string(self.root().join("merges")).unwrap_or_default();
        merges.lines().map(str::to_owned).collect()
    }
}

fn landed(commit: &str, already: bool) -> Result<MergeOutcome, String> {
    Ok(MergeOutcome::Merged {
        number: 7,
        url: URL.to_owned(),
        commit: commit.to_owned(),
        base: String::from("main"),
        already,
    })
}

#[test]
fn by_default_the_person_merges_and_gets_the_command() {
    let world = World::new();
    world.allows(&["REBASE"]);
    let refused = world.asked(Merging::ByThePerson).unwrap_err();
    assert!(
        refused.ends_with(&format!(
            "gh pr merge {URL} --rebase --match-head-commit c1"
        )),
        "{refused}"
    );
    assert!(world.merges().is_empty());
}

#[test]
fn merged_is_said_with_the_commit_on_the_base() {
    let world = World::new();
    world.a_merge_leaves("after", 0, "", merged_as("m1"));
    let ended = world.asked(CLEAR);
    assert_eq!(ended, landed("m1", false));
    assert_eq!(
        ended.unwrap().human(),
        format!("#7 is merged: m1 is on main. {URL}")
    );
    assert_eq!(
        world.merges(),
        ["pr merge 7 --squash --match-head-commit c1"]
    );
}

#[test]
fn an_exit_code_of_zero_is_not_taken_for_a_merge() {
    let world = World::new();
    world.a_merge_leaves("after", 0, "", json!({}));
    let refused = world.asked(ANY).unwrap_err();
    assert!(
        refused.contains("cannot be said to be merged")
            && refused.contains("neither merged with a commit nor queued"),
        "{refused}"
    );
}

#[test]
fn a_failed_command_whose_merge_went_through_is_merged() {
    let world = World::new();
    world.a_merge_leaves("after", 1, "unexpected EOF", merged_as("m1"));
    assert_eq!(world.asked(ANY), landed("m1", false));
}

#[test]
fn a_merge_commit_that_the_base_does_not_hold_is_not_called_merged() {
    for compared in ["diverged\n", "ahead\n"] {
        let world = World::new();
        world.a_merge_leaves("after", 0, "", merged_as("m1"));
        std::fs::write(world.root().join(COMPARED), compared).unwrap();
        let refused = world.asked(ANY).unwrap_err();
        assert!(
            refused.contains("main does not hold that commit"),
            "{refused}"
        );
    }
}

#[test]
fn a_base_that_has_just_moved_is_tried_again() {
    let world = World::new();
    world.a_merge_leaves("after.1", 1, BASE_MOVED, json!({"mergeable": "UNKNOWN"}));
    world.a_merge_leaves("after.2", 0, "", merged_as("m1"));
    assert_eq!(world.asked(ANY), landed("m1", false));
    assert_eq!(world.merges().len(), 2);
}

#[test]
fn a_pull_request_github_has_not_judged_yet_is_looked_at_again_and_not_merged_blind() {
    let world = World::new();
    world.stands(json!({"mergeable": "UNKNOWN"}));
    let refused = world.asked(CLEAR).unwrap_err();
    assert!(refused.contains("has not worked out yet"), "{refused}");
    assert!(world.merges().is_empty());
}

#[test]
fn a_conflict_is_not_tried_again() {
    let world = World::new();
    world.a_merge_leaves(
        "after",
        1,
        CANNOT_BE_MADE,
        json!({"mergeable": "CONFLICTING"}),
    );
    let refused = world.asked(ANY).unwrap_err();
    assert!(refused.contains("conflicts with main"), "{refused}");
    assert_eq!(world.merges().len(), 1);
}

#[test]
fn a_queued_merge_names_a_command_that_waits_for_it() {
    for queued in [
        json!({"isInMergeQueue": true}),
        json!({"autoMergeRequest": {"enabledAt": "2026-01-02T03:04:05Z"}}),
    ] {
        let world = World::new();
        world.a_merge_leaves("after", 0, "", queued);
        let MergeOutcome::Queued { wait_with, .. } = world.asked(ANY).unwrap() else {
            panic!("a merge that waits is queued");
        };
        assert!(matches!(world.asked(ANY), Ok(MergeOutcome::Queued { .. })));
        assert_eq!(world.merges().len(), 1);

        world.stands(merged_as("m1"));
        let path = std::env::var("PATH").unwrap();
        let waited = Command::new("sh")
            .args(["-c", &format!("sleep() {{ exit 9; }}\n{wait_with}")])
            .env("PATH", format!("{}:{path}", world.root().display()))
            .status()
            .unwrap();
        assert!(waited.success());
        assert_eq!(world.asked(ANY), landed("m1", true));
    }
}

#[test]
fn a_commit_pushed_since_the_last_show_stops_the_merge_until_it_was_shown() {
    let world = World::new();
    world.shows();
    let pushed = json!({"headRefOid": "c2"});
    world.stands(pushed);
    let mut merged = merged_as("m1");
    merged["headRefOid"] = json!("c2");
    world.a_merge_leaves("after", 0, "", merged);
    let refused = world.asked(ANY).unwrap_err();
    assert!(
        refused.contains("went from c1 to c2") && refused.contains("last shown"),
        "{refused}"
    );
    assert!(world.merges().is_empty());
    world.shows();
    assert_eq!(world.asked(ANY), landed("m1", false));
}

#[test]
fn a_commit_pushed_while_it_merges_stops_the_merge() {
    let world = World::new();
    let moved = json!({"headRefOid": "c2"});
    world.a_merge_leaves("after", 1, "head moved", moved);
    let refused = world.asked(ANY).unwrap_err();
    assert!(refused.contains("while it was being merged"), "{refused}");
    assert_eq!(world.merges().len(), 1);
}

#[test]
fn the_method_is_the_only_one_allowed_or_else_the_factorys() {
    for (allowed, used) in [
        (&["MERGE"][..], "--merge"),
        (&["MERGE", "SQUASH"], "--squash"),
    ] {
        let world = World::new();
        world.allows(allowed);
        world.a_merge_leaves("after", 0, "", merged_as("m1"));
        assert_eq!(world.asked(ANY), landed("m1", false));
        assert!(world.merges()[0].contains(used), "{:?}", world.merges());
    }
    let world = World::new();
    world.allows(&["MERGE", "REBASE"]);
    let refused = world.asked(ANY).unwrap_err();
    assert!(
        refused.contains("allows only merge commit and rebase"),
        "{refused}"
    );
    assert!(world.merges().is_empty());
}

#[test]
fn one_merged_already_gives_its_commit_whoever_merges() {
    for merging in [Merging::ByThePerson, CLEAR, ANY] {
        let world = World::new();
        world.stands(merged_as("m1"));
        assert_eq!(world.asked(merging), landed("m1", true));
        assert!(world.merges().is_empty());
    }
}

#[test]
fn asked_again_without_a_number_it_finds_the_one_that_merged_this_very_commit() {
    let world = World::new();
    world.commits();
    let ended_at = |head: &str| json!({"number": 7, "headRefOid": head, "headRepository": {"nameWithOwner": "o/r"}});
    let of_the_branch = |found: &[Value]| json!({"data": {"head": {"nameWithOwner": "o/r"}, "repository": {"pullRequests": page(found)}}});
    let merged = format!("{OF_BRANCH}.merged");
    world.answers(OF_BRANCH, &of_the_branch(&[]));
    world.answers(&merged, &of_the_branch(&[ended_at(&world.head())]));
    world.stands(merged_as("m1"));
    let asked = || {
        world
            .checkout_with(|checkout| merge(checkout, ANY, None))
            .map_err(|error| format!("{error:#}"))
    };
    assert_eq!(asked(), landed("m1", true));

    world.commits();
    let refused = asked().unwrap_err();
    assert!(refused.contains("no open pull request"), "{refused}");
    assert!(world.merges().is_empty());
}

#[test]
fn nothing_goes_past_a_failed_required_check() {
    let world = World::new();
    world.a_merge_leaves("after", 0, "", merged_as("m1"));
    world.stands(failed_check(true));
    let refused = world.asked(ANY).unwrap_err();
    assert!(refused.contains("the check build failed"), "{refused}");
    assert!(world.merges().is_empty());

    world.stands(json!({}));
    world.a_merge_leaves("after", 1, POLICY, json!({}));
    let refused = world.asked(ANY).unwrap_err();
    assert!(
        refused.contains("policy prohibits the merge") && !refused.contains("--admin"),
        "{refused}"
    );
}

#[test]
fn a_factory_may_allow_only_those_with_nothing_in_the_way() {
    let world = World::new();
    world.stands(json!({"latestOpinionatedReviews": page(&[json!({
        "state": "CHANGES_REQUESTED", "url": URL,
        "author": {"__typename": "User", "login": "bob"}, "commit": {"oid": "c1"},
    })])}));
    world.a_merge_leaves("after", 0, "", merged_as("m1"));
    let refused = world.asked(CLEAR).unwrap_err();
    assert!(refused.contains("bob asked for changes"), "{refused}");
    assert!(world.merges().is_empty());
    assert_eq!(world.asked(ANY), landed("m1", false));
}
