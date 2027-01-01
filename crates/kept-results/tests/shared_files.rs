#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use kept_results::{Error, Harness, Results};

type Made = Result<kept_results::Each<usize>, Error<String>>;

fn asked(results: &Results, mut meanwhile: impl FnMut()) -> Made {
    results.each(&Harness::none(), &[1, 2], |items| {
        meanwhile();
        Ok(items)
    })
}

#[test]
fn a_file_that_changed_since_it_was_named_or_while_results_are_made_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let rules = dir.path().join("rules");
    let write = |text: &str| std::fs::write(&rules, text).unwrap();
    write("one");
    let results = Results::named("ruled").file(&rules).unwrap();
    assert_eq!(asked(&results, || ()).unwrap().results, [1, 2]);
    let meanwhile = asked(&results, || write("two"));
    assert!(matches!(meanwhile, Err(Error::InputChanged { .. })));
    let before = asked(&results, || panic!("nothing is made of what changed"));
    assert!(matches!(before, Err(Error::InputChanged { .. })));
}

#[test]
fn a_file_that_is_not_there_is_told_where_it_is_named() {
    assert!(Results::named("ruled").file("/no/such/file").is_err());
}
