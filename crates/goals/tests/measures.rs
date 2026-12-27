#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use goals::{Listed, Listing, Measure, Measures, MistakeName, Parent, Remark, measures};
use store::Store;
use tracker::{AskedBy, NewQuestion, Outside, PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP};
use wf::{NewUnit, SignedDuration, Timestamp, Tracker, UnitId, Value, json};

const REPO: &str = "o/r";
const GATE: &str = "gate";

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

fn url(repo: &str, number: u64) -> String {
    format!("https://github.test/{repo}/issues/{number}")
}

fn issue(number: u64, parent: Option<(&str, u64)>) -> Listed {
    Listed {
        number,
        url: url(REPO, number),
        state: String::from("closed"),
        title: None,
        reason: None,
        parent: parent.map(|(repo, number)| Parent {
            number,
            url: url(repo, number),
            title: None,
        }),
        created_at: Some(at(0)),
        closed_at: None,
    }
}

struct Factory {
    dir: tempfile::TempDir,
    listing: Listing,
}

impl Factory {
    fn with(issues: Vec<Listed>) -> Factory {
        Factory {
            dir: tempfile::tempdir().unwrap(),
            listing: Listing {
                read_at: at(0),
                repo: String::from(REPO),
                limit: 100,
                issues,
            },
        }
    }

    fn of_goals(goals: u64) -> Factory {
        Factory::with((1..=goals).map(|number| issue(number, None)).collect())
    }

    fn store(&self) -> Store {
        Store::open(&self.dir.path().join("state.db"), uuid::Uuid::nil()).unwrap()
    }

    fn lands(&self, number: u64, second: i64, opened: &Value) -> UnitId {
        self.lands_after_asking(number, second, opened, &[])
    }

    fn lands_after_asking(
        &self,
        number: u64,
        second: i64,
        opened: &Value,
        questions: &[&str],
    ) -> UnitId {
        let mut store = self.store();
        let key = wf::issue_key(REPO, number);
        let new = NewUnit {
            title: "Work",
            kind: "issue",
            ..NewUnit::default()
        };
        Tracker::new(&mut store)
            .ensure(&key, &new, at(second))
            .unwrap();
        let candidate = Outside::new(&key, "Work", "issue");
        let claim = Tracker::new(&mut store)
            .claim_outside(
                "lane",
                SignedDuration::from_mins(5),
                at(second),
                &[candidate],
            )
            .unwrap()
            .unwrap();
        let (unit, attempt) = (claim.unit.id, claim.attempt);
        for title in questions {
            let question = NewQuestion {
                title,
                detail: "",
                name: None,
                options: &[],
                default: None,
                asked_by: Some(AskedBy { unit, attempt }),
                blocks: &[],
                default_after: None,
            };
            Tracker::new(&mut store)
                .add_question(&question, at(second))
                .unwrap();
        }
        for (seq, kind, input) in [
            (1, PULL_REQUEST_STEP, opened),
            (2, PULL_REQUEST_LANDED_STEP, &json!({"commit": "abc123"})),
        ] {
            let sql = store.sql().unwrap();
            sql.execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                rusqlite::params![unit.0, attempt, seq, kind, input.to_string()],
            )
            .unwrap();
            sql.execute(
                "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
                [sql.last_insert_rowid()],
            )
            .unwrap();
        }
        Tracker::new(&mut store)
            .finish(unit, attempt, "it landed", at(second))
            .unwrap();
        unit
    }

    fn sees(&self, goal: u64, second: i64) {
        goals::see(self.dir.path(), &self.listing, &[goal].into(), at(second)).unwrap();
    }

    fn corrects(&self, goal: u64, also: &[u64], second: i64) {
        self.corrects_naming(goal, also, None, second);
    }

    fn corrects_naming(&self, goal: u64, also: &[u64], mistake: Option<&str>, second: i64) {
        let remark = Remark {
            misunderstood: String::from("Not this"),
            wanted: None,
            issue: None,
            mistake: mistake.map(String::from),
        };
        let also = also.iter().copied().collect();
        goals::correct(
            self.dir.path(),
            &self.listing,
            goal,
            &also,
            remark,
            MistakeName::MayBeNew,
            at(second),
        )
        .unwrap();
    }

    fn since(&self, since: Option<Timestamp>) -> Measures {
        measures(self.dir.path(), &self.listing, GATE, since).unwrap()
    }

    fn verified(&self) -> Measure {
        self.since(None).measures.swap_remove(0)
    }

    fn attention(&self) -> Measure {
        self.since(None).measures.swap_remove(1)
    }

    fn repeated(&self) -> Measure {
        self.since(None).measures.swap_remove(4)
    }
}

fn factory_merges() -> Value {
    json!({"merges": "factory"})
}

fn owner_merges() -> Value {
    json!({"merges": "owner"})
}

fn unknown(measure: &Measure) -> usize {
    measure.unknown().iter().map(|unknown| unknown.count).sum()
}

fn parts(measure: &Measure) -> Vec<usize> {
    measure.parts().iter().map(|part| part.count).collect()
}

