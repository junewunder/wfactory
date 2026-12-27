#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{AccountRole, Clock, Error, May, ROLES_KEPT, Roles, VirtualClock};
use test_github::{FakeGh, Place};

const PERMISSION_CALL: &str = "api repos/o/r/collaborators/";

struct World {
    dir: tempfile::TempDir,
    gh: FakeGh,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let gh = FakeGh::new(Place {
            dir: dir.path().to_owned(),
            origin: PathBuf::from("no-origin"),
            clock: Arc::new(VirtualClock::new(Timestamp::UNIX_EPOCH)),
        });
        World { dir, gh }
    }

    fn asks<T>(&self, ask: impl FnOnce(&Roles<'_>) -> T) -> T {
        ask(&Roles::new(&self.gh.shared(), self.dir.path(), "o/r"))
    }

    fn role(&self, login: &str) -> AccountRole {
        self.asks(|roles| roles.of(login)).unwrap()
    }

    fn says(&self, login: &str, may: May, why: &str) {
        let role = self.role(login);
        assert_eq!((role.may, role.why.as_str()), (may, why), "{login:?}");
    }
}

#[test]
fn an_account_that_can_push_approves_and_merges_and_every_other_only_suggests() {
    let world = World::new();
    for (login, role, like, can_push) in [
        ("ada", "admin", "admin", true),
        ("mai", "maintain", "maintain", true),
        ("wim", "write", "write", true),
        ("cas", "release-captain", "write", true),
        ("cal", "label-keeper", "read", false),
        ("tri", "triage", "triage", false),
        ("rea", "read", "read", false),
    ] {
        world.gh.gives_role(login, role, like);
        let (may, end) = if can_push {
            (May::ApproveAndMerge, "can push")
        } else {
            (May::OnlySuggest, "cannot push")
        };
        let why = format!("{login} has the role {role} in o/r, which {end}");
        world.says(login, may, &why);
        let role = world.role(login);
        assert_eq!((role.may_approve(), role.may_merge()), (can_push, can_push));
    }
    world.gh.gives_role("non", "none", "none");
    world.says("non", May::OnlySuggest, "non has no role in o/r");
}

#[test]
fn the_booleans_decide_and_the_base_role_only_where_github_leaves_them_out() {
    let world = World::new();
    let accounts = world.gh.state.join("accounts");
    std::fs::create_dir_all(&accounts).unwrap();
    for (login, answer, may) in [
        (
            "odd",
            r#"{"permission":"read","role_name":"custom","user":{"permissions":{"push":true}}}"#,
            May::ApproveAndMerge,
        ),
        (
            "nul",
            r#"{"permission":"write","role_name":"write","user":null}"#,
            May::ApproveAndMerge,
        ),
        (
            "nil",
            r#"{"permission":"read","role_name":"read","user":null}"#,
            May::OnlySuggest,
        ),
    ] {
        std::fs::write(accounts.join(login), answer).unwrap();
        assert_eq!(world.role(login).may, may, "{login}");
    }
    std::fs::write(accounts.join("bad"), "{}").unwrap();
    let error = world.asks(|roles| roles.of("bad")).unwrap_err();
    assert!(matches!(error, Error::GhAnswer { .. }), "{error}");
}

#[test]
fn a_member_of_the_organization_who_may_only_read_only_suggests() {
    let world = World::new();
    world.gh.gives_role("member", "read", "read");
    let association = world.gh.run(&[
        "api",
        "graphql",
        "-f",
        "query=query Association{node(id:\"C_1\"){... on Comment{authorAssociation}}}",
    ]);
    assert!(association.contains("OWNER"), "{association}");
    assert_eq!(world.role("member").may, May::OnlySuggest);
    assert_eq!(world.gh.calls().len(), 2, "{:?}", world.gh.calls());
}

#[test]
fn an_app_only_suggests_until_the_factory_names_it_and_a_name_makes_no_person_an_app() {
    let world = World::new();
    let unnamed = "helper[bot] is an app the factory does not name as one that approves work";
    world.says("helper[bot]", May::OnlySuggest, unnamed);
    assert!(world.gh.calls().is_empty(), "{:?}", world.gh.calls());

    world.gh.has_account("copilot", "Bot");
    assert_eq!(world.role("Copilot").may, May::OnlySuggest);

    world.gh.gives_role("reader", "read", "read");
    let named = ["Helper[bot]", "copilot", "reader"];
    let gh = world.gh.shared();
    let roles = Roles::new(&gh, world.dir.path(), "o/r").with_apps_that_approve(&named);
    for app in ["helper[bot]", "Copilot"] {
        let role = roles.of(app).unwrap();
        assert_eq!(role.may, May::Approve, "{role:?}");
        assert!(role.may_approve() && !role.may_merge());
    }
    assert_eq!(roles.of("reader").unwrap().may, May::OnlySuggest);
    assert_eq!(roles.of("other[bot]").unwrap().may, May::OnlySuggest);
}

