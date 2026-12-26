#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use lane::Clock;
use pulls::{Ended, Wait, Waited, What, waited};
use serde_json::{Value, json};
use wf::{CheckRecord, Checkout, Gh, SignedDuration, Starting, Timestamp};

const SHOWN: &str = "PullRequestShown";
const REQUIRED: &str = "RequiredChecks";
const REMARKS: &str = "Remarks";
const LIMITED: &str = "limited";
const RATE_LIMIT: &str = "rate_limit";
const BRANCH: &str = "fix-lamp";
const HOUR: SignedDuration = SignedDuration::from_hours(1);

struct World {
    dir: tempfile::TempDir,
    clock: Arc<lane::VirtualClock>,
    gh: Gh,
}

fn began() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

fn minutes(minutes: i64) -> SignedDuration {
    SignedDuration::from_mins(minutes)
}

fn write(root: &Path, name: &str, answer: &Value) {
    std::fs::write(root.join(name), answer.to_string()).unwrap();
}

fn shows(root: &Path, changes: &[(&str, Value)]) {
    let mut pull_request = json!({
        "id": "PR_7", "number": 7, "url": "https://github.com/o/r/pull/7", "title": "Fix the lamp", "body": "",
        "state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
        "reviewDecision": null, "headRefOid": "c1", "headRefName": BRANCH, "baseRefName": "main", "baseRef": null,
        "author": user("ada"), "reviewRequests": page(&[]), "latestOpinionatedReviews": page(&[]),
        "reviewThreads": page(&[]), "commits": checks(&[check("build", None)]),
    });
    for (field, value) in changes {
        pull_request[*field] = value.clone();
    }
    write(
        root,
        SHOWN,
        &json!({"data": {"viewer": {"login": "ada"}, "repository": {"pullRequest": pull_request}}}),
    );
}

fn says(root: &Path, comments: &[Value]) {
    write(
        root,
        REMARKS,
        &json!({"data": {"repository": {"pullRequest": {
            "id": "PR_7", "isCrossRepository": false, "reviews": page(&[]),
            "comments": page(comments), "reviewThreads": page(&[]),
        }}}}),
    );
}

