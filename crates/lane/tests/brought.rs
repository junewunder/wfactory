#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Clock, Cx, Error, NotBrought, Stop};
use support::{GREETING, Harness, git, push_elsewhere, ref_of};
use tracker::{Brought, Claim, NotTaken, Tracker, UnitId};

const NOTES: &str = "notes.txt";

fn add(harness: &Harness) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Say hello.",
            "unit",
            harness.clock.now(),
        )
        .unwrap()
}

fn commits(harness: &Harness, checkout: &std::path::Path, file: &str, text: &str) -> Brought {
    std::fs::write(checkout.join(file), text).unwrap();
    git(checkout, &["add", "-A"]);
    git(checkout, &["commit", "-q", "-m", "the session's own"]);
    lane::commits_to_bring(
        &lane::Repo::new(&harness.root),
        checkout,
        lane::DEFAULT_GIT_LIMIT,
    )
    .unwrap()
}

fn takes(harness: &Harness, id: UnitId, brought: Option<&Brought>) -> Result<Claim, NotTaken> {
    Tracker::new(&mut harness.store())
        .bringing(brought.cloned())
        .take_unit(
            id,
            support::SESSION_HOLDER,
            support::WEEK,
            harness.clock.now(),
        )
        .unwrap()
}

fn workspace(harness: &Harness, claim: &Claim) -> Result<lane::Workspace, Stop> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    Cx::new(&mut setup, claim).workspace()
}

fn hands_back(harness: &Harness, claim: &Claim) {
    Tracker::new(&mut harness.store())
        .let_go(claim.unit.id, claim.attempt, "later", harness.clock.now())
        .unwrap();
}

fn refused(
    harness: &Harness,
    checkout: &std::path::Path,
    id: UnitId,
    brought: &Brought,
) -> NotBrought {
    let unit = Tracker::new(&mut harness.store()).show(id).unwrap().0;
    let repo = lane::Repo::new(&harness.root);
    let at = (&repo, harness.state_dir.as_path(), lane::DEFAULT_GIT_LIMIT);
    lane::refuse_what_the_unit_cannot_take(&harness.store(), at, checkout, &unit, brought)
        .unwrap_err()
}

#[test]
fn brought_commits_outlast_a_crash_right_after_the_claim_and_the_loss_of_the_sessions_branch() {
    let harness = Harness::new();
    let id = add(&harness);
    let taken = harness.owners_session();
    let brought = commits(&harness, &taken.checkout, NOTES, "mine");
    let crashed = takes(&harness, id, Some(&brought)).unwrap();
    git(&taken.checkout, &["reset", "-q", "--hard", "HEAD~1"]);
    git(
        &harness.root,
        &["reflog", "expire", "--expire=now", "--all"],
    );
    git(&harness.root, &["gc", "-q", "--prune=now"]);
    hands_back(&harness, &crashed);

    let next = takes(&harness, id, None).unwrap();
    assert_eq!(next.attempt, 2);
    let made = workspace(&harness, &next).unwrap();
    assert_eq!(made.head, brought.head);
    assert_eq!(workspace(&harness, &next).unwrap(), made);
}

#[test]
fn commits_an_attempt_had_in_its_tree_are_not_brought_again_by_the_next() {
    let harness = Harness::new();
    let id = add(&harness);
    let taken = harness.owners_session();
    let brought = commits(&harness, &taken.checkout, NOTES, "mine");
    let first = takes(&harness, id, Some(&brought)).unwrap();
    let made = workspace(&harness, &first).unwrap();
    git(&made.path, &["reset", "-q", "--hard", "origin/main"]);
    hands_back(&harness, &first);
    let next = takes(&harness, id, None).unwrap();
    assert_eq!(workspace(&harness, &next).unwrap().head, brought.base);
}

#[test]
fn work_an_earlier_attempt_left_is_merged_or_refused_before_the_claim_though_never_committed() {
    let harness = Harness::new();
    let id = add(&harness);
    let taken = harness.owners_session();
    let first = takes(&harness, id, None).unwrap();
    let tree = workspace(&harness, &first).unwrap().path;
    std::fs::write(tree.join(GREETING), "from the first attempt").unwrap();
    hands_back(&harness, &first);

    let conflicting = commits(&harness, &taken.checkout, GREETING, "from the session");
    let NotBrought::Conflicts { files, .. } = refused(&harness, &taken.checkout, id, &conflicting)
    else {
        panic!("no conflict found");
    };
    assert_eq!(files, [GREETING]);
    assert_eq!(
        std::fs::read_to_string(tree.join(GREETING)).unwrap(),
        "from the first attempt"
    );

    git(&taken.checkout, &["reset", "-q", "--hard", "origin/main"]);
    let brought = commits(&harness, &taken.checkout, NOTES, "mine");
    let next = takes(&harness, id, Some(&brought)).unwrap();
    let made = workspace(&harness, &next).unwrap();
    let holds = |file: &str| std::fs::read_to_string(made.path.join(file)).unwrap();
    assert_eq!(holds(GREETING), "from the first attempt");
    assert_eq!(holds(NOTES), "mine");
}