#[test]
fn an_issue_the_owner_has_not_seen_is_unknown_and_in_neither_count() {
    let factory = Factory::of_goals(3);
    for number in 1..=3 {
        factory.lands(number, 0, &factory_merges());
    }
    factory.sees(1, 1);
    factory.corrects(2, &[], 1);

    let verified = factory.verified();
    assert_eq!((verified.counted(), unknown(&verified)), (Some((1, 2)), 1));
    let human = verified.human();
    assert!(human.contains("1 of 2 "), "{human}");
    assert!(
        human.contains("1 unknown: the operator has not looked"),
        "{human}"
    );
    let json = serde_json::to_value(&verified).unwrap();
    assert_eq!(
        (
            &json["counted"],
            &json["over"],
            &json["unknown"][0]["count"]
        ),
        (&json!(1), &json!(2), &json!(1))
    );

    factory.sees(2, 2);
    assert_eq!(
        factory.verified().counted(),
        Some((1, 2)),
        "Seeing a corrected goal does not undo the correction"
    );
}

#[test]
fn with_nothing_judged_every_measure_is_unknown_and_not_zero() {
    let factory = Factory::of_goals(1);
    for landed in [0, 1] {
        if landed == 1 {
            factory.lands(1, 0, &factory_merges());
        }
        for measure in factory.since(None).measures.into_iter().take(4) {
            let of_gate_passes = measure.human().contains("no gate passes");
            let unknowns = if of_gate_passes { 0 } else { landed };
            assert_eq!((measure.counted(), unknown(&measure)), (None, unknowns));
            assert!(measure.parts().is_empty(), "{measure:?}");
            let human = measure.human();
            assert!(human.contains(": unknown"), "{human}");
            assert_eq!(
                serde_json::to_value(&measure).unwrap()["counted"],
                Value::Null
            );
        }
    }
}

#[test]
fn the_attention_accepted_issues_took_is_shown_by_kind_and_summed() {
    let factory = Factory::of_goals(3);
    factory.lands_after_asking(1, 0, &owner_merges(), &["Which?", "When?"]);
    factory.lands(2, 0, &factory_merges());
    factory.lands_after_asking(3, 0, &owner_merges(), &["Why?"]);
    factory.sees(1, 1);
    factory.corrects(2, &[], 1);
    assert_eq!(
        factory.attention().counted(),
        Some((3, 1)),
        "A corrected issue is accepted only once it is seen"
    );
    factory.sees(2, 2);

    let attention = factory.attention();
    assert_eq!(parts(&attention), [2, 1, 1]);
    assert_eq!(
        (attention.counted(), unknown(&attention)),
        (Some((4, 2)), 1)
    );
    let human = attention.human();
    for said in ["4 over 2 ", "  2 questions", "  1 pull", "  1 correction"] {
        assert!(human.contains(said), "{said:?}: {human}");
    }
    let json = serde_json::to_value(&attention).unwrap();
    assert_eq!(
        (&json["counted"], &json["over"]),
        (&json!(4), &json!(2)),
        "{json}"
    );
}

#[test]
fn a_correction_counts_against_what_landed_before_it_and_not_what_landed_after() {
    let factory = Factory::with(vec![issue(1, None), issue(2, Some((REPO, 1)))]);
    factory.lands(1, 0, &factory_merges());
    factory.corrects(1, &[], 1);
    factory.lands(2, 1, &factory_merges());
    let verified = factory.verified();
    assert_eq!((verified.counted(), unknown(&verified)), (Some((0, 1)), 1));
    factory.sees(1, 1);
    assert_eq!(factory.verified().counted(), Some((1, 2)));
    assert_eq!(
        parts(&factory.attention()),
        [0, 0, 1],
        "The goal of two issues was corrected once"
    );
}

#[test]
fn an_issue_landed_again_stays_corrected_and_waits_to_be_accepted() {
    let factory = Factory::of_goals(1);
    let first = factory.lands(1, 0, &factory_merges());
    factory.corrects(1, &[], 1);
    let again = factory.lands(1, 2, &factory_merges());
    assert_ne!(first, again);
    assert_eq!(factory.verified().counted(), Some((0, 1)));
    let attention = factory.attention();
    assert_eq!((attention.counted(), unknown(&attention)), (None, 1));
    factory.sees(1, 3);
    assert_eq!(factory.verified().counted(), Some((0, 1)));
    assert_eq!(factory.attention().counted(), Some((1, 1)));
}

#[test]
fn a_correction_extended_to_another_goal_took_the_owner_one_correction() {
    let factory = Factory::of_goals(2);
    for number in [1, 2] {
        factory.lands(number, 0, &factory_merges());
    }
    factory.corrects(1, &[2], 1);
    factory.sees(2, 2);
    assert_eq!(factory.attention().counted(), Some((1, 1)));
    factory.sees(1, 2);
    assert_eq!(factory.attention().counted(), Some((1, 2)));
}

