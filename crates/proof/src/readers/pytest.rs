use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};

use super::reported::{Checkout, Report, Tool};
use crate::other_tests::Language;
use crate::result_lines::Result as Line;
use crate::tests_seen::{INSIDE_A_MODULE, ReadTest};

const PYTHON: &str = "py";
const BEGINS_A_TEST_FILE: &str = "test_";
const ENDS_A_TEST_FILE: &str = "_test";
const SHARED_BY_TESTS: &str = "conftest.py";
const NOT_COLLECTED: &str = "collection failure";
const SUITE: &str = "testsuite";
const CASE: &str = "testcase";
const ROOTS: [(&str, &str); 2] = [
    ("<testsuites", "</testsuites>"),
    ("<testsuite", "</testsuite>"),
];

pub struct Pytest;

struct Case {
    class: String,
    name: String,
    result: Line,
    was_collected: bool,
}

struct Place {
    root: PathBuf,
    file: PathBuf,
}

struct Placed<'p> {
    places: &'p [Place],
    inside: String,
}

impl Tool for Pytest {
    fn reads(&self, path: &Path) -> bool {
        path.extension()
            .is_some_and(|extension| extension == PYTHON)
    }

    fn finds_by_default(&self, path: &Path) -> bool {
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| {
                stem.starts_with(BEGINS_A_TEST_FILE) || stem.ends_with(ENDS_A_TEST_FILE)
            })
    }

    fn keeps_beside_tests(&self, path: &Path) -> bool {
        path.file_name().is_some_and(|name| name == SHARED_BY_TESTS)
    }

    fn tests_in(&self, source: &str) -> Vec<ReadTest> {
        Language::Python.tests_in(source)
    }

    fn name_in_the_source<'n>(&self, reported: &'n str) -> &'n str {
        reported.split('[').next().unwrap_or(reported)
    }

    fn report(&self, output: &str, checkout: &Checkout) -> Report {
        let modules = Modules::of(checkout);
        let mut report = Report::default();
        for cases in documents_in(output) {
            report.is_there = true;
            let placed: Vec<(&Case, Placed<'_>)> = cases
                .iter()
                .filter_map(|case| Some((case, modules.place(case)?)))
                .collect();
            let root = the_only_root(&placed);
            for (case, Placed { places, inside }) in placed {
                let of_the_root = places.iter().find(|place| Some(&place.root) == root);
                let Some(Place { file, .. }) = of_the_root else {
                    let files = places.iter().map(|place| place.file.clone());
                    report.not_told_apart.extend(files);
                    continue;
                };
                if !case.was_collected {
                    if case.result == Line::Failed {
                        report.not_loaded.insert(file.clone());
                    }
                    continue;
                }
                report.saw(file.clone(), inside, case.result);
            }
        }
        report
    }
}

fn the_only_root<'p>(placed: &[(&Case, Placed<'p>)]) -> Option<&'p PathBuf> {
    let roots = placed
        .iter()
        .map(|(_, placed)| -> BTreeSet<&PathBuf> {
            placed.places.iter().map(|place| &place.root).collect()
        })
        .reduce(|all, of_one| all.intersection(&of_one).copied().collect())?;
    let mut roots = roots.into_iter();
    roots.next().filter(|_| roots.next().is_none())
}

struct Modules(BTreeMap<String, Vec<Place>>);

impl Modules {
    fn of(checkout: &Checkout) -> Modules {
        let mut modules: BTreeMap<String, Vec<Place>> = BTreeMap::new();
        for file in checkout.files.iter().filter(|file| Pytest.reads(file)) {
            for root in file.ancestors().skip(1) {
                let may_be_the_root =
                    root.starts_with(&checkout.dir) || checkout.dir.starts_with(root);
                let Ok(below) = file.strip_prefix(root) else {
                    continue;
                };
                if may_be_the_root {
                    let below = below.with_extension("");
                    let parts: Vec<_> = below.iter().map(|part| part.to_string_lossy()).collect();
                    modules.entry(parts.join(".")).or_default().push(Place {
                        root: root.to_owned(),
                        file: file.clone(),
                    });
                }
            }
        }
        Modules(modules)
    }

    fn place(&self, case: &Case) -> Option<Placed<'_>> {
        if case.class.is_empty() {
            return Some(Placed {
                places: self.0.get(&case.name).filter(|_| !case.was_collected)?,
                inside: String::new(),
            });
        }
        let ends = case.class.match_indices('.').map(|(at, _)| at);
        let ends: Vec<usize> = ends.chain([case.class.len()]).collect();
        ends.into_iter().rev().find_map(|end| {
            let (module, classes) = case.class.split_at(end);
            let inside = classes
                .split('.')
                .filter(|class| !class.is_empty())
                .chain([case.name.as_str()]);
            Some(Placed {
                places: self.0.get(module)?,
                inside: inside.collect::<Vec<_>>().join(INSIDE_A_MODULE),
            })
        })
    }
}

