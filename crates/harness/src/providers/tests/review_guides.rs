use super::*;
use crate::review_guides::OBSERVED;

const WAVE: &str = "guides/wave.md";
const BOW: &str = "guides/bow.md";

fn guide(paths: &str) -> String {
    format!("+++\ncue = \"This may greet.\"\npaths = [\"{paths}\"]\n+++\nGreet once.\n")
}

fn factory_with(guides: &[(&str, &str)]) -> Factory {
    let factory = Factory::new(&[], None);
    for (file, paths) in guides {
        support::push_elsewhere(&factory.harness.origin, file, &guide(paths));
    }
    factory
}

fn review_prompt(factory: &Factory) -> String {
    let sql = factory.harness.sql();
    sql.query_row(
        "SELECT json_extract(input, '$.prompt') FROM effect WHERE kind = 'review' ORDER BY id",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

fn told_when(guides: &[(&str, &str)], work: SessionPlan) -> String {
    let factory = factory_with(guides);
    factory.session(work).session(passes());
    factory.work_until_it_opens();
    review_prompt(&factory)
}

fn observed(factory: &Factory) -> i64 {
    let sql = factory.harness.sql();
    sql.query_row(
        "SELECT count(*) FROM effect WHERE kind = 'observe' AND json_extract(input, '$.name') = ?1",
        [OBSERVED],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn a_review_names_the_guides_about_the_changed_files_and_is_otherwise_asked_as_without_any() {
    let without = told_when(&[], wrote());
    let of_other_files = told_when(&[(WAVE, "docs/**")], wrote());
    assert_eq!(of_other_files, without);
    let told = told_when(&[(WAVE, support::GREETING), (BOW, "docs/**")], wrote());
    assert!(
        told.contains(&format!(" changed: `{WAVE}`. Read those that matter")),
        "{told}"
    );
    assert!(!told.contains(BOW), "{told}");
    let line = told.strip_prefix(&without).unwrap();
    assert_eq!(line.lines().count(), 1, "{line}");
}

#[test]
fn a_guide_the_candidate_added_edited_or_took_away_is_named_as_changed_by_it() {
    let guides = [(WAVE, support::GREETING), (BOW, support::GREETING)];
    let told = told_when(
        &guides,
        SessionPlan {
            writes: vec![
                (WAVE.to_owned(), guide("docs/**")),
                (String::from("guides/nod.md"), guide(support::GREETING)),
            ],
            removes: vec![BOW.to_owned()],
            ..wrote()
        },
    );
    assert!(
        told.contains(&format!(
            "`{BOW}` (removed by this change); `guides/nod.md` (added by this change); `{WAVE}` (edited by this change). "
        )),
        "{told}"
    );
    assert!(told.contains(":PATH prints."), "{told}");
}

#[test]
fn a_replay_after_a_guide_landed_asks_the_review_what_it_asked_before() {
    let factory = factory_with(&[]);
    std::fs::write(factory.gh_state.join("checks"), FAILED).unwrap();
    factory.session(wrote()).session(passes());
    let opened = factory.work_until_it_opens();
    let before = review_prompt(&factory);
    support::push_elsewhere(&factory.harness.origin, WAVE, &guide(support::GREETING));
    let tree = lane::work_tree(&factory.harness.state_dir, opened[0].unit, 1);
    support::git(&tree, &["fetch", "-q", "origin"]);
    std::fs::create_dir_all(tree.join("guides")).unwrap();
    std::fs::write(tree.join(WAVE), guide(support::GREETING)).unwrap();
    std::fs::write(factory.gh_state.join("checks"), PASSED).unwrap();
    let settled = factory.work();
    let last = settled.last().unwrap();
    assert!(matches!(last.ended, Ok(Outcome::Landed(_))), "{settled:?}");
    assert_eq!(last.attempt, 1);
    assert_eq!(factory.asked(), ["claude", "claude"]);
    assert_eq!(review_prompt(&factory), before);
    assert_eq!(observed(&factory), 1);
}