#[test]
fn a_checkout_on_the_units_own_branch_is_refused_before_the_claim() {
    let harness = Harness::new();
    let id = add(&harness);
    let taken = harness.owners_session();
    git(
        &taken.checkout,
        &["switch", "-q", "-c", &harness.branch(id.0)],
    );
    let brought = commits(&harness, &taken.checkout, NOTES, "mine");
    assert!(matches!(
        refused(&harness, &taken.checkout, id, &brought),
        NotBrought::Failed(Error::OwnersCheckoutOnTheUnitsBranch { .. })
    ));
}

#[test]
fn a_program_that_works_on_no_branch_says_so_instead_of_losing_brought_commits() {
    let harness = Harness::new();
    let id = add(&harness);
    let taken = harness.owners_session();
    let brought = commits(&harness, &taken.checkout, NOTES, "mine");
    let claim = takes(&harness, id, Some(&brought)).unwrap();
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let stopped = Cx::new(&mut setup, &claim).workspace_at_tip();
    assert!(
        matches!(stopped, Err(Stop::Broken(Error::BroughtToNoBranch { .. }))),
        "{stopped:?}"
    );
    drop(setup);
    hands_back(&harness, &claim);

    let next = takes(&harness, id, None).unwrap();
    harness.plan(support::SessionPlan::done("hello, world"));
    let settled = runs(&harness, works_at_the_tip, &next);
    assert!(
        matches!(settled.ended, Ok(lane::Outcome::Finished { .. })),
        "{settled:?}"
    );
    let prompt = only_prompt(&harness);
    assert!(
        prompt.contains("The session that took attempt 1 of this unit")
            && prompt.contains(&format!("merge {}", brought.head)),
        "{prompt}"
    );
}

fn works_at_the_tip(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<lane::Outcome, Stop> {
    let workspace = cx.workspace_at_tip()?;
    cx.session(&workspace, &support::ask(&unit.body))?;
    Ok(lane::Outcome::finished("worked at the tip"))
}

fn runs(harness: &Harness, program: lane::Program, claim: &Claim) -> lane::Settled {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    lane::run(&mut setup, program, claim)
}

fn only_prompt(harness: &Harness) -> String {
    let prompts: Vec<String> = harness
        .os
        .starts()
        .iter()
        .filter(|spec| spec.env.contains_key("WF_PROMPT_FILE"))
        .map(support::prompt_of)
        .collect();
    let [prompt] = prompts.as_slice() else {
        panic!("{prompts:?}");
    };
    prompt.clone()
}

fn reads(tree: &lane::Workspace, file: &str) -> String {
    std::fs::read_to_string(tree.path.join(file)).unwrap()
}

#[test]
fn brought_commits_outlast_the_claim_when_the_next_attempt_restarts_from_a_refused_candidate() {
    let harness = Harness::new();
    let id = add(&harness);
    harness.check_ends("suite", vec![support::exited(0)]);
    harness.plan(support::SessionPlan::done("hello, world"));
    let first = takes(&harness, id, None).unwrap();
    let settled = runs(&harness, support::fix_and_hand_off, &first);
    let Ok(lane::Outcome::HandedOff(candidate)) = &settled.ended else {
        panic!("{settled:?}");
    };
    harness.check_fails_on_the_work_only("suite", 1);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let landed = lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        lane::Mode::Once,
    )
    .unwrap();
    assert_eq!(landed[0].outcome_name(), "refused");
    drop(setup);

    let taken = harness.owners_session();
    let brought = commits(&harness, &taken.checkout, NOTES, "mine");
    let second = takes(&harness, id, Some(&brought)).unwrap();
    let merged = workspace(&harness, &second).unwrap();
    assert_eq!(reads(&merged, NOTES), "mine");
    hands_back(&harness, &second);

    let third = takes(&harness, id, None).unwrap();
    let made = workspace(&harness, &third).unwrap();
    assert_eq!(reads(&made, NOTES), "mine");
    assert_eq!(reads(&made, GREETING), "hello, world");
    for holds in [candidate.commit(), brought.head.as_str()] {
        git(&made.path, &["merge-base", "--is-ancestor", holds, "HEAD"]);
    }
    let said = git(&made.path, &["log", "-1", "--format=%B"]);
    assert!(said.contains("the session that took attempt 2"), "{said}");
}

