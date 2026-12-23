#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mining::{AddedLine, Carried, Kind, NamedUnit, SharedFix, shared_by};
use wf::UnitId;

fn added(path: &str, first: usize, text: &str) -> Vec<AddedLine> {
    text.lines()
        .zip(first..)
        .map(|(text, line)| AddedLine {
            path: path.to_owned(),
            line,
            text: text.to_owned(),
        })
        .collect()
}

fn found(works: &[Vec<Vec<AddedLine>>]) -> Vec<SharedFix> {
    let carried: Vec<Carried> = works
        .iter()
        .zip(1..)
        .map(|(stages, unit)| Carried {
            unit: NamedUnit {
                title: format!("Unit {unit}"),
                unit: UnitId(unit),
            },
            stages: stages.clone(),
        })
        .collect();
    shared_by(&carried)
}

fn found_in(texts: &[&str]) -> Vec<SharedFix> {
    let works: Vec<_> = texts
        .iter()
        .zip([1, 40, 700].into_iter().cycle())
        .map(|(text, first)| vec![added("src/a.rs", first, text)])
        .collect();
    found(&works)
}

fn lines_and_units(found: &[SharedFix]) -> Vec<(Vec<&str>, Vec<i64>)> {
    found
        .iter()
        .map(|fix| {
            (
                fix.lines.iter().map(String::as_str).collect(),
                fix.units.iter().map(|unit| unit.unit.0).collect(),
            )
        })
        .collect()
}

const HELPER: &str = "fn helper() {\n    let one = 1;\n    use_it(one);\n}";

#[test]
fn a_run_inside_otherwise_different_changes_is_shared_and_ends_where_they_part() {
    let first = format!("fn first() {{}}\n{HELPER}\nfn after_first() {{}}");
    let second = format!("{HELPER}\nfn after_second() {{}}");
    let shared = found_in(&[&first, &second]);
    assert_eq!(
        lines_and_units(&shared),
        [(HELPER.lines().collect(), vec![1, 2])]
    );
    assert_eq!(
        (
            shared[0].kind,
            shared[0].path.as_str(),
            shared[0].title.as_str()
        ),
        (Kind::SharedFix, "src/a.rs", "fn helper() {")
    );
}

#[test]
fn a_fix_of_three_lines_is_shared_though_its_last_line_only_closes() {
    for fix in [
        "fn at(second: i64) -> Timestamp {\n    Timestamp::from_second(second).unwrap()\n}",
        "if path.exists() {\n    return;\n}",
        "fn at(second: i64) -> Timestamp\n{\n    Timestamp::from_second(second).unwrap()\n}",
    ] {
        let first = format!("fn first() {{\n    one();\n}}\n\n{fix}");
        let second = format!("{fix}\n\nfn second() {{\n    two();\n}}");
        assert_eq!(
            lines_and_units(&found_in(&[&first, &second])),
            [(fix.lines().collect(), vec![1, 2])]
        );
    }
}

#[test]
fn whitespace_and_blank_lines_do_not_tell_two_runs_apart_or_change_the_name() {
    let elsewhere = "        fn helper() {\n\n\tlet  one = 1;\n    use_it(one);  \n        }\n";
    let shared = found_in(&[HELPER, elsewhere]);
    assert_eq!(
        lines_and_units(&shared),
        [(HELPER.lines().collect(), vec![1, 2])]
    );
    let other_way = found_in(&[elsewhere, HELPER]);
    assert_eq!(other_way[0].name, shared[0].name);
    assert_eq!(
        other_way[0].lines[1], "",
        "the first unit's lines are shown"
    );
}

#[test]
fn a_changed_word_an_unchanged_line_between_or_another_file_shares_nothing() {
    let renamed = HELPER.replace("use_it", "use_that");
    assert_eq!(found_in(&[HELPER, &renamed]), []);

    let whole = vec![added("src/a.rs", 1, HELPER)];
    let mut parted = added("src/a.rs", 1, "fn helper() {\n    let one = 1;");
    parted.extend(added("src/a.rs", 4, "    use_it(one);\n}"));
    assert_eq!(found(&[whole.clone(), vec![parted]]), []);
    assert_eq!(found(&[whole, vec![added("src/b.rs", 1, HELPER)]]), []);
}