#[test]
fn a_deleted_account_only_suggests_and_a_name_github_cannot_have_is_never_asked_about() {
    let world = World::new();
    let gone = "left is no account on GitHub, or a deleted one";
    world.says("left", May::OnlySuggest, gone);
    let calls = world.gh.calls().len();
    let ghost = "ghost is no account on GitHub, or a deleted one";
    world.says("ghost", May::OnlySuggest, ghost);
    let nobody = "GitHub names no account, as it does once an account is deleted";
    world.says("", May::OnlySuggest, nobody);
    assert_eq!(world.role("a/../b").may, May::Unknown);
    assert_eq!(world.gh.calls().len(), calls);
}

#[test]
fn a_repository_github_does_not_find_says_nothing_about_an_account_that_exists() {
    let world = World::new();
    world.gh.has_account("wim", "User");
    let role = world.role("wim");
    assert_eq!(role.may, May::Unknown);
    assert!(role.why.contains("no such repository"), "{role:?}");
}

#[test]
fn an_account_that_cannot_push_knows_its_own_role_and_no_other() {
    let world = World::new();
    world.gh.gives_role("wim", "write", "write");
    world.gh.viewer_has("TRIAGE");
    let role = world.role("wim");
    assert_eq!(role.may, May::Unknown);
    assert!(!role.may_approve() && !role.may_merge());
    assert!(
        role.why.contains("only to an account that can push"),
        "{role:?}"
    );
    let own = "Keeper has the role triage in o/r, which cannot push";
    world.says("Keeper", May::OnlySuggest, own);

    let calls = world.gh.calls().len();
    assert_eq!(world.role("wim"), role);
    assert_eq!(world.gh.calls().len(), calls, "an unknown is kept too");
}

#[test]
fn a_token_refused_the_call_still_learns_what_its_own_account_may_do() {
    let world = World::new();
    let refusal = "gh: Resource not accessible by personal access token (HTTP 403)\n";
    world.gh.refuses_permissions(refusal);
    world.gh.viewer_has("MAINTAIN");
    let own = "keeper has the role maintain in o/r, which can push";
    world.says("keeper", May::ApproveAndMerge, own);
    assert_eq!(world.role("wim").may, May::Unknown);
}

#[test]
fn a_token_refused_both_calls_leaves_every_account_unknown_and_that_is_kept() {
    for refusal in [
        "gh: Resource protected by organization SAML enforcement. You must grant your Personal Access token access to this organization.\n",
        "gh: Resource not accessible by personal access token\n",
        "gh: Forbidden (HTTP 403)\n",
    ] {
        let world = World::new();
        world.gh.refuses_permissions(
            "gh: Resource protected by organization SAML enforcement. (HTTP 403)\n",
        );
        world.gh.refuses_own_permission(refusal);
        for login in ["wim", "keeper"] {
            let role = world.role(login);
            assert_eq!(role.may, May::Unknown, "{refusal}");
            let calls = world.gh.calls().len();
            assert_eq!(world.role(login), role);
            assert_eq!(world.gh.calls().len(), calls, "the unknown is kept");
        }
    }
}

#[test]
fn a_second_call_github_does_not_answer_is_an_error_and_is_not_kept() {
    let world = World::new();
    world
        .gh
        .refuses_permissions("gh: Resource not accessible by personal access token (HTTP 403)\n");
    let ask = || world.asks(|roles| roles.of("keeper"));
    for fault in [
        "gh: Bad Gateway (HTTP 502)\n",
        "error connecting to api.github.com\n",
        "gh: Something went wrong while executing your query. Please include `A1:B2` when reporting this issue.\n",
        "gh: Bad credentials (HTTP 401)\n",
    ] {
        world.gh.refuses_own_permission(fault);
        let error = ask().unwrap_err();
        assert!(!error.is_githubs_rate_limit(), "{error}");
        assert!(error.to_string().contains(fault.trim()), "{error}");
    }
    world
        .gh
        .refuses_own_permission("gh: API rate limit exceeded for user ID 1.\n");
    let error = ask().unwrap_err();
    assert!(error.is_githubs_rate_limit(), "{error}");

    std::fs::remove_file(world.gh.state.join("refuse-own-permission")).unwrap();
    world.gh.clock.sleep(SignedDuration::from_mins(1));
    assert_eq!(ask().unwrap().may, May::ApproveAndMerge);
}