#[test]
fn commits_a_crashed_attempt_brought_join_those_the_next_brings_or_are_named_when_they_conflict() {
    let harness = Harness::new();
    let id = add(&harness);
    let taken = harness.owners_session();
    let earlier = commits(&harness, &taken.checkout, NOTES, "from the first");
    hands_back(&harness, &takes(&harness, id, Some(&earlier)).unwrap());

    git(&taken.checkout, &["reset", "-q", "--hard", "origin/main"]);
    let conflicting = commits(&harness, &taken.checkout, NOTES, "otherwise");
    let NotBrought::Conflicts { head, with, files } =
        refused(&harness, &taken.checkout, id, &conflicting)
    else {
        panic!("no conflict found");
    };
    assert_eq!((head, files), (conflicting.head, vec![NOTES.to_owned()]));
    assert!(with.contains(&earlier.head), "{with}");

    git(&taken.checkout, &["reset", "-q", "--hard", "origin/main"]);
    let later = commits(&harness, &taken.checkout, GREETING, "from the second");
    let made = workspace(&harness, &takes(&harness, id, Some(&later)).unwrap()).unwrap();
    assert_eq!(reads(&made, NOTES), "from the first");
    assert_eq!(reads(&made, GREETING), "from the second");
}

#[test]
fn the_prompt_after_a_crash_names_the_brought_commits_and_the_attempt_that_brought_them() {
    for tree_was_made in [false, true] {
        let harness = Harness::new();
        let id = add(&harness);
        let taken = harness.owners_session();
        let brought = commits(&harness, &taken.checkout, NOTES, "mine");
        let crashed = takes(&harness, id, Some(&brought)).unwrap();
        if tree_was_made {
            workspace(&harness, &crashed).unwrap();
        }
        hands_back(&harness, &crashed);

        let next = takes(&harness, id, None).unwrap();
        harness.plan(support::SessionPlan::done("hello, world"));
        let settled = runs(&harness, support::fix_and_hand_off, &next);
        assert!(
            matches!(settled.ended, Ok(lane::Outcome::HandedOff(_))),
            "{settled:?}"
        );
        let prompt = only_prompt(&harness);
        assert!(
            prompt.contains("The session that took attempt 1 of this unit brought these commits")
                && prompt.contains("the session's own"),
            "{prompt}"
        );
    }
}

#[test]
fn only_commits_the_remote_lacks_are_brought_and_tidy_drops_their_ref_once_the_unit_is_over() {
    let harness = Harness::new();
    let id = add(&harness);
    let taken = harness.owners_session();
    push_elsewhere(&harness.origin, "other.txt", "landed meanwhile");
    let none = lane::commits_to_bring(
        &lane::Repo::new(&harness.root),
        &taken.checkout,
        lane::DEFAULT_GIT_LIMIT,
    );
    assert!(
        matches!(none, Err(NotBrought::NoCommits { .. })),
        "{none:?}"
    );
    let brought = commits(&harness, &taken.checkout, NOTES, "mine");
    assert_eq!(brought.base, support::remote_head(&harness));
    takes(&harness, id, Some(&brought)).unwrap();
    let pin = format!("{}{}", lane::BROUGHT_REFS, brought.head);
    let tidies = || {
        let mut store = harness.store();
        lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
        ref_of(&harness, &pin)
    };
    assert_eq!(tidies(), Some(brought.head.clone()));
    hands_back(
        &harness,
        &Claim {
            attempt: 1,
            unit: Tracker::new(&mut harness.store()).show(id).unwrap().0,
        },
    );
    Tracker::new(&mut harness.store())
        .drop_unit(id, "not needed", harness.clock.now())
        .unwrap();
    assert_eq!(tidies(), None);
}

#[test]
fn the_gate_judges_three_brought_commits_and_the_checkout_stays_as_it_was() {
    let harness = Harness::new();
    let id = add(&harness);
    let taken = harness.owners_session();
    for greeting in ["hi", "hello,"] {
        commits(&harness, &taken.checkout, GREETING, greeting);
    }
    let brought = commits(&harness, &taken.checkout, GREETING, "hello, world");
    let claim = takes(&harness, id, Some(&brought)).unwrap();
    let before = support::Checkout::dirtied(&taken.checkout);
    harness.session_answers(&taken, vec![support::Answer::Says(lane::Submitted::Done)]);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken.clone());
    let settled = lane::run(&mut setup, support::fix_and_hand_off, &claim);
    let Ok(lane::Outcome::HandedOff(handed)) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(handed.commit(), brought.head);
    let checked: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE kind = 'check'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let checked: serde_json::Value = serde_json::from_str(&checked).unwrap();
    assert_eq!(checked["verdict"], "pass", "{checked}");
    let tree = git(
        &harness.root,
        &["rev-parse", &format!("{}^{{tree}}", brought.head)],
    );
    assert_eq!(checked["tree"], tree.as_str(), "{checked}");
    let own = format!("{}..{}", brought.base, handed.commit());
    assert_eq!(
        git(&harness.root, &["rev-list", "--count", &own]),
        "3",
        "all three commits are handed over"
    );
    before.unchanged();
}