#[test]
fn a_number_two_units_both_take_is_not_shared_with_the_lines_that_only_close_and_open() {
    let entry =
        |name: &str| format!("}},\nMigration {{\n    version: 41,\n    name: \"{name}\",\n}},");
    assert_eq!(found_in(&[&entry("one"), &entry("two")]), []);
    let last = |name: &str| format!("name: \"{name}\",\nversion: 41,\n}},\n}},");
    assert_eq!(found_in(&[&last("one"), &last("two")]), []);
    let head = |name: &str| {
        format!("{name}\nPRAGMA user_version = 37;\n\";\n\nconst AFTER: [&str; 36] = [\n{name}")
    };
    assert_eq!(found_in(&[&head("one"), &head("two")]), []);
    let migration = |name: &str| {
        format!(
            "    Migration {{\n        name: \"{name}\",\n        sql: VERSION_39,\n        then: None,\n    }},"
        )
    };
    assert_eq!(found_in(&[&migration("one"), &migration("two")]), []);
    for end in ["END;", ") STRICT;", ") STRICT, WITHOUT ROWID;"] {
        let sql = |name: &str| {
            format!(
                "const VERSION_39: &str = \"\n{name}\n{end}\nPRAGMA user_version = 39;\n\";\n\n{name}"
            )
        };
        assert_eq!(found_in(&[&sql("one"), &sql("two")]), [], "{end}");
    }
    let brackets = "    }\n    }\n\n    #[test]";
    assert_eq!(found_in(&[brackets, brackets]), []);
}

#[test]
fn the_lines_between_two_unrelated_tests_are_not_shared() {
    for last in ["Ok(())", "assert_eq!(version, 41);"] {
        let tests = |name: &str| {
            format!(
                "#[test]\nfn {name}() {{\n    {name}();\n    {last}\n}}\n\n#[test]\nfn {name}_again() {{\n    {name}(2);\n    {last}\n}}"
            )
        };
        assert_eq!(found_in(&[&tests("one"), &tests("two")]), [], "{last}");
    }
}

#[test]
fn a_unit_does_not_share_with_itself() {
    let twice = format!("{HELPER}\nfn between() {{}}\n{HELPER}");
    let now_and_before = vec![added("src/a.rs", 1, HELPER), added("src/a.rs", 9, HELPER)];
    assert_eq!(found_in(&[&twice]), []);
    assert_eq!(found(&[now_and_before]), []);
}

#[test]
fn a_run_of_fewer_units_is_told_only_when_it_shows_three_lines_more() {
    let two_more = format!("{HELPER}\nfn four() {{}}\nfn five() {{}}");
    let three_more = format!("{two_more}\nfn six() {{}}");
    let helper: Vec<&str> = HELPER.lines().collect();
    assert_eq!(
        lines_and_units(&found_in(&[&two_more, &two_more, HELPER])),
        [(helper.clone(), vec![1, 2, 3])]
    );
    assert_eq!(
        lines_and_units(&found_in(&[&three_more, &three_more, HELPER])),
        [
            (helper, vec![1, 2, 3]),
            (three_more.lines().collect(), vec![1, 2])
        ]
    );
}

#[test]
fn a_large_file_two_units_both_add_is_one_run() {
    let text: String = (0..30_000).map(|n| format!("line {n}\n")).collect();
    let shared = found_in(&[&text, &text]);
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].lines.len(), 30_000);
}

#[test]
fn a_large_file_of_repeated_lines_two_units_both_add_is_one_run() {
    for repeated in ["0,\n", "{\n\"n\": 0\n},\n"] {
        let text = repeated.repeat(20_000);
        let longer = format!("first\n{text}{repeated}last");
        for other in [&text, &longer] {
            let shared = found_in(&[&text, other]);
            assert_eq!(shared.len(), 1);
            assert_eq!(shared[0].lines.len(), text.lines().count());
        }
    }
}
