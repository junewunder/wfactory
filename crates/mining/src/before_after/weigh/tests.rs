use std::collections::BTreeMap;

use facts::harness::Side;

use super::{CannotTell, Counts, Measured, NotCounted, Other, Ran, Verdict, Weighed, weigh};

struct Sessions {
    ran: Vec<Ran>,
    measured: BTreeMap<String, Measured>,
}

impl Sessions {
    fn new() -> Sessions {
        Sessions {
            ran: Vec::new(),
            measured: BTreeMap::new(),
        }
    }

    fn with(self, count: usize, side: Side, had_it: usize, model: &str) -> Sessions {
        self.that(count, side, had_it, |ran| {
            ran.model = Some(model.to_owned())
        })
    }

    fn that(
        mut self,
        count: usize,
        side: Side,
        had_it: usize,
        change: impl Fn(&mut Ran),
    ) -> Sessions {
        for n in 0..count {
            let session = format!("s{:03}", self.ran.len());
            let mut ran = Ran {
                session: session.clone(),
                side,
                model: Some(String::from("a-model")),
                app: Some(String::from("an-app")),
                app_version: Some(String::from("an-app 1")),
                started_by: Some(String::from("a person")),
                place: Some(String::from("src")),
                edits: Some(3),
            };
            change(&mut ran);
            self.ran.push(ran);
            let value = if n < had_it { 1.0 } else { 0.0 };
            self.measured.insert(session, Ok(value));
        }
        self
    }

    fn weighed(&self) -> Weighed {
        weigh(&self.ran, &self.measured, Counts::SessionsWithIt)
    }
}

fn changed(what: &[Other]) -> Verdict {
    Verdict::CannotTell(CannotTell::ChangedToo {
        what: what.to_vec(),
    })
}

#[test]
fn less_is_better_more_is_worse_and_a_change_of_the_model_with_it_cannot_tell() {
    let same = |before, after| {
        Sessions::new()
            .with(12, Side::Before, before, "a")
            .with(12, Side::After, after, "a")
            .weighed()
            .verdict
    };
    assert_eq!(same(11, 1), Verdict::Better);
    assert_eq!(same(1, 11), Verdict::Worse);
    let moved = Sessions::new()
        .with(12, Side::Before, 11, "a")
        .with(12, Side::After, 1, "b")
        .weighed();
    assert_eq!(moved.verdict, changed(&[Other::Model]));
    assert_eq!(
        (moved.before.value, moved.after.value),
        (Some(11.0), Some(1.0))
    );
    assert_eq!(moved.chance_if_unchanged, None);
}

#[test]
fn a_few_sessions_of_the_other_model_on_each_side_do_not_make_the_sides_comparable() {
    let weighed = Sessions::new()
        .with(12, Side::Before, 11, "a")
        .with(1, Side::Before, 0, "b")
        .with(1, Side::After, 1, "a")
        .with(12, Side::After, 1, "b")
        .weighed();
    assert_eq!(weighed.verdict, changed(&[Other::Model]));
}

#[test]
fn both_models_on_both_sides_are_compared_within_each_so_a_shift_between_them_is_no_gain() {
    let shifted = Sessions::new()
        .with(30, Side::Before, 27, "a")
        .with(10, Side::Before, 1, "b")
        .with(10, Side::After, 9, "a")
        .with(30, Side::After, 3, "b")
        .weighed();
    assert_eq!(shifted.compared_within_each, [Other::Model]);
    assert_eq!(shifted.verdict, Verdict::NoClearDifference);
    assert_eq!(shifted.alike.len(), 2);
    let gained = Sessions::new()
        .with(10, Side::Before, 9, "a")
        .with(10, Side::Before, 9, "b")
        .with(10, Side::After, 1, "a")
        .with(10, Side::After, 1, "b")
        .weighed();
    assert_eq!(gained.verdict, Verdict::Better);
}

#[test]
fn each_other_thing_that_differs_clearly_is_named_and_an_app_brings_its_version() {
    type Set = fn(&mut Ran);
    let cases: [(Set, &[Other]); 5] = [
        (
            |ran| {
                ran.app = Some(String::from("another"));
                ran.app_version = Some(String::from("another 1"));
            },
            &[Other::App],
        ),
        (
            |ran| ran.app_version = Some(String::from("an-app 2")),
            &[Other::AppVersion],
        ),
        (
            |ran| ran.started_by = Some(String::from("a lane")),
            &[Other::StartedBy],
        ),
        (
            |ran| ran.place = Some(String::from("docs")),
            &[Other::Place],
        ),
        (|ran| ran.edits = Some(40), &[Other::Size]),
    ];
    for (set, what) in cases {
        let weighed = Sessions::new()
            .that(12, Side::Before, 11, |_| {})
            .that(12, Side::After, 1, set)
            .weighed();
        assert_eq!(weighed.verdict, changed(what));
        assert_eq!(weighed.differs[0].what, what[0]);
    }
}

#[test]
fn a_version_that_ran_on_both_sides_is_compared_within_and_the_rest_is_left_out_and_counted() {
    let second = |ran: &mut Ran| ran.app_version = Some(String::from("an-app 2"));
    let weighed = Sessions::new()
        .that(12, Side::Before, 11, |_| {})
        .that(12, Side::After, 1, |_| {})
        .that(12, Side::After, 0, second)
        .weighed();
    assert_eq!(weighed.compared_within_each, [Other::AppVersion]);
    assert_eq!(weighed.verdict, Verdict::Better);
    assert_eq!(
        weighed.not_counted,
        [NotCounted {
            why: String::from("no session like it on the other side by app version"),
            before: 0,
            after: 12,
        }]
    );
}

#[test]
fn a_difference_within_chance_says_how_many_sessions_would_show_it() {
    let weighed = Sessions::new()
        .with(12, Side::Before, 6, "a")
        .with(12, Side::After, 4, "a")
        .weighed();
    assert_eq!(weighed.verdict, Verdict::NoClearDifference);
    let needed = weighed.sessions_that_would_show_it.unwrap();
    assert!((100..200).contains(&needed), "{needed}");
}

#[test]
fn sessions_with_an_unknown_measure_or_model_are_counted_with_the_reason() {
    let mut sessions = Sessions::new()
        .with(9, Side::Before, 9, "a")
        .with(9, Side::After, 0, "a")
        .that(2, Side::After, 0, |ran| ran.model = None);
    sessions
        .measured
        .insert(String::from("s000"), Err(String::from("it is gone")));
    let weighed = sessions.weighed();
    assert_eq!(weighed.verdict, Verdict::Better);
    let counted: Vec<(&str, usize, usize)> = weighed
        .not_counted
        .iter()
        .map(|not| (not.why.as_str(), not.before, not.after))
        .collect();
    assert_eq!(
        counted,
        [("it is gone", 1, 0), ("its model is unknown", 0, 2)]
    );
}

#[test]
fn too_few_sessions_or_too_few_of_one_model_cannot_tell() {
    let few = Sessions::new()
        .with(20, Side::Before, 20, "a")
        .with(7, Side::After, 0, "a")
        .weighed();
    assert_eq!(
        few.verdict,
        Verdict::CannotTell(CannotTell::TooFewSessions {
            before: 20,
            after: 7
        })
    );
    let of_unknown_models = Sessions::new()
        .that(9, Side::Before, 9, |ran| ran.model = None)
        .that(9, Side::After, 0, |ran| ran.model = None)
        .weighed();
    assert_eq!(
        of_unknown_models.verdict,
        Verdict::CannotTell(CannotTell::TooFewOfOneModel {
            before: 0,
            after: 0
        })
    );
}
