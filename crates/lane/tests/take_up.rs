#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs;
use std::path::Path;
use std::sync::Barrier;

use lane::{
    Contribution, Cx, Drafts, Gh, IssueQueue, LaneKind, Mode, Outcome, Programs, Repo, Stop,
    WordsFrom,
};
use serde_json::json;
use support::{Harness, commits_straight_to, git, remote_head, start};
use tracker::{Tracker, Unit};

const NOTE: &str = "Add a regression test";
const KIND: &str = "issue";
const KEY: &str = "pull:o/r#42";

struct World {
    harness: Harness,
    head: String,
    drafts: Drafts,
}

fn project(root: &Path, origin: &Path) {
    let address = "https://github.com/O/R.git";
    git(
        root,
        &[
            "config",
            &format!("url.{}.insteadOf", origin.display()),
            address,
        ],
    );
    git(root, &["remote", "set-url", "origin", address]);
}

impl World {
    fn new() -> Self {
        let harness = Harness::new();
        let base = remote_head(&harness);
        let head = commits_straight_to(&harness.origin, "source", &base, "change", "contribution");
        git(&harness.origin, &["update-ref", "refs/pull/42/head", &head]);
        git(&harness.origin, &["branch", "-D", "source"]);
        project(&harness.root, &harness.origin);
        let program = harness.dir.path().join("gh");
        os::write_program(
            &program,
            r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
case "$*" in
  *OwnPermission*) cat permission ;;
  *TakeUp*--slurp*|*--slurp*TakeUp*) cat pages ;;
  *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        let drafts = Drafts {
            gh: Gh {
                program,
                words_from: WordsFrom::SignedInAccount,
                ..Gh::on(harness.clock.clone())
            },
            repo: Repo::new(&harness.root),
            git_limit: lane::DEFAULT_GIT_LIMIT,
        };
        let world = World {
            harness,
            head,
            drafts,
        };
        world.permission("WRITE");
        let page = |path: &str| {
            json!({"data":{
                "viewer":{"login":"keeper","__typename":"User"},
                "repository":{"pullRequest":{
                    "number":42,"state":"OPEN","url":"https://github.test/o/r/pull/42",
                    "author":{"login":"writer","__typename":"User"},"editor":null,"lastEditedAt":null,
                    "headRefOid":world.head,"baseRefOid":base,
                    "title":"untrusted title","body":"untrusted body","changedFiles":2,
                    "files":{"nodes":[{"path":path}]}
                }}
            }})
        };
        let pages = json!([page("change"), page("tricky\n\u{1b}[K")]);
        fs::write(world.harness.dir.path().join("pages"), pages.to_string()).unwrap();
        world
    }

    fn permission(&self, role: &str) {
        let permission = json!({"data":{"viewer":{"login":"keeper","__typename":"User"},"repository":{"viewerPermission":role}}});
        fs::write(
            self.harness.dir.path().join("permission"),
            permission.to_string(),
        )
        .unwrap();
    }

    fn unchanged(&self) {
        let h = &self.harness;
        assert_eq!(git(&h.root, &["rev-parse", "HEAD"]), remote_head(h));
        assert_eq!(git(&h.root, &["worktree", "list"]).lines().count(), 1);
        assert!(git(&h.origin, &["branch", "--list", "wf/*"]).is_empty());
        assert!(Tracker::new(&mut h.store()).list(None).unwrap().is_empty());
        assert!(
            git(&h.root, &["rev-list", "--all", "--reflog"])
                .lines()
                .all(|oid| oid != self.head)
        );
    }
}

#[test]
fn only_a_writer_confirming_the_whole_displayed_commit_can_queue_it() {
    let world = World::new();
    let mut store = world.harness.store();
    let mut tracker = Tracker::new(&mut store);
    world.permission("READ");
    let error = world
        .drafts
        .take_up(&mut tracker, 42, NOTE, KIND, start(), |_| {
            panic!("a reader was asked to approve code")
        })
        .unwrap_err();
    assert!(error.to_string().contains("write access"), "{error}");
    world.permission("WRITE");
    for answer in ["", "yes", &world.head[..8], &"b".repeat(40)] {
        let error = world
            .drafts
            .take_up(&mut tracker, 42, NOTE, KIND, start(), |_| {
                Ok(answer.to_owned())
            })
            .unwrap_err();
        assert!(error.to_string().contains("not confirmed"), "{error}");
    }
    let error = world
        .drafts
        .take_up(&mut tracker, 42, NOTE, KIND, start(), |_| {
            world.permission("READ");
            Ok(world.head.clone())
        })
        .unwrap_err();
    assert!(error.to_string().contains("write access"), "{error}");
    world.unchanged();
}