#[test]
fn a_landing_whose_goal_or_merger_is_not_known_is_unknown_with_its_reason() {
    let factory = Factory::with(vec![issue(1, None), issue(2, Some(("o/other", 1)))]);
    factory.lands(1, 0, &json!({}));
    factory.lands(2, 0, &factory_merges());
    factory.lands(9, 0, &factory_merges());
    factory.sees(1, 1);

    let verified = factory.verified();
    assert_eq!((verified.counted(), unknown(&verified)), (Some((1, 1)), 2));
    let attention = factory.attention();
    assert_eq!((attention.counted(), unknown(&attention)), (None, 3));
    let human = attention.human();
    for why in ["another repo", "goals refresh", "who had to merge"] {
        assert!(human.contains(why), "{why:?}: {human}");
    }
}

#[test]
fn since_leaves_out_what_landed_and_was_corrected_before() {
    let factory = Factory::of_goals(1);
    factory.lands(1, 0, &factory_merges());
    factory.corrects(1, &[], 1);
    factory.lands(1, 10, &factory_merges());
    factory.sees(1, 11);
    let recent = factory.since(Some(at(10)));
    let counted: Vec<_> = recent.measures[..4].iter().map(Measure::counted).collect();
    assert_eq!(counted, [Some((1, 1)), Some((0, 1)), None, Some((0, 1))]);
    let none = factory.since(Some(at(11)));
    assert!(none.measures[..4].iter().all(|it| it.counted().is_none()));
}

#[test]
fn a_mistake_named_on_two_goals_is_repeated_over_all_corrections_and_an_unnamed_one_is_unknown() {
    let factory = Factory::of_goals(3);
    factory.corrects_naming(1, &[], Some("scope-narrowed"), 1);
    factory.sees(1, 2);
    factory.corrects_naming(2, &[], Some("scope-narrowed"), 3);
    factory.corrects(3, &[], 4);

    let measure = factory.since(Some(at(9))).measures.swap_remove(4);
    assert_eq!(measure, factory.repeated(), "Repetition has no period");
    assert_eq!((measure.counted(), unknown(&measure)), (Some((1, 3)), 1));
    let json = serde_json::to_value(&measure).unwrap();
    assert_eq!(
        json["repeated"],
        json!([{"mistake": "scope-narrowed", "goals": [1, 2]}])
    );
    let human = measure.human();
    for said in [
        "1 over 3 corrections",
        "scope-narrowed: goals #1, #2",
        "1 unknown",
    ] {
        assert!(human.contains(said), "{said:?}: {human}");
    }
}

#[test]
fn a_mistake_named_twice_on_one_goal_is_not_repeated() {
    let factory = Factory::of_goals(2);
    factory.corrects_naming(1, &[], Some("scope-narrowed"), 1);
    factory.corrects_naming(1, &[], Some("scope-narrowed"), 2);
    factory.corrects_naming(2, &[], Some("wrong-reader"), 3);
    let measure = factory.repeated();
    assert_eq!((measure.counted(), unknown(&measure)), (Some((0, 3)), 0));
    assert!(measure.repeated().is_empty(), "{measure:?}");
}

#[test]
fn a_named_correction_extended_to_a_second_goal_names_both_and_counts_once() {
    let factory = Factory::of_goals(2);
    factory.corrects_naming(1, &[2], Some("scope-narrowed"), 1);
    let measure = factory.repeated();
    assert_eq!(measure.counted(), Some((1, 1)));
    assert_eq!(measure.repeated()[0].goals, [1, 2].into());
}

#[test]
fn with_no_mistake_named_whether_one_was_repeated_is_unknown_and_not_zero() {
    let factory = Factory::of_goals(1);
    let human = factory.repeated().human();
    assert!(human.contains(": unknown, with no corrections"), "{human}");
    factory.corrects(1, &[], 1);
    let measure = factory.repeated();
    assert_eq!((measure.counted(), unknown(&measure)), (None, 1));
    let human = measure.human();
    assert!(human.contains(": unknown for all 1 corrections"), "{human}");
}

#[test]
fn a_correction_recorded_before_mistakes_had_names_is_read_as_unnamed() {
    let factory = Factory::of_goals(1);
    factory.corrects(1, &[], 1);
    let changed = factory
        .store()
        .sql()
        .unwrap()
        .execute(
            "UPDATE transition SET detail = json_remove(detail, '$.mistake') WHERE machine = 'owner_view'",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
    assert_eq!(unknown(&factory.repeated()), 1);
}

#[test]
fn the_landed_issues_the_owner_corrected_are_counted_and_the_latest_three_named() {
    let factory = Factory::of_goals(6);
    let units: Vec<UnitId> = (1..=6)
        .map(|number| factory.lands(number, 0, &factory_merges()))
        .collect();
    factory.sees(1, 1);
    for goal in [5, 2, 4, 3] {
        factory.corrects(goal, &[], 1);
    }
    let corrected = factory.since(None).measures.swap_remove(3);
    assert_eq!(
        (corrected.counted(), unknown(&corrected)),
        (Some((4, 5)), 1)
    );
    let named: Vec<UnitId> = corrected.recent().iter().map(|named| named.unit).collect();
    assert_eq!(named, [units[2], units[3], units[1]]);
    let human = corrected.human();
    assert!(
        human.contains(&format!("Work (unit {})", units[2])),
        "{human}"
    );
}
