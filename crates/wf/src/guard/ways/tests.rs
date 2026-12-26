use super::*;
use crate::guard::{Advice, Answer, Examples, Guard, Pattern};

const MAINS: MainsCode = MainsCode(());
const BY: AllowedBy<'_> = AllowedBy {
    name: "owner",
    why: "seen it",
};

fn declares(change: impl FnOnce(&mut Declared)) -> Declared {
    let mut declared = Declared::default();
    declared.add_pack(crate::guard::Pack {
        name: String::from("office"),
        guards: vec![Guard {
            name: String::from("x"),
            stops: Pattern::Where(|_| true),
            answer: Answer::Refuse,
            advice: Advice {
                reason: String::from("It breaks."),
                instead: String::from("Do this."),
            },
            examples: Examples::default(),
            looks_again: None,
            follows_commands: None,
            after_the_call: None,
            at_git: None,
        }],
    });
    change(&mut declared);
    declared
}

fn ways_in(declared: &Declared, ways: &Ways) -> Vec<Way> {
    declared.to_judge(ways).map(|held| held.way).collect()
}

#[test]
fn a_setting_the_code_ended_stays_ended_when_the_code_goes_back_and_is_told_once() {
    let dir = tempfile::tempdir().unwrap();
    let at = (dir.path(), crate::now());
    let ended = |declared: &Declared| {
        end_what_the_code_changed(&MAINS, declared, dir.path(), at.1)
            .unwrap()
            .ended()
    };
    let watches = declares(|declared| declared.watch_one("x"));
    let strict = declares(|_| {});
    set(&MAINS, &watches, "x", Way::Strict, BY, at).unwrap();
    let here = Ways::read(dir.path()).unwrap();
    assert_eq!(ways_in(&watches, &here), [Way::Strict]);
    assert_eq!(ended(&watches), []);
    let told = ended(&strict);
    let [one] = told.as_slice() else {
        panic!("{told:?}")
    };
    assert_eq!(
        (one.was, one.code_said, one.changed_to, one.why.as_str()),
        (Way::Strict, Way::Watching, Some(Way::Strict), "seen it")
    );
    let here = Ways::read(dir.path()).unwrap();
    assert_eq!(ways_in(&watches, &here), [Way::Watching]);
    note_told(&MAINS, &told, dir.path(), at.1).unwrap();
    assert_eq!(ended(&watches), []);
}

#[test]
fn a_code_that_sets_the_guard_in_another_way_goes_by_itself_and_one_without_the_guard_ends_nothing()
{
    let dir = tempfile::tempdir().unwrap();
    let at = (dir.path(), crate::now());
    let strict = declares(|_| {});
    set(&MAINS, &strict, "x", Way::Watching, BY, at).unwrap();
    let here = Ways::read(dir.path()).unwrap();
    assert_eq!(ways_in(&strict, &here), [Way::Watching]);
    let softened = declares(|declared| declared.soften_one("x"));
    assert_eq!(ways_in(&softened, &here), [Way::Softened]);
    let without = Declared::default();
    let kept = end_what_the_code_changed(&MAINS, &without, dir.path(), at.1).unwrap();
    assert_eq!(kept, here);
    let dropped = declares(|declared| declared.drop_one("x"));
    let ended = end_what_the_code_changed(&MAINS, &dropped, dir.path(), at.1).unwrap();
    assert_eq!(ended.ended()[0].changed_to, None);
}