fn sees_pinned_commit(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let original = Contribution::of(unit).unwrap();
    assert_eq!(workspace.head, original.head);
    assert_eq!(git(&workspace.path, &["rev-parse", "HEAD"]), original.head);
    assert_eq!(
        fs::read_to_string(workspace.path.join("change")).unwrap(),
        "contribution"
    );
    assert_eq!(original.co_authors, ["test <test@localhost>"]);
    assert_eq!(original.confirmed_by, "keeper");
    assert_eq!(original.note, NOTE);
    assert_eq!(original.number, 42);
    assert!(unit.body.contains("#42") && unit.body.contains(NOTE));
    assert!(!serde_json::to_string(unit).unwrap().contains("untrusted"));
    Ok(Outcome::finished("inspected"))
}

#[test]
fn the_issue_lane_starts_at_the_confirmed_commit_even_after_a_force_push() {
    let world = World::new();
    let h = &world.harness;
    let mut store = h.store();
    let taken = world
        .drafts
        .take_up(
            &mut Tracker::new(&mut store),
            42,
            NOTE,
            KIND,
            start(),
            |prompt| {
                world.unchanged();
                assert!(
                    prompt.contains(&world.head)
                        && prompt.contains("change")
                        && prompt.contains("tricky"),
                    "{prompt}"
                );
                assert!(!prompt.contains('\u{1b}'));
                let confirmed = world.head.clone();
                let other = commits_straight_to(
                    &h.origin,
                    "later",
                    &remote_head(h),
                    "change",
                    "unconfirmed",
                );
                git(&h.origin, &["update-ref", "refs/pull/42/head", &other]);
                git(&h.origin, &["branch", "-D", "later"]);
                Ok(confirmed)
            },
        )
        .unwrap();
    assert_eq!(taken.key, KEY);
    assert_eq!(git(&h.origin, &["rev-parse", &taken.branch]), world.head);
    assert_eq!(
        git(&h.root, &["rev-parse", &lane::start_ref(taken.id)]),
        world.head
    );
    let mut setup = h.setup(&mut store, &h.worker);
    setup.settings.gh = world.drafts.gh.clone();
    setup.kind = Some(LaneKind::issues(
        "issues",
        IssueQueue {
            kind: KIND,
            label: "ready",
            repository: |_| Ok("O/R".into()),
            prerequisites: None,
            holds: None,
        },
    ));
    let results = lane::work(
        &mut setup,
        &Programs::new().with(KIND, sees_pinned_commit),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].ended.is_ok(), "{results:?}");
}

#[test]
fn two_machines_confirming_the_same_head_create_one_unit_even_when_git_reports_up_to_date() {
    let mut world = World::new();
    world.drafts.gh.words_from = WordsFrom::Everyone;
    let other = Harness::new();
    project(&other.root, &world.harness.origin);
    let barrier = Barrier::new(2);
    let run = |machine: &Harness| {
        let mut drafts = world.drafts.clone();
        drafts.repo.root.clone_from(&machine.root);
        drafts.take_up(
            &mut Tracker::new(&mut machine.store()),
            42,
            NOTE,
            KIND,
            start(),
            |_| {
                barrier.wait();
                Ok(world.head.clone())
            },
        )
    };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| run(&world.harness));
        let second = run(&other);
        let first = first.join().unwrap();
        assert_ne!(first.is_ok(), second.is_ok(), "{first:?} {second:?}");
    });
    let units: Vec<_> = [&world.harness, &other]
        .into_iter()
        .flat_map(|h| Tracker::new(&mut h.store()).list(None).unwrap())
        .collect();
    assert_eq!(units.len(), 1);
    assert!(units[0].body.contains("untrusted title") && units[0].body.contains("untrusted body"));
}