fn user(login: &str) -> Value {
    json!({"__typename": "User", "login": login})
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn checks(checks: &[Value]) -> Value {
    json!({"nodes": [{"commit": {"statusCheckRollup": {"contexts": page(checks)}}}]})
}

fn run(id: &str, name: &str, ended: Option<&str>) -> Value {
    json!({
        "__typename": "CheckRun", "id": id, "name": name, "startedAt": "2026-01-02T03:04:05Z",
        "conclusion": ended, "status": if ended.is_some() { "COMPLETED" } else { "IN_PROGRESS" },
        "detailsUrl": null, "isRequired": false,
        "checkSuite": {"app": {"slug": "ci"}, "workflowRun": null},
    })
}

fn check(name: &str, ended: Option<&str>) -> Value {
    run(name, name, ended)
}

fn comment(id: &str, by: &str) -> Value {
    json!({
        "id": id, "url": format!("https://github.com/o/r/pull/7#{id}"), "body": format!("{id} by {by}"),
        "createdAt": "2026-01-02T04:00:00Z", "author": user(by),
    })
}

fn whats(waited: &Waited) -> Vec<What> {
    waited.things.iter().map(|thing| thing.what).collect()
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\ncase \"$*\" in 'api {RATE_LIMIT}') exec cat {RATE_LIMIT};; esac\nfor query in {SHOWN} {REQUIRED} {REMARKS}; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\necho \"$asked\" >> calls\nif [ -f {LIMITED} ]; then echo 'GraphQL: API rate limit exceeded' >&2; exit 1; fi\nexec cat \"$asked\"\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let clock = Arc::new(lane::VirtualClock::new(began()));
        let mut gh = Gh {
            program,
            ..Gh::on(clock.clone())
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World { dir, clock, gh };
        world.git(&["init", "-q", "-b", BRANCH]);
        let base = json!({"refUpdateRule": null, "rules": page(&[])});
        write(
            world.root(),
            REQUIRED,
            &json!({"data": {"repository": {"pullRequest": {"baseRef": base}}}}),
        );
        shows(world.root(), &[]);
        says(world.root(), &[]);
        world
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = Command::new("git")
            .arg("-C")
            .arg(self.root())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .env("GIT_COMMITTER_DATE", began().to_string())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn calls(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.root().join("calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    fn looks(&self) -> usize {
        self.calls().iter().filter(|asked| *asked == SHOWN).count()
    }

    fn after(&self, passed: SignedDuration, change: impl Fn(&Path) + Send + Sync + 'static) {
        let root: PathBuf = self.root().to_owned();
        let at = self.clock.now() + passed;
        let done = std::sync::atomic::AtomicBool::new(false);
        self.clock.on_sleep(move |now| {
            if now >= at && !done.swap(true, std::sync::atomic::Ordering::SeqCst) {
                change(&root);
            }
        });
    }

    fn passed(&self) -> SignedDuration {
        self.clock.now().duration_since(began())
    }

    fn tries(&self, wait: Wait) -> anyhow::Result<Waited> {
        waited(
            &Checkout {
                root: self.root(),
                gh: &self.gh,
                state_dir: &self.root().join("state"),
                default_branch: &wf::DefaultBranch::default(),
                starting: &Starting::of(lane::Repo::new(self.root())),
                session: None,
                record: CheckRecord::none(),
            },
            wait,
        )
    }

    fn waits(&self, after: i64, at_most: SignedDuration) -> Waited {
        self.tries(Wait {
            number: Some(7),
            after,
            at_most,
        })
        .unwrap()
    }
}

#[test]
fn one_failed_check_ends_the_wait_at_once_by_its_name_while_three_others_run() {
    let world = World::new();
    let running = |ended| {
        checks(&[
            check("build", None),
            check("lint", ended),
            check("docs", None),
            check("e2e", None),
        ])
    };
    shows(world.root(), &[("commits", running(None))]);
    world.after(minutes(3), move |root| {
        shows(root, &[("commits", running(Some("FAILURE")))]);
    });
    let waited = world.waits(0, HOUR);
    assert_eq!(world.passed(), minutes(3));
    assert_eq!(
        (waited.ended, whats(&waited)),
        (Ended::Woken, vec![What::CheckFailed])
    );
    let human = waited.human();
    assert!(
        human.contains("1 new thing") && human.contains("- the check lint failed"),
        "{human}"
    );
    assert_eq!(waited.awaited.len(), 3, "{human}");
}

#[test]
fn what_was_told_wakes_nobody_again_and_a_check_that_fails_anew_does() {
    let world = World::new();
    let lint = |id: &str, ended| {
        (
            "commits",
            checks(&[run(id, "lint", ended), check("build", None)]),
        )
    };
    shows(world.root(), &[lint("r1", Some("FAILURE"))]);
    let first = world.waits(0, HOUR);
    assert_eq!(whats(&first), [What::CheckFailed]);

    let again = world.waits(first.after, minutes(10));
    assert_eq!(again.ended, Ended::TimeOver);
    assert_eq!(again.told_before.len(), 1);

    shows(world.root(), &[lint("r2", Some("FAILURE"))]);
    let anew = world.waits(again.after, HOUR);
    assert_eq!(whats(&anew), [What::CheckFailed]);
}

#[test]
fn a_conflict_ends_the_wait_and_again_after_a_push_that_left_it() {
    let world = World::new();
    let conflicts = |head: &str| {
        [
            ("mergeable", json!("CONFLICTING")),
            ("headRefOid", json!(head)),
            ("commits", checks(&[])),
        ]
    };
    shows(world.root(), &conflicts("c1"));
    let first = world.waits(0, HOUR);
    assert_eq!(whats(&first), [What::Conflict]);
    shows(world.root(), &[("mergeable", json!("UNKNOWN"))]);
    assert_eq!(world.waits(first.after, minutes(5)).ended, Ended::TimeOver);
    shows(world.root(), &conflicts("c1"));
    assert_eq!(world.waits(first.after, minutes(5)).ended, Ended::TimeOver);
    shows(world.root(), &conflicts("c2"));
    assert_eq!(whats(&world.waits(first.after, HOUR)), [What::Conflict]);
}

#[test]
fn after_a_push_the_old_heads_failure_and_the_sessions_own_comments_wake_nobody() {
    let world = World::new();
    world.git(&["commit", "-q", "--allow-empty", "-m", "one"]);
    let old = world.git(&["rev-parse", "HEAD"]);
    world.git(&["commit", "-q", "--allow-empty", "-m", "two"]);
    let new = world.git(&["rev-parse", "HEAD"]);
    let tracking = format!("refs/remotes/origin/{BRANCH}");
    for head in [&old, &new] {
        world.git(&[
            "update-ref",
            "--create-reflog",
            "-m",
            "update by push",
            &tracking,
            head,
        ]);
    }
    says(world.root(), &[comment("C_1", "ada")]);
    let failed = checks(&[check("lint", Some("FAILURE"))]);
    shows(
        world.root(),
        &[("headRefOid", json!(old)), ("commits", failed.clone())],
    );
    let head = new.clone();
    world.after(SignedDuration::from_secs(20), move |root| {
        shows(root, &[("headRefOid", json!(head))]);
    });
    let waited = world.waits(0, minutes(10));
    assert_eq!(waited.ended, Ended::TimeOver, "{}", waited.human());
    assert_eq!(waited.told_before, []);

    shows(
        world.root(),
        &[("headRefOid", json!(new)), ("commits", failed)],
    );
    let failed = world.waits(waited.after, HOUR);
    assert_eq!(whats(&failed), [What::CheckFailed, What::ReadyToMerge]);
    assert!(
        failed
            .human()
            .contains("but a check that is not required failed"),
        "{}",
        failed.human()
    );
}

#[test]
fn a_comment_this_account_answered_is_no_longer_told() {
    let world = World::new();
    let mut answer = comment("C_3", "ada");
    answer["body"] = json!("<!-- wf answer: answered C_1 0 -->\nIt runs on power.");
    says(
        world.root(),
        &[comment("C_1", "bob"), comment("C_2", "bob"), answer],
    );
    let waited = world.waits(0, HOUR);
    let human = waited.human();
    assert!(human.contains("C_2 by bob"), "{human}");
    assert!(!human.contains("C_1 by bob"), "{human}");
}

#[test]
fn two_things_between_two_looks_are_both_in_one_answer() {
    let world = World::new();
    world.after(minutes(2), |root| {
        shows(root, &[("state", json!("MERGED"))]);
        says(root, &[comment("C_1", "ada"), comment("C_2", "bob")]);
    });
    let waited = world.waits(0, HOUR);
    assert_eq!(whats(&waited), [What::Merged, What::Remark]);
    let human = waited.human();
    assert!(human.contains("remark by bob: \"C_2 by bob\""), "{human}");
    assert!(!human.contains("C_1"), "{human}");

    let merged = world.waits(waited.after, HOUR);
    assert_eq!((merged.ended, merged.things.len()), (Ended::Woken, 0));
    assert!(merged.human().contains("nothing is left to wait for"));
}

#[test]
fn changes_asked_for_and_a_close_end_the_wait() {
    let world = World::new();
    let review = json!({"state": "CHANGES_REQUESTED", "url": "https://github.com/o/r/pull/7#r1", "author": user("bob"), "commit": {"oid": "c1"}});
    shows(
        world.root(),
        &[("latestOpinionatedReviews", page(&[review]))],
    );
    let asked = world.waits(0, HOUR);
    assert_eq!(whats(&asked), [What::ChangesAsked]);
    shows(world.root(), &[("state", json!("CLOSED"))]);
    assert_eq!(whats(&world.waits(asked.after, HOUR)), [What::Closed]);
}

#[test]
fn it_is_ready_only_once_checks_had_time_to_start_and_none_runs() {
    let world = World::new();
    shows(world.root(), &[("commits", checks(&[]))]);
    let green = |ended| ("commits", checks(&[check("build", ended)]));
    world.after(SignedDuration::from_secs(30), move |root| {
        shows(root, &[green(None)]);
    });
    let runs = world.waits(0, minutes(5));
    assert_eq!(runs.ended, Ended::TimeOver, "{}", runs.human());
    shows(world.root(), &[green(Some("SUCCESS"))]);
    let ready = world.waits(runs.after, HOUR);
    assert_eq!(whats(&ready), [What::ReadyToMerge]);
    shows(
        world.root(),
        &[green(Some("SUCCESS")), ("mergeable", json!("UNKNOWN"))],
    );
    assert_eq!(world.waits(ready.after, minutes(5)).ended, Ended::TimeOver);
    let newcomer = world.waits(0, HOUR).human();
    assert!(newcomer.contains("GitHub does not say now"), "{newcomer}");

    let without_checks = World::new();
    shows(without_checks.root(), &[("commits", checks(&[]))]);
    assert_eq!(whats(&without_checks.waits(0, HOUR)), [What::ReadyToMerge]);
    assert_eq!(without_checks.passed(), minutes(1));
}

#[test]
fn a_draft_is_told_once_nothing_but_its_author_is_awaited() {
    let world = World::new();
    let draft = |ended| {
        [
            ("isDraft", json!(true)),
            ("commits", checks(&[check("build", ended)])),
        ]
    };
    shows(world.root(), &draft(None));
    world.after(minutes(4), move |root| shows(root, &draft(Some("SUCCESS"))));
    let waited = world.waits(0, HOUR);
    assert_eq!(whats(&waited), [What::OnlyYoursIsLeft]);
    assert_eq!(world.passed(), minutes(4));
}

#[test]
fn a_rate_limit_is_waited_out_as_long_as_github_says_by_every_wait_and_ends_none() {
    let world = World::new();
    let reset = began() + minutes(40);
    write(
        world.root(),
        RATE_LIMIT,
        &json!({"resources": {"graphql": {"limit": 5000, "remaining": 0, "reset": reset.as_second()}}}),
    );
    std::fs::write(world.root().join(LIMITED), "").unwrap();
    let over = world.waits(0, minutes(10));
    assert_eq!(over.ended, Ended::TimeOver);
    assert!(
        over.human().contains("GitHub limits the calls"),
        "{}",
        over.human()
    );
    assert_eq!(world.calls().len(), 1);

    let other = Wait {
        number: Some(8),
        after: 0,
        at_most: minutes(10),
    };
    assert_eq!(world.tries(other).unwrap().ended, Ended::TimeOver);
    assert_eq!(world.calls().len(), 1);

    world.after(minutes(20), |root| {
        std::fs::remove_file(root.join(LIMITED)).unwrap();
        shows(root, &[("mergeable", json!("CONFLICTING"))]);
    });
    assert_eq!(whats(&world.waits(0, HOUR)), [What::Conflict]);
    assert!(world.passed() >= minutes(40) && world.passed() < minutes(41));
    assert_eq!(world.looks(), 2);
}

#[test]
fn at_its_time_limit_it_says_what_is_still_awaited() {
    let world = World::new();
    let waited = world.waits(0, minutes(30));
    assert_eq!(waited.ended, Ended::TimeOver);
    assert_eq!(world.passed(), minutes(30));
    assert_eq!(
        waited.human(),
        "#7 (Fix the lamp): the time is over and nothing new needs you. https://github.com/o/r/pull/7\n\
         Still awaited:\n\
         - the check build: still runs (in progress)"
    );
}

#[test]
fn two_waits_on_one_pull_request_share_a_look_and_each_is_told() {
    let world = World::new();
    shows(world.root(), &[("mergeable", json!("CONFLICTING"))]);
    let one = world.waits(0, HOUR);
    let other = world.waits(0, HOUR);
    assert_eq!((whats(&one), one.after), (whats(&other), other.after));
    assert_eq!(world.looks(), 1);

    world.clock.advance(minutes(2));
    let lock = std::fs::File::options()
        .write(true)
        .open(world.root().join("state/pull-request-looks/7.lock"))
        .unwrap();
    lock.lock().unwrap();
    let meanwhile = world.waits(one.after, SignedDuration::from_secs(9));
    assert!(meanwhile.human().contains("another wait still looks"));
    assert_eq!(world.looks(), 1);
}

#[test]
fn looks_that_fail_now_and_then_go_on_and_ones_that_keep_failing_end_as_an_error() {
    let world = World::new();
    world.after(minutes(2), |root| {
        std::fs::remove_file(root.join(SHOWN)).unwrap()
    });
    let failed = |after| {
        world.tries(Wait {
            number: Some(7),
            after,
            at_most: HOUR,
        })
    };
    let refused = format!("{:#}", failed(0).unwrap_err());
    assert!(refused.contains("10 looks in a row failed"), "{refused}");
    assert!(world.passed() < minutes(15));

    world.clock.advance(minutes(2));
    let before = world.passed();
    assert!(failed(0).is_err());
    assert!(world.passed() - before < minutes(1));
}

#[test]
fn the_tool_names_the_command_and_does_not_hold_a_session_with_a_wait() {
    let world = World::new();
    let tool = pulls::tool();
    assert!(tool.description.contains("pr wait"), "{}", tool.description);
    let wf::ToolFn::WithData(tool) = tool.call else {
        panic!("the tool needs no unit");
    };
    let checkout = Checkout {
        root: world.root(),
        gh: &world.gh,
        state_dir: &world.root().join("state"),
        default_branch: &wf::DefaultBranch::default(),
        starting: &Starting::of(lane::Repo::new(world.root())),
        session: None,
        record: CheckRecord::none(),
    };
    let refused = tool
        .call(&checkout, &json!({"verb": "wait", "number": 7}))
        .unwrap_err();
    assert!(refused.contains("one of: show, rules"), "{refused}");
    assert_eq!(world.looks(), 0);
}