#[test]
fn a_rate_limit_and_an_outage_are_errors_and_are_not_kept_as_answers() {
    let world = World::new();
    world.gh.gives_role("wim", "write", "write");
    let refuse = world.gh.state.join("refuse-permission");
    let ask = || world.asks(|roles| roles.of("wim"));

    world.gh.refuses_permissions("gh: Bad Gateway (HTTP 502)\n");
    let error = ask().unwrap_err();
    assert!(!error.is_githubs_rate_limit(), "{error}");

    world.gh.refuses_permissions(
        "gh: You have exceeded a secondary rate limit. Please wait a few minutes. (HTTP 403)\n",
    );
    let error = ask().unwrap_err();
    assert!(error.is_githubs_rate_limit(), "{error}");

    std::fs::remove_file(refuse).unwrap();
    world.gh.clock.sleep(SignedDuration::from_mins(1));
    assert_eq!(ask().unwrap().may, May::ApproveAndMerge);
}

#[test]
fn a_second_question_makes_no_call_and_a_fresh_one_sees_a_permission_taken_away() {
    let world = World::new();
    world.gh.gives_role("wim", "write", "write");
    let asked = || world.gh.called(PERMISSION_CALL);
    std::thread::scope(|lanes| {
        for _ in 0..4 {
            lanes.spawn(|| assert!(world.role("wim").may_merge()));
        }
    });
    assert!(world.role("WIM").may_merge());
    assert_eq!(asked(), 1);

    world.gh.gives_role("wim", "read", "read");
    assert!(world.role("wim").may_merge(), "still the kept answer");
    let fresh = world.asks(|roles| roles.of_now("wim")).unwrap();
    assert_eq!(fresh.may, May::OnlySuggest);
    assert_eq!(world.role("wim"), fresh, "the fresh answer replaces it");
    assert_eq!(asked(), 2);

    world.gh.gives_role("wim", "write", "write");
    let nearly = ROLES_KEPT - SignedDuration::from_secs(1);
    world.gh.clock.sleep(nearly);
    assert_eq!(world.role("wim"), fresh);
    world.gh.clock.sleep(SignedDuration::from_secs(1));
    assert!(world.role("wim").may_merge());
    assert_eq!(asked(), 3);
}

#[test]
fn an_answer_about_one_repository_is_none_about_another() {
    let world = World::new();
    world.gh.gives_role("wim", "write", "write");
    assert!(world.role("wim").may_merge());
    let gh = lane::Gh {
        limit: Duration::from_secs(30),
        ..world.gh.shared()
    };
    let elsewhere = Roles::new(&gh, world.dir.path(), "o/other");
    assert!(elsewhere.of("wim").is_err(), "the fake gh knows only o/r");
}

#[test]
fn a_session_that_cannot_see_permissions_does_not_hide_them_from_the_factory() {
    let world = World::new();
    let mut gh = world.gh.shared();
    let dir = world.dir.path();
    gh.program = dir.join("permissions");
    os::write_program(&gh.program, r#"#!/bin/sh
case "$GH_TOKEN:$2" in
  synthetic-reader:graphql) echo '{"data":{"viewer":{"login":"reader"},"repository":{"viewerPermission":"READ"}}}' ;;
  synthetic-reader:*) echo 'gh: Forbidden (HTTP 403)' >&2; exit 1 ;;
  synthetic-writer:*) echo '{"permission":"write","role_name":"write"}' ;;
  *) exit 1 ;;
esac
"#).unwrap();
    let as_account = |account: &str| {
        let mut gh = gh.clone();
        gh.token_command = Some(vec!["printf".into(), "synthetic-%s".into(), account.into()]);
        Roles::new(&gh, dir, "o/r")
    };
    let session = as_account("reader");
    let factory = as_account("writer");
    assert_eq!(session.of_now("approver").unwrap().may, May::Unknown);
    assert!(factory.of("approver").unwrap().may_approve());
    assert_eq!(session.of("approver").unwrap().may, May::Unknown);
}
