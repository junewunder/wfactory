use test_factory::{Answer, Session, UnitState, rehearse};
use two_trackers::{CHANGE_CHECK, CHANGE_KIND, factory};

#[test]
fn a_change_whose_tests_fail_is_repaired_and_lands() {
    rehearse(
        || factory("two-trackers"),
        |world| {
            let unit = world.add_unit(CHANGE_KIND, "Greet", "Write a greeting.");
            world.session(Session::new().writes("greeting", "helo").done("wrote it"));
            world.session(Session::new().writes("greeting", "hello").done("fixed it"));
            world.check(CHANGE_CHECK, [Answer::fails("no hello"), Answer::passes()]);
            world.run_lanes();
            let told = world.told(unit);
            assert!(told[0].starts_with("Write a greeting."), "{told:?}");
            assert!(told[1].contains("no hello"), "{told:?}");
            assert_eq!(world.state_of(unit), UnitState::Done);
            assert_eq!(world.landed_file("greeting").as_deref(), Some("hello"));
            assert_eq!(world.landed(), [unit]);
        },
    );
}
