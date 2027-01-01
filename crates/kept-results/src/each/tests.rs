use std::convert::Infallible;

use serde::Deserialize;

use super::*;

#[derive(Default)]
struct OnlyMemory {
    kept: BTreeMap<String, String>,
    refuses: Option<String>,
    batches: Vec<usize>,
    waited: Vec<bool>,
}

impl Shelf for OnlyMemory {
    type Error = Infallible;

    fn read(&mut self, wanted: &[String]) -> Result<BTreeMap<String, String>, Infallible> {
        Ok(wanted
            .iter()
            .filter_map(|key| Some((key.clone(), self.kept.get(key)?.clone())))
            .collect())
    }

    fn claim(&mut self, wait: bool) -> Result<Turn, Infallible> {
        self.waited.push(wait);
        Ok(self.refuses.clone().map_or(Turn::Yours, Turn::NotKept))
    }

    fn keep(&mut self, made: BTreeMap<String, String>) -> Result<Option<String>, Infallible> {
        self.batches.push(made.len());
        self.kept.extend(made);
        Ok(None)
    }
}

fn doubled(items: Vec<usize>) -> Result<Vec<usize>, String> {
    Ok(items.into_iter().map(|item| item * 2).collect())
}

#[test]
fn only_what_is_missing_is_made_once_and_results_come_in_the_order_of_the_items() {
    let mut shelf = OnlyMemory::default();
    let first = each(&mut shelf, &[3, 1, 3, 2], AFew::AreMade, doubled).unwrap();
    assert_eq!((first.results, first.made), (vec![6, 2, 6, 4], 3));
    let mut asked = Vec::new();
    let second = each(&mut shelf, &[2, 9, 3], AFew::AreMade, |items| {
        asked.extend(items.clone());
        doubled(items)
    })
    .unwrap();
    assert_eq!((second.results, second.made), (vec![4, 18, 6], 1));
    assert_eq!(asked, [9]);
}

#[test]
fn a_first_batch_is_small_and_quick_ones_grow() {
    let mut shelf = OnlyMemory::default();
    let items: Vec<usize> = (0..1000).collect();
    let got = each(&mut shelf, &items, AFew::AreMade, doubled).unwrap();
    assert_eq!(got.made, 1000);
    assert_eq!(shelf.batches, [32, 128, 512, 328]);
    assert_eq!(next_batch(32, Duration::from_secs(20)), 32);
    assert_eq!(next_batch(32, Duration::from_secs(60)), 16);
    assert_eq!(next_batch(1, Duration::from_secs(60)), 1);
}

#[derive(Debug, Serialize, Deserialize)]
struct LeavesOneOut {
    text: String,
    #[serde(skip)]
    left_out: usize,
}

#[test]
fn what_the_key_leaves_out_does_not_reach_the_code_that_makes_the_result() {
    let item = LeavesOneOut {
        text: String::from("a"),
        left_out: 7,
    };
    let got = each(
        &mut OnlyMemory::default(),
        &[item],
        AFew::AreMade,
        |items| Ok::<_, String>(items.iter().map(|item| item.left_out).collect()),
    )
    .unwrap();
    assert_eq!(got.results, [0]);
}

#[test]
fn a_kept_result_that_no_longer_reads_is_made_again() {
    let mut shelf = OnlyMemory::default();
    let _ = each(&mut shelf, &[1], AFew::AreMade, doubled).unwrap();
    for kept in shelf.kept.values_mut() {
        *kept = String::from("\"another shape\"");
    }
    let got = each(&mut shelf, &[1], AFew::AreMade, doubled).unwrap();
    assert_eq!((got.results, got.made), (vec![2], 1));
}

#[test]
fn with_nowhere_to_keep_them_all_are_made_at_once_and_it_says_why() {
    let mut shelf = OnlyMemory {
        refuses: Some(String::from("no room")),
        ..OnlyMemory::default()
    };
    let items: Vec<usize> = (0..100).collect();
    let mut calls = 0;
    let got = each(&mut shelf, &items, AFew::AreMade, |items| {
        calls += 1;
        doubled(items)
    })
    .unwrap();
    assert_eq!((got.made, calls), (100, 1));
    assert_eq!(got.not_kept.as_deref(), Some("no room"));
}

#[test]
fn a_wrong_number_of_results_is_refused_and_a_failure_keeps_nothing_of_its_batch() {
    let mut shelf = OnlyMemory::default();
    let short = each(&mut shelf, &[1, 2], AFew::AreMade, |_| {
        Ok::<_, String>(vec![1])
    });
    assert!(matches!(
        short,
        Err(Failed::Problem(Problem::Count { asked: 2, made: 1 }))
    ));
    let failed = each(&mut shelf, &[1, 2], AFew::AreMade, |_| {
        Err::<Vec<usize>, _>(String::from("no"))
    });
    assert!(matches!(failed, Err(Failed::Make(why)) if why == "no"));
    assert!(shelf.kept.is_empty());
}

#[test]
fn a_few_wait_for_another_only_where_that_is_asked_and_many_always_do() {
    let many: Vec<usize> = (0..=FIRST_BATCH).collect();
    for (items, a_few, waits) in [
        (&many[..1], AFew::AreMade, false),
        (&many[..1], AFew::WaitForAnother, true),
        (&many[..], AFew::AreMade, true),
    ] {
        let mut shelf = OnlyMemory::default();
        let _ = each(&mut shelf, items, a_few, doubled).unwrap();
        assert_eq!(shelf.waited.first(), Some(&waits), "{a_few:?}");
    }
}
