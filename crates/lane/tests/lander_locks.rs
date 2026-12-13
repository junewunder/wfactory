#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[test]
fn one_lander_runs_per_branch_and_scope_beside_the_landers_of_other_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let unscoped = lane::hold_lander(dir.path(), "release/1.0", None).unwrap();
    let shared = lane::hold_lander(dir.path(), "release/1.0", Some("shared")).unwrap();
    let zelda = lane::hold_lander(dir.path(), "release/1.0", Some("zelda")).unwrap();
    let on_main = lane::hold_lander(dir.path(), "main", Some("zelda")).unwrap();
    let refused = lane::hold_lander(dir.path(), "release/1.0", Some("zelda")).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "a lander for scope zelda on branch release/1.0 is already running here"
    );
    assert!(matches!(
        lane::hold_lander(dir.path(), "release/1.0", Some("shared")),
        Err(lane::Error::ScopeLanderTaken { .. })
    ));
    drop((unscoped, shared, zelda, on_main));
}

#[test]
fn a_lander_is_gone_once_its_lock_is_free_or_was_never_made() {
    let dir = tempfile::tempdir().unwrap();
    let gone = |scope| lane::lander_gone(dir.path(), "release/1.0", scope).unwrap();
    assert!(gone(None));
    assert!(gone(Some("zelda")));
    let zelda = lane::hold_lander(dir.path(), "release/1.0", Some("zelda")).unwrap();
    assert!(!gone(Some("zelda")));
    assert!(gone(None));
    assert!(gone(Some("shared")));
    assert!(lane::lander_gone(dir.path(), "main", Some("zelda")).unwrap());
    let unscoped = lane::hold_lander(dir.path(), "release/1.0", None).unwrap();
    assert!(!gone(None));
    drop(zelda);
    assert!(gone(Some("zelda")));
    assert!(!gone(None));
    drop(unscoped);
    assert!(gone(None));
}