fn documents_in(output: &str) -> Vec<Vec<Case>> {
    let mut found = Vec::new();
    let mut rest = output;
    while let Some((begins, end)) = ROOTS
        .iter()
        .filter_map(|(begin, end)| Some((rest.find(begin)?, *end)))
        .min_by_key(|(at, _)| *at)
    {
        rest = &rest[begins..];
        let Some(length) = rest.find(end).map(|at| at + end.len()) else {
            rest = &rest[1..];
            continue;
        };
        match cases_in(&rest[..length]) {
            Some(cases) => {
                found.push(cases);
                rest = &rest[length..];
            }
            None => rest = &rest[1..],
        }
    }
    found
}

fn cases_in(document: &str) -> Option<Vec<Case>> {
    let mut reader = quick_xml::Reader::from_str(document);
    let mut cases: Vec<Case> = Vec::new();
    let mut open: Vec<String> = Vec::new();
    loop {
        let (tag, is_whole) = match reader.read_event().ok()? {
            Event::Start(tag) => (tag, false),
            Event::Empty(tag) => (tag, true),
            Event::End(_) => {
                open.pop();
                continue;
            }
            Event::Text(text) => {
                let holds_no_text = open.last().is_some_and(|tag| tag.starts_with(SUITE));
                if holds_no_text && !text.trim().is_empty() {
                    return None;
                }
                continue;
            }
            Event::Eof => return Some(cases),
            _ => continue,
        };
        let is_in_a_case = open.last().is_some_and(|tag| tag == CASE);
        if !is_whole {
            open.push(tag.name().as_ref().to_owned());
        }
        let result = match tag.name().as_ref() {
            CASE => {
                cases.push(Case {
                    class: said(&tag, "classname")?,
                    name: said(&tag, "name")?,
                    result: Line::Ok,
                    was_collected: true,
                });
                continue;
            }
            "failure" | "error" => Line::Failed,
            "skipped" => Line::Ignored,
            _ => continue,
        };
        let Some(case) = cases.last_mut().filter(|_| is_in_a_case) else {
            continue;
        };
        case.was_collected &= !said(&tag, "message")?.starts_with(NOT_COLLECTED);
        case.was_collected &= !case.class.is_empty();
        if case.result != Line::Failed {
            case.result = result;
        }
    }
}

fn said(tag: &BytesStart<'_>, name: &str) -> Option<String> {
    match tag.try_get_attribute(name).ok()? {
        Some(attribute) => attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .ok()
            .map(|value| value.into_owned()),
        None => Some(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkout(dir: &str, files: &[&str]) -> Checkout {
        Checkout {
            top: PathBuf::from("/top"),
            dir: PathBuf::from(dir),
            files: files.iter().map(PathBuf::from).collect(),
        }
    }

    fn shown(cases: &[(&str, &str)]) -> String {
        let cases: Vec<String> = cases
            .iter()
            .map(|(class, name)| {
                format!("<testcase classname=\"{class}\" name=\"{name}\" time=\"0\" />")
            })
            .collect();
        format!(
            "1 passed\n<?xml version=\"1.0\"?><testsuites><testsuite>{}</testsuite></testsuites>",
            cases.concat()
        )
    }

    #[test]
    fn a_class_name_is_a_file_below_the_one_root_that_fits_every_case() {
        let mirrored = ["tests/test_a.py", "web/tests/test_a.py", "web/test_b.py"];
        let (one, other) = (("tests.test_a", "test_x"), ("test_b", "test_y"));
        for (dir, cases, file) in [
            ("", vec![one, other], Some("web/tests/test_a.py")),
            (
                "",
                vec![one, ("web.test_b", "test_y")],
                Some("tests/test_a.py"),
            ),
            ("", vec![one], None),
        ] {
            let report = Pytest.report(&shown(&cases), &checkout(dir, &mirrored));
            match file {
                Some(file) => {
                    assert_eq!(report.not_told_apart, BTreeSet::new());
                    assert!(report.holds_test(file, "test_x"), "{cases:?}");
                }
                None => assert_eq!(report.not_told_apart.len(), 2),
            }
        }
        let beside = ["a/tests/test_a.py", "b/tests/test_a.py"];
        let report = Pytest.report(&shown(&[one]), &checkout("b", &beside));
        assert!(report.holds_test("b/tests/test_a.py", "test_x"));
    }

    #[test]
    fn names_are_unescaped_and_keep_their_classes_and_a_cut_report_is_none() {
        let whole = shown(&[("test_a.TestCart.TestIn", "test_x[&lt;1.5&gt;]")]);
        let files = checkout("", &["test_a.py"]);
        let report = Pytest.report(&whole, &files);
        assert!(report.holds_test("test_a.py", "TestCart::TestIn::test_x[<1.5>]"));
        let overwritten = whole.replacen("<testcase classname", "- generated xml", 1);
        for broken in [&whole[..whole.len() - 14], &overwritten] {
            assert!(!Pytest.report(broken, &files).is_there, "{broken}");
        }
    }
}
