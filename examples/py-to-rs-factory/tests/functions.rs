#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../fixtures/mod.rs"]
mod fixtures;

use fixtures::catalogue::FUNCTIONS;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use py_to_rs_factory::Listing;
use serde_json::{Value, json};
use test_services::command_in_world;

struct Source {
    dir: tempfile::TempDir,
    text: String,
}

impl Source {
    fn of(files: &[(impl AsRef<Path>, impl AsRef<str>)]) -> Source {
        let dir = tempfile::tempdir().unwrap();
        for (file, text) in files {
            let path = dir.path().join("src").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text.as_ref()).unwrap();
        }
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        Source {
            dir,
            text: text_of(files),
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        run_in(self.dir.path(), args)
    }

    fn listed(&self) -> Names {
        Names::of(&said(self.run(&["--json", "functions", "src"])), &self.text)
    }
}

fn text_of(files: &[(impl AsRef<Path>, impl AsRef<str>)]) -> String {
    files
        .iter()
        .map(|(file, text)| format!("{}:\n{}\n", file.as_ref().display(), text.as_ref()))
        .collect()
}

fn run_in(dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_py-to-rs-factory"), dir)
        .args(args)
        .current_dir(dir)
        .env("WF_STATE_DIR", dir.join(".wf"))
        .output()
        .unwrap()
}

fn said(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

struct Cases {
    texts: Vec<String>,
    source: Source,
}

impl Cases {
    fn in_one_library<Files>(cases: impl IntoIterator<Item = Files>) -> Cases
    where
        Files: AsRef<[(&'static str, String)]>,
    {
        let mut texts = Vec::new();
        let mut numbered = Vec::new();
        for (at, files) in cases.into_iter().enumerate() {
            let files = files.as_ref();
            let modules: Vec<&str> = files.iter().map(|(file, _)| module_of(file)).collect();
            for (file, text) in files {
                numbered.push((
                    format!("{}{}.py", module_of(file), mark(at)),
                    with_marked(&modules, at, text),
                ));
            }
            texts.push(text_of(files));
        }
        Cases {
            texts,
            source: Source::of(&numbered),
        }
    }

    fn listed(&self) -> Vec<Names> {
        let shown: Value =
            serde_json::from_str(&said(self.source.run(&["--json", "functions", "src"]))).unwrap();
        let mut groups = vec![Vec::new(); self.texts.len()];
        for group in shown["groups"].as_array().unwrap() {
            let (at, group) = self.unmarked(&group.to_string());
            groups[at].push(serde_json::from_str::<Value>(&group).unwrap());
        }
        groups
            .into_iter()
            .zip(&self.texts)
            .map(|(groups, text)| Names::of(&json!({ "groups": groups }).to_string(), text))
            .collect()
    }

    fn words(&self) -> Vec<String> {
        let shown = said(self.source.run(&["functions", "src"]));
        let (names, _) = shown.split_once("\n\n").unwrap();
        let mut words = vec![String::new(); self.texts.len()];
        let mut at = 0;
        for line in names.lines() {
            if !line.starts_with(' ') {
                (at, _) = self.unmarked(line);
            }
            words[at].push_str(&line.replace(&mark(at), ""));
            words[at].push('\n');
        }
        words
    }

    fn unmarked(&self, shown: &str) -> (usize, String) {
        let found: Vec<usize> = (0..self.texts.len())
            .filter(|at| shown.contains(&mark(*at)))
            .collect();
        let [at] = found[..] else {
            let texts: Vec<&String> = found.iter().map(|at| &self.texts[*at]).collect();
            panic!(
                "the answer is about {} cases and not one: give a case that changes what is said about the others a library of its own: {shown} of {texts:#?}",
                found.len()
            );
        };
        (at, shown.replace(&mark(at), ""))
    }
}

fn module_of(file: &str) -> &str {
    file.strip_suffix(".py").unwrap()
}

fn mark(at: usize) -> String {
    format!("_case_{at}_")
}

fn with_marked(modules: &[&str], at: usize, text: &str) -> String {
    text.split_inclusive(|letter| !is_in_a_word(letter))
        .map(|piece| {
            let word = piece.trim_end_matches(|letter| !is_in_a_word(letter));
            match modules.contains(&word) {
                true => piece.replacen(word, &format!("{word}{}", mark(at)), 1),
                false => String::from(piece),
            }
        })
        .collect()
}

fn is_in_a_word(letter: char) -> bool {
    letter.is_alphanumeric() || letter == '_'
}

struct Names {
    groups: Vec<Vec<String>>,
    by_name: BTreeMap<String, Value>,
    text: String,
}

impl Names {
    fn of(shown: &str, text: &str) -> Names {
        let shown: Value = serde_json::from_str(shown).unwrap();
        let mut by_name = BTreeMap::new();
        let mut groups = Vec::new();
        for group in shown["groups"].as_array().unwrap() {
            let mut names = Vec::new();
            for listed in group.as_array().unwrap() {
                let name = listed["name"].as_str().unwrap().to_owned();
                names.push(name.clone());
                assert!(by_name.insert(name, listed.clone()).is_none(), "{listed}");
            }
            groups.push(names);
        }
        Names {
            groups,
            by_name,
            text: String::from(text),
        }
    }

    fn in_order(&self) -> Vec<&str> {
        self.groups.iter().flatten().map(String::as_str).collect()
    }

    fn get(&self, name: &str) -> &Value {
        self.by_name
            .get(name)
            .unwrap_or_else(|| panic!("{name} is not in {:?} of {}", self.in_order(), self.text))
    }

    fn whys(&self, name: &str) -> Vec<&str> {
        let listed = self.get(name);
        let whys: Vec<&str> = listed["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reason| reason["why"].as_str().unwrap())
            .collect();
        assert_eq!(
            listed["portable"],
            whys.is_empty(),
            "{listed} of {}",
            self.text
        );
        whys
    }

    fn place(&self, name: &str) -> usize {
        self.in_order()
            .iter()
            .position(|listed| *listed == name)
            .unwrap()
    }
}

const SHAPES: &str = r#"import functools
from functools import partial as fill

RATE = 3


def plain(total, count=RATE, *, digits: int = 2) -> float:
    if count < 0:
        raise ValueError("count")
    try:
        return round(total / count, digits)
    except ZeroDivisionError:
        raise


class Shelf:
    def price(self, total):
        return plain(total)


@functools.lru_cache
def kept(total):
    return plain(total)


def lines(text):
    for line in text.split("\n"):
        yield line


async def later(total):
    return plain(total)


half = fill(plain, count=2)
double = lambda total: plain(total) * 2
same = plain


def collected(texts):
    def each():
        yield from texts

    return list(each())
"#;

#[test]
fn every_public_name_is_listed_and_one_that_is_no_plain_function_says_why() {
    let listed = Source::of(&[("shapes.py", SHAPES)]).listed();
    let expected: [(&str, &[&str]); 10] = [
        ("shapes.RATE", &["value"]),
        ("shapes.plain", &[]),
        ("shapes.Shelf", &["class"]),
        ("shapes.kept", &["decorated", "not_understood"]),
        ("shapes.lines", &["generator"]),
        ("shapes.later", &["coroutine"]),
        ("shapes.half", &["partial"]),
        ("shapes.double", &[]),
        ("shapes.same", &["other_name_for"]),
        ("shapes.collected", &[]),
    ];
    assert_eq!(
        listed.in_order(),
        expected.map(|(name, _)| name),
        "a lister of plain functions leaves the others out"
    );
    for (name, whys) in expected {
        assert_eq!(listed.whys(name), whys, "{name}");
    }
}

#[test]
fn a_name_has_its_signature_its_calls_and_each_raise_with_its_line() {
    let listed = Source::of(&[("shapes.py", SHAPES)]).listed();
    let plain = listed.get("shapes.plain");
    assert_eq!(
        plain["signature"],
        "plain(total, count=RATE, *, digits: int=2) -> float"
    );
    assert_eq!(plain["line"], 7);
    assert_eq!(plain["reads"], json!(["shapes.RATE"]));
    assert_eq!(
        plain["raises"],
        json!([
            { "line": 9, "column": 8, "exception": "ValueError", "written": "raise ValueError('count')" },
            { "line": 13, "column": 8, "exception": null, "written": "raise" },
        ])
    );
    for caller in ["Shelf", "kept", "later", "half", "double"] {
        let caller = listed.get(&format!("shapes.{caller}"));
        assert_eq!(caller["calls"], json!(["shapes.plain"]), "{caller}");
    }
}

#[test]
fn a_call_that_cannot_be_resolved_is_listed_as_not_understood() {
    let source = Source::of(&[(
        "calls.py",
        "import calls\nTABLE = {'a': len}\nclass Shelf:\n    def fit(self): return 1\n\
         def by_name(name, x): return getattr(calls, name)(x)\n\
         def by_table(name, x): return TABLE[name](x)\n\
         def handed(call, x): return call(x)\n\
         def method(shelf): return shelf.fit()\n\
         def undefined(x): return missing(x)\n\
         def shadowed(by_name, x): return by_name(x)\n\
         def same_kind(x, y): return x.__class__(y)\n\
         def made_by(x, y): return x.default_factory(y)\n\
         def reached(x, name): return x.__getattribute__(name)\n\
         def text(x): return x.strip().lower()\n",
    )]);
    let listed = source.listed();
    for (name, call) in [
        ("by_name", "getattr(calls, name)(x)"),
        ("by_table", "TABLE[name](x)"),
        ("handed", "call(x)"),
        ("method", "shelf.fit()"),
        ("undefined", "missing(x)"),
        ("shadowed", "by_name(x)"),
        ("same_kind", "x.__class__(y)"),
        ("made_by", "x.default_factory(y)"),
        ("reached", "x.__getattribute__(name)"),
    ] {
        let name = format!("calls.{name}");
        assert_eq!(listed.whys(&name), ["not_understood"], "{name}");
        let shown = listed.get(&name);
        assert_eq!(shown["reasons"][0]["written"], call);
        assert_eq!(shown["calls"], json!([]), "{name}");
    }
    assert!(listed.whys("calls.text").is_empty());
    let words = said(source.run(&["functions", "src"]));
    assert!(
        words.contains("not understood at line 5: getattr(calls, name)(x)"),
        "{words}"
    );
}

#[test]
fn functions_that_call_each_other_are_one_group_and_callees_come_before_callers() {
    let source = Source::of(&[
        (
            "shop/a.py",
            "from .b import odd\nfrom shop import c\n\
             def first(n): return even(n)\n\
             def even(n): return n == 0 or odd(n - 1)\n\
             def alone(n): return n and alone(n - 1)\n\
             def mapped(ns): return list(map(c.last, ns))\n",
        ),
        (
            "shop/b.py",
            "import shop.a\ndef odd(n): return n != 0 and shop.a.even(n - 1)\n",
        ),
        ("shop/c.py", "def last(n): return n\n"),
    ]);
    let listed = source.listed();
    let together: Vec<&Vec<String>> = listed
        .groups
        .iter()
        .filter(|group| group.len() > 1)
        .collect();
    assert_eq!(together, [&["shop.a.even", "shop.b.odd"]]);
    assert_eq!(listed.get("shop.a.alone")["calls"], json!(["shop.a.alone"]));
    assert!(listed.place("shop.a.even") < listed.place("shop.a.first"));
    assert!(listed.place("shop.c.last") < listed.place("shop.a.mapped"));
    for name in listed.in_order() {
        assert!(listed.whys(name).is_empty(), "{name}");
    }
    let words = said(source.run(&["functions", "src"]));
    assert!(
        words.contains("one group with shop.b.odd: each needs the others"),
        "{words}"
    );
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| {
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect();
    found.sort();
    found
}

#[test]
fn a_module_that_writes_a_file_when_imported_leaves_no_file() {
    let source = Source::of(&[(
        "writes.py",
        "import pathlib\npathlib.Path(__file__).with_name('made').write_text('x')\n\
         open('made-here', 'w').close()\ndef f(x): return x\n",
    )]);
    let root = source.dir.path();
    let sources = root.join("src");
    let before = files_under(&sources);
    assert_eq!(source.listed().in_order(), ["writes.f"]);
    assert_eq!(files_under(&sources), before);
    assert!(!root.join("made-here").exists());
    let imported = Command::new("python3")
        .args(["-I", "-B", "-c"])
        .arg("import sys; sys.path.insert(0, 'src'); import writes")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(imported.status.success(), "{imported:?}");
    assert!(sources.join("made").exists() && root.join("made-here").exists());
}

fn names_in_words(words: &str) -> Vec<&str> {
    words
        .lines()
        .take_while(|line| !line.is_empty())
        .filter(|line| !line.starts_with(' '))
        .collect()
}

#[test]
fn the_words_and_json_list_the_same_names_in_the_same_order() {
    let source = Source::of(&[
        ("shapes.py", SHAPES),
        (
            "pairs/__init__.py",
            "from .deep import *\nfrom shapes import half\n",
        ),
        (
            "pairs/deep.py",
            "from os import *\ndef even(n): return n == 0 or odd(n - 1)\n\
             def odd(n): return n != 0 and even(n - 1)\ndef _unused(): return 1\n",
        ),
    ]);
    let words = said(source.run(&["functions", "src"]));
    let listed = source.listed();
    assert_eq!(names_in_words(&words), listed.in_order());
    assert!(listed.in_order().contains(&"pairs.half"));
    assert!(!words.contains("_unused"), "{words}");
}

#[test]
fn a_name_whose_answer_the_source_does_not_settle_says_so_and_so_do_its_callers() {
    let listed = Source::of(&[(
        "settled.py",
        "import os, random, time\n\
         SEEN = {}\nSTARTED = time.time()\nLIMIT = 3\n\
         def now(): return time.time()\n\
         def drawn(): return random.random()\n\
         def home(): return os.environ['HOME']\n\
         def _hidden(): return now()\n\
         def through(): return _hidden()\n\
         def remember(key): SEEN[key] = 1\n\
         def recall(key): return SEEN.get(key)\n\
         def since(): return STARTED\n\
         def limited(x): return min(x, LIMIT)\n\
         def twice(): return 1\n\
         def twice(): return 2\n\
         if LIMIT:\n    def sometimes(): return 1\n",
    )])
    .listed();
    for (name, whys) in [
        ("SEEN", &["value", "changed_while_running"] as &[&str]),
        ("STARTED", &["value", "not_understood"]),
        ("LIMIT", &["value"]),
        ("now", &["not_understood"]),
        ("drawn", &["not_understood"]),
        ("home", &["not_understood"]),
        ("_hidden", &["calls_unportable"]),
        ("through", &["calls_unportable"]),
        ("remember", &["reads_unsettled"]),
        ("recall", &["reads_unsettled"]),
        ("since", &["reads_unsettled"]),
        ("limited", &[]),
        ("twice", &["bound_more_than_once"]),
        ("sometimes", &["bound_only_sometimes"]),
    ] {
        assert_eq!(listed.whys(&format!("settled.{name}")), whys, "{name}");
    }
    assert_eq!(listed.get("settled._hidden")["public"], false);
}

#[test]
fn names_that_only_running_a_module_shows_are_listed_as_a_reason() {
    let listed = Source::of(&[
        ("star.py", "from os import *\ndef f(x): return len(x)\n"),
        ("dynamic.py", "globals()['made'] = 1\n"),
        ("asked.py", "def __getattr__(name): return name\n"),
        (
            "named.py",
            "__all__ = ['gone', '_kept']\ndef _kept(): return 1\ndef left_out(): return 1\n",
        ),
        ("computed.py", "__all__ = [name for name in 'ab']\n"),
        ("fast.so", ""),
    ])
    .listed();
    for module in ["star", "dynamic", "asked", "computed"] {
        assert_eq!(
            listed.whys(&format!("{module}.*")),
            ["binds_unread_names"],
            "{module}"
        );
    }
    assert_eq!(listed.whys("fast.*"), ["no_source"]);
    assert_eq!(listed.whys("star.f"), ["not_understood"]);
    assert_eq!(listed.whys("named.gone"), ["not_bound"]);
    assert!(listed.whys("named._kept").is_empty());
    assert!(!listed.by_name.contains_key("named.left_out"));
}

#[test]
fn a_change_to_all_that_is_not_read_is_listed_and_so_are_the_names_the_module_binds() {
    let price = "def price(x): return x\n";
    let within = [
        "def export(f):\n    __all__.append(f.__name__)\n    return f\n@export\n",
        "for n in ['price']: __all__.append(n)\n",
        "for n in ['price']: __all__ += [n]\n",
        "if len('a'): __all__.append('price')\n",
        "with open('a'): __all__.extend(['price'])\n",
        "def fill():\n    global __all__\n    __all__ = ['price']\nfill()\n",
        "def fill(names): names.append('price')\nfill(__all__)\n",
        "def fill():\n    names = __all__\n    names.append('price')\nfill()\n",
        "names = __all__\nnames.append('price')\n",
        "__all__ = names = []\nnames.append('price')\n",
        "__all__[:] = ['price']\n",
    ];
    let from_another = [
        "import named\nnamed.__all__.append('price')\n",
        "import named\nnamed.__all__ = ['price']\n",
        "import named\nnamed.__all__ += ['price']\n",
        "from named import __all__ as names\ndef fill(): names.append('price')\n",
        "def fill():\n    from named import __all__ as names\n    names.append('price')\n",
    ];
    let within_every_module = [
        "import sys\nsys.modules[__name__].__all__.append('price')\n",
        "def fill(module): module.__all__.append('price')\nimport named\nfill(named)\n",
        "def export(f):\n    f.__globals__['__all__'].append(f.__name__)\n    return f\n@export\n",
    ];
    let from_another_in_every_module =
        "import sys\ndef fill(f): sys.modules[f.__module__].__all__.append(f.__name__)\n";
    let of_one = |change: &str| vec![("named.py", format!("__all__ = []\n{change}{price}"))];
    let of_two = |change: &str| {
        vec![
            (
                "named.py",
                format!("__all__ = ['_kept']\ndef _kept(): return 1\n{price}"),
            ),
            ("other.py", String::from(change)),
        ]
    };
    let is_listed_within = |listed: &Names, change: &str| {
        assert_eq!(
            listed.whys("named.*").first(),
            Some(&"binds_unread_names"),
            "{change}"
        );
        assert_eq!(listed.get("named.price")["public"], true, "{change}");
    };
    let is_listed_from_another = |listed: &Names, change: &str| {
        assert_eq!(listed.whys("named.*"), ["binds_unread_names"], "{change}");
        assert_eq!(
            listed.get("named.*")["reasons"][0]["by"],
            "other.py",
            "{change}"
        );
        for name in ["named.price", "named._kept"] {
            assert_eq!(listed.get(name)["public"], true, "{change}");
        }
    };
    let through_a_star = vec![
        (
            "_named.py",
            String::from(
                "__all__ = []\ndef export(f):\n    __all__.append(f.__name__)\n    return f\n\
             @export\ndef _price(x): return x\n",
            ),
        ),
        ("shown.py", String::from("from _named import *\n")),
    ];
    let read = vec![
        (
            "a.py",
            String::from(
                "__all__ = ['f']\n__all__ += ['g']\ndef f(): return 1\ndef g(): return 1\ndef h(): return 1\n",
            ),
        ),
        (
            "b.py",
            String::from(
                "import a\nNAMES = a.__all__ + ['x']\nALL = [*a.__all__]\nfor n in a.__all__: pass\n\
             def has(n): return n in a.__all__\ndef names(): return sorted(a.__all__)\n",
            ),
        ),
    ];
    let mut answers = Cases::in_one_library(
        (within.iter().map(|change| of_one(change)))
            .chain(from_another.iter().map(|change| of_two(change)))
            .chain([through_a_star, read]),
    )
    .listed()
    .into_iter();
    for change in within {
        is_listed_within(&answers.next().unwrap(), change);
    }
    for change in from_another {
        is_listed_from_another(&answers.next().unwrap(), change);
    }
    for change in within_every_module {
        is_listed_within(&Source::of(&of_one(change)).listed(), change);
    }
    is_listed_from_another(
        &Source::of(&of_two(from_another_in_every_module)).listed(),
        from_another_in_every_module,
    );
    let through_a_star = answers.next().unwrap();
    assert_eq!(through_a_star.whys("shown.*"), ["binds_unread_names"]);
    let read = answers.next().unwrap();
    for name in ["a.*", "a.h", "b.*"] {
        assert!(!read.by_name.contains_key(name), "{name}");
    }
}

#[test]
fn an_all_that_is_bound_only_under_a_condition_does_not_hide_the_other_names() {
    let names = "def a(x): return x\ndef b(x): return x\n";
    let conditions = [
        "import sys\nif sys.version_info >= (3, 14):\n    __all__ = ['a']\n",
        "try:\n    import numpy\nexcept ImportError:\n    pass\nelse:\n    __all__ = ['a']\n",
        "if len('a'):\n    __all__ = ['a']\n    __all__ += ['a']\n",
    ];
    let with_a_star = |bound| {
        vec![
            ("named.py", format!("{bound}{names}")),
            ("starred.py", String::from("from named import *\n")),
        ]
    };
    let bound_first = vec![(
        "named.py",
        format!("__all__ = ['a']\nif len('a'):\n    __all__ += ['gone']\n{names}"),
    )];
    let mut answers =
        Cases::in_one_library(conditions.map(with_a_star).into_iter().chain([bound_first]))
            .listed()
            .into_iter();
    for bound in conditions {
        let listed = answers.next().unwrap();
        let whys = listed.whys("named.*");
        assert!(
            whys.iter().all(|why| *why == "binds_unread_names"),
            "{bound}"
        );
        assert_eq!(listed.whys("starred.*"), ["binds_unread_names"], "{bound}");
        for name in ["named.a", "named.b", "starred.b"] {
            assert_eq!(listed.get(name)["public"], true, "{name}: {bound}");
        }
    }
    let listed = answers.next().unwrap();
    assert_eq!(listed.in_order(), ["named.gone", "named.a"]);
}

#[test]
fn an_exception_is_plain_only_when_every_constructor_it_can_run_is_listed() {
    let source = |classes: &str| {
        format!(
            "import time, urllib.error\ndef other(self, text): self.at = time.time()\n\
             class Base(Exception):\n    def __init__(self, text): super().__init__(time.time())\n\
             {classes}\ndef f(x): raise Late(x)\n"
        )
    };
    let from_http_error = "class Late(urllib.error.HTTPError): pass";
    let not_plain = [
        "class Late(Base): pass",
        "class Middle(Base): pass\nclass Late(Middle): pass",
        "class Late(ValueError, Base): pass",
        from_http_error,
        "class Late(OSError): pass",
        "class Late(Exception): __init__ = other",
        "class Late(Exception): __new__: object = other",
        "class Late(Exception):\n    if len('a'):\n        def __init__(self, text): other(self, text)",
        "class Late(Exception):\n    for __init__ in [other]: pass",
        "class Late(Exception): locals()['__init__'] = other",
        "class Late(Exception): pass\nLate.__init__ = other",
        "class Late(Exception): pass\nsetattr(Late, '__init__', other)",
        "class Late(Exception): pass\ndef patch(): setattr(Late, '__init__', other)",
        "class Late(Exception):\n    __slots__ = ()\ndelattr(Late, '__slots__')",
        "class Late(Exception): pass\ndef patch(call): call(Late)",
        "class Meta(type): pass\nclass Late(Exception, metaclass=Meta): pass",
    ];
    let plain = [
        "class Late(Exception): pass",
        "class Middle(ValueError):\n    'Why.'\n    code = 3\nclass Late(Middle): ...",
        "class Late(Exception): pass\ndef is_late(kind): return issubclass(kind, Late)",
        "class Late(Exception): pass\ndef tell(call, x): call(isinstance(x, Late))",
    ];
    let cases = not_plain.iter().chain(&plain);
    let mut answers = Cases::in_one_library(cases.map(|classes| [("late.py", source(classes))]))
        .listed()
        .into_iter();
    for classes in not_plain {
        let listed = answers.next().unwrap();
        assert_eq!(listed.whys("late.f"), ["calls_unportable"], "{classes}");
        assert_eq!(
            listed.get("late.f")["calls"],
            json!(["late.Late"]),
            "{classes}"
        );
        if classes == from_http_error {
            assert_eq!(
                listed.get("late.Late")["reasons"][1]["written"],
                "urllib.error.HTTPError"
            );
        }
    }
    for classes in plain {
        let listed = answers.next().unwrap();
        assert!(listed.whys("late.f").is_empty(), "{classes}");
        assert_eq!(
            listed.get("late.f")["raises"][0]["exception"],
            "late.Late",
            "{classes}"
        );
    }
}

#[test]
fn an_import_inside_a_function_is_understood_only_when_its_full_path_is_listed() {
    let not_understood = [
        (
            "try:\n        import numpy\n    except Exception:\n        return False\n    return True",
            "numpy",
        ),
        ("import antigravity\n    return x", "antigravity"),
        ("import os.path as p\n    return x", "os.path"),
        ("from numpy import array\n    return x", "numpy.array"),
        ("from math import floor, sin\n    return x", "math.sin"),
        ("def inner():\n        import numpy\n    return x", "numpy"),
        (
            "from lazy import gone\n    return x",
            "from lazy import gone",
        ),
    ];
    let understood = vec![
        (
            "lazy.py",
            String::from(
                "def f(x):\n    from math import floor\n    return floor(x)\n\
             def g(x):\n    from other import h\n    import other\n    return h(x)\n",
            ),
        ),
        ("other.py", String::from("def h(x): return x\n")),
    ];
    let mut answers = Cases::in_one_library(
        not_understood
            .map(|(body, _)| vec![("lazy.py", format!("def f(x):\n    {body}\n"))])
            .into_iter()
            .chain([understood]),
    )
    .listed()
    .into_iter();
    for (body, named) in not_understood {
        let listed = answers.next().unwrap();
        assert_eq!(listed.whys("lazy.f"), ["not_understood"], "{body}");
        let written = &listed.get("lazy.f")["reasons"][0]["written"];
        assert_eq!(written, named, "{body}");
    }
    let listed = answers.next().unwrap();
    assert!(listed.whys("lazy.f").is_empty());
    assert!(listed.whys("lazy.g").is_empty());
    assert_eq!(listed.get("lazy.g")["calls"], json!(["other.h"]));
}

#[test]
fn a_function_handed_on_to_be_called_is_understood_only_when_its_body_is_read() {
    let listed = Source::of(&[(
        "handed.py",
        "import functools, handed, itertools, operator\nfrom functools import partial, reduce\n\
         TABLE = {'a': len}\nclass Shelf:\n    def fit(self): return 1\n\
         def rank(x): return -x\ndef make(): return rank\n\
         def mapped(call, xs): return list(map(call, xs))\n\
         def filtered(call, xs): return list(filter(call, xs))\n\
         def reduced(call, xs): return reduce(call, xs)\n\
         def keyed(call, xs): return sorted(xs, key=call)\n\
         def largest(call, xs): return max(xs, key=call or rank)\n\
         def sorts(call, xs): xs.sort(key=call)\n\
         def grouped(call, xs): return dict(itertools.groupby(xs, call))\n\
         def filled(call, xs): return list(map(partial(call, 1), xs))\n\
         def filled_key(call, xs): return list(map(partial(sorted, key=call), xs))\n\
         def until(call): return list(iter(call, 0))\n\
         def spread(xs): return list(map(*xs))\n\
         def options(xs, **more): return sorted(xs, **more)\n\
         def by_table(name, xs): return list(map(TABLE[name], xs))\n\
         def by_name(name, xs): return list(map(getattr(handed, name), xs))\n\
         def made(xs): return list(map(make(), xs))\n\
         def method(shelf, xs): return list(map(shelf.fit, xs))\n\
         def named(xs): return sorted(map(rank, xs), key=rank)\n\
         def read(xs):\n    def each(x): return x + 1\n    return list(map(each, xs))\n\
         def known(xs): return sorted(filter(None, map(str.strip, xs)), key=lambda x: rank(len(x)))\n\
         def picked(xs): return sorted(xs, key=operator.itemgetter(1))\n\
         def compared(xs): return max(xs, key=functools.cmp_to_key(lambda a, b: a - b))\n\
         def joined(xs, key): return ''.join(map(', '.join, xs)) + dict(key=key)['key']\n",
    )])
    .listed();
    for (name, call) in [
        ("mapped", "map(call, xs)"),
        ("filtered", "filter(call, xs)"),
        ("reduced", "reduce(call, xs)"),
        ("keyed", "sorted(xs, key=call)"),
        ("largest", "max(xs, key=call or rank)"),
        ("sorts", "xs.sort(key=call)"),
        ("grouped", "itertools.groupby(xs, call)"),
        ("filled", "partial(call, 1)"),
        ("filled_key", "partial(sorted, key=call)"),
        ("until", "iter(call, 0)"),
        ("spread", "map(*xs)"),
        ("options", "sorted(xs, **more)"),
        ("by_table", "map(TABLE[name], xs)"),
        ("by_name", "map(getattr(handed, name), xs)"),
        ("made", "map(make(), xs)"),
        ("method", "map(shelf.fit, xs)"),
    ] {
        let name = format!("handed.{name}");
        assert_eq!(listed.whys(&name), ["not_understood"], "{name}");
        assert_eq!(listed.get(&name)["reasons"][0]["written"], call);
    }
    for name in ["named", "read", "known", "picked", "compared", "joined"] {
        let name = format!("handed.{name}");
        assert!(listed.whys(&name).is_empty(), "{}", listed.get(&name));
    }
    for name in ["named", "known"] {
        let calls = &listed.get(&format!("handed.{name}"))["calls"];
        assert_eq!(calls, &json!(["handed.rank"]), "{name}");
    }
}

#[test]
fn a_replacement_is_understood_only_when_it_is_text_or_its_body_is_read() {
    let listed = Source::of(&[(
        "swap.py",
        "import functools, re\nPATTERN = re.compile('[aeiou]')\nBLANK = ' ' * 2\n\
         TABLE = {'a': len}\ndef upper(found): return found.group().upper()\n\
         def swapped(call, text): return re.sub('a', call, text)\n\
         def counted(call, text): return re.subn('a', repl=call, string=text)\n\
         def by_pattern(call, text): return PATTERN.sub(call, text)\n\
         def by_class(call, text): return re.Pattern.sub(PATTERN, call, text)\n\
         def compiled(call, text): return re.compile('a').subn(repl=call, string=text)\n\
         def by_table(name, text): return re.sub('a', TABLE[name], text)\n\
         def either(call, text): return re.sub('a', call or '-', text)\n\
         def filled(call, texts): return list(map(functools.partial(PATTERN.sub, call), texts))\n\
         def handed(calls, texts): return list(map(PATTERN.sub, calls, texts))\n\
         def left(calls, texts): return list(map(functools.partial(re.sub, 'a'), calls, texts))\n\
         def nested(calls, xs): return list(map(map, calls, xs))\n\
         def rebound(call, text):\n    new = '-'\n    def swap():\n        nonlocal new\n        new = call\n    swap()\n    return re.sub('a', new, text)\n\
         def constant(text): return re.sub('a', '-', text)\n\
         def shown(x, text): return PATTERN.sub(f'<{x}>', text)\n\
         def joined(x, text): return PATTERN.sub('<' + x + '>', text)\n\
         def cleaned(x, text): return re.sub('a', x.strip() if x else str(x), text)\n\
         def named(text): return re.sub('a', BLANK, text)\n\
         def local(x, text):\n    new = re.escape(x)\n    return re.sub('a', new, text)\n\
         def by_lambda(text): return PATTERN.sub(lambda found: found.group() * 2, text)\n\
         def by_name(text): return PATTERN.sub(upper, text)\n\
         def filled_text(texts): return list(map(functools.partial(PATTERN.sub, ''), texts))\n",
    )])
    .listed();
    for (name, call) in [
        ("swapped", "re.sub('a', call, text)"),
        ("counted", "re.subn('a', repl=call, string=text)"),
        ("by_pattern", "PATTERN.sub(call, text)"),
        ("by_class", "re.Pattern.sub(PATTERN, call, text)"),
        ("compiled", "re.compile('a').subn(repl=call, string=text)"),
        ("by_table", "re.sub('a', TABLE[name], text)"),
        ("either", "re.sub('a', call or '-', text)"),
        ("filled", "functools.partial(PATTERN.sub, call)"),
        ("handed", "map(PATTERN.sub, calls, texts)"),
        ("left", "functools.partial(re.sub, 'a')"),
        ("nested", "map(map, calls, xs)"),
        ("rebound", "re.sub('a', new, text)"),
    ] {
        let name = format!("swap.{name}");
        assert_eq!(listed.whys(&name), ["not_understood"], "{name}");
        assert_eq!(listed.get(&name)["reasons"][0]["written"], call);
    }
    for name in [
        "constant",
        "shown",
        "joined",
        "cleaned",
        "named",
        "local",
        "by_lambda",
        "by_name",
        "filled_text",
    ] {
        let name = format!("swap.{name}");
        assert!(listed.whys(&name).is_empty(), "{}", listed.get(&name));
    }
    assert_eq!(
        listed.get("swap.by_name")["calls"],
        json!(["swap.upper"]),
        "a replacement whose body is read is called"
    );
}

#[test]
fn a_decorator_on_an_inner_definition_is_a_call() {
    let listed = Source::of(&[(
        "wraps.py",
        "import functools\ndef rank(f): return f\n\
         def outer(wrap, x):\n    @wrap\n    def inner(y): return y\n    return inner(x)\n\
         def unused(wrap, x):\n    @wrap\n    def inner(y): return y\n    return x\n\
         def made(wrap, x):\n    @wrap(1)\n    def inner(y): return y\n    return x\n\
         def shaped(wrap, x):\n    @wrap\n    class Inner: pass\n    return x\n\
         def based(base, x):\n    class Inner(base): pass\n    return x\n\
         def known(x):\n    @rank\n    def inner(y): return y\n    return inner(x)\n\
         def plain(x):\n    def inner(y): return y\n    return inner(x)\n",
    )])
    .listed();
    for (name, calls) in [
        ("outer", &["wrap", "inner(x)"] as &[&str]),
        ("unused", &["wrap"]),
        ("made", &["wrap(1)"]),
        ("shaped", &["wrap"]),
        ("based", &["base"]),
        ("known", &["inner(x)"]),
    ] {
        let name = format!("wraps.{name}");
        let written: Vec<&str> = listed.get(&name)["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reason| reason["written"].as_str().unwrap())
            .collect();
        assert!(
            listed
                .whys(&name)
                .iter()
                .all(|why| *why == "not_understood"),
            "{name}"
        );
        assert_eq!(written, calls, "{name}");
    }
    assert_eq!(listed.get("wraps.known")["calls"], json!(["wraps.rank"]));
    assert!(listed.whys("wraps.plain").is_empty());
}

#[test]
fn a_default_that_a_function_changes_or_uses_up_is_not_settled() {
    let source = |function: &str| {
        format!(
            "import functools, heapq, itertools\nfrom decimal import Decimal\n\
             SEEN = []\nNAMES = ('a', 'b')\n{function}\n"
        )
    };
    let changed = [
        "def f(numbers=itertools.count()): return next(numbers)",
        "def f(x, numbers=itertools.count()): return list(zip(x, numbers))",
        "def f(numbers=(n for n in 'ab')): return list(numbers)",
        "def f(x, numbers=NAMES, seen=[]): seen.append(x); return len(seen)",
        "def f(x, *, seen={}): seen[x] = 1; return len(seen)",
        "def f(x, seen={'n': 0}): seen['n'] += x; return seen['n']",
        "def f(x, seen=[]): seen += [x]; return len(seen)",
        "def f(x, seen=([], 0)): seen[0].append(x); return len(seen[0])",
        "def f(x, seen=[n for n in 'ab']): heapq.heappush(seen, x); return seen[0]",
        "def f(xs, seen=dict()): return list(map(seen.setdefault, xs))",
        "def f(xs, seen=[]): return list(map(functools.partial(heapq.heappush, seen), xs))",
        "def f(x, seen=[]):\n    def add(): seen.append(x)\n    add()\n    return len(seen)",
        "def f(x, seen=[]):\n    def add(to=seen): to.append(x)\n    add()\n    return len(seen)",
        "f = lambda x, seen=[]: seen.append(x) or len(seen)",
    ];
    let of_the_module = "def f(x, seen=SEEN): seen.append(x)\ndef read(): return SEEN";
    let unchanged = [
        "def f(x, seen=[1, 2]): return x in seen and len(seen)",
        "def f(x, seen={'a': 1}): return seen.get(x, 0) + seen['a']",
        "def f(x, seen=[1]): seen = seen + [x]; return seen",
        "def f(x, total=Decimal('0')): total += x; return total",
        "def f(x, count=0): count += x; return count",
        "def f(x, names=NAMES): names = list(names); names.append(x); return names",
        "def f(x, seen=None):\n    seen = [] if seen is None else seen\n    seen.append(x)\n    return seen",
        "def f(x):\n    def add(y, seen=[]): seen.append(y); return len(seen)\n    return add(x)",
    ];
    let cases = Cases::in_one_library(
        (changed.iter().chain([&of_the_module]).chain(&unchanged))
            .map(|function| [("state.py", source(function))]),
    );
    let mut answers = cases.listed().into_iter();
    for (function, words) in changed.into_iter().zip(cases.words()) {
        let listed = answers.next().unwrap();
        let whys = listed.whys("state.f");
        assert_eq!(whys.first(), Some(&"changes_its_default"), "{function}");
        assert_eq!(whys.len() > 1, function.contains("heapq"), "{function}");
        assert!(
            words.contains("which Python makes once"),
            "{function}: {words}"
        );
    }
    let listed = answers.next().unwrap();
    assert_eq!(
        listed.whys("state.SEEN"),
        ["value", "changed_while_running"]
    );
    assert_eq!(listed.whys("state.f"), ["reads_unsettled"]);
    assert_eq!(listed.whys("state.read"), ["reads_unsettled"]);
    for function in unchanged {
        let listed = answers.next().unwrap();
        assert!(
            listed.whys("state.f").is_empty(),
            "{function}: {}",
            listed.get("state.f")
        );
        assert_eq!(listed.whys("state.NAMES"), ["value"], "{function}");
    }
}

#[test]
fn a_library_value_changed_or_used_up_by_a_call_is_not_settled() {
    let source = |value: &str, change: &str| {
        format!(
            "import bisect, functools, heapq, itertools, operator, random, re, state, struct\n\
             VALUE = {value}\n\
             def change(x): {change}\n\
             def read(): return VALUE\n"
        )
    };
    let changed = [
        ("itertools.count()", "return next(VALUE)"),
        ("itertools.count()", "return [n for n, _ in zip(VALUE, x)]"),
        ("(n for n in 'ab')", "return list(VALUE)"),
        ("iter('ab')", "return x in VALUE"),
        ("{'a': iter('ab')}", "return next(VALUE[x])"),
        ("[]", "heapq.heappush(VALUE, x)"),
        ("[]", "return heapq.heappop(VALUE)"),
        ("[]", "heapq.heapify(VALUE)"),
        ("[]", "return heapq.heapreplace(VALUE, x)"),
        ("[]", "return heapq.heappushpop(VALUE, x)"),
        ("[]", "bisect.insort(VALUE, x)"),
        ("[]", "bisect.insort_left(VALUE, x)"),
        ("[]", "bisect.insort_right(a=VALUE, x=x)"),
        ("[]", "operator.setitem(VALUE, 0, x)"),
        ("[]", "list.append(VALUE, x)"),
        ("[]", "VALUE.__setitem__(0, x)"),
        ("[]", "return list(map(VALUE.append, x))"),
        (
            "[]",
            "return list(map(functools.partial(heapq.heappush, VALUE), x))",
        ),
        ("bytearray(4)", "struct.pack_into('b', VALUE, 0, x)"),
        ("[]", "random.shuffle(VALUE)"),
        ("[]", "random.shuffle(state.VALUE)"),
        ("[]", "random.Random(3).shuffle(VALUE)"),
        ("[]", "x(VALUE)"),
        ("[]", "return list(map(x, [VALUE]))"),
        ("[]", "return functools.partial(x, VALUE)"),
        ("[]", "VALUE.change_somehow(x)"),
        ("[0]", "return [0 for VALUE[0] in x]"),
        ("[0]", "return {0: 0 for _ in x for VALUE[0] in x}"),
        ("[0]", "return list(0 for VALUE[0] in x)"),
        ("[[]]", "VALUE[0].change_somehow(x)"),
        ("bytearray(4)", "struct.Struct('b').pack_into(VALUE, 0, x)"),
        (
            "re.compile('a').finditer('aa')",
            "return [found for found in VALUE]",
        ),
    ];
    let unchanged = [
        ("[1, 2]", "return next(iter(VALUE))"),
        ("[1, 2]", "return next(n for n in VALUE if n > x)"),
        ("[1, 2]", "return sorted(VALUE)[x]"),
        ("[1, 2]", "return VALUE.index(x)"),
        ("list(map(str, [1]))", "return x in VALUE"),
    ];
    let cases = changed.iter().chain(&unchanged);
    let mut answers =
        Cases::in_one_library(cases.map(|(value, change)| [("state.py", source(value, change))]))
            .listed()
            .into_iter();
    for (_, change) in changed {
        let listed = answers.next().unwrap();
        let whys = listed.whys("state.VALUE");
        assert!(
            whys.starts_with(&["value", "changed_while_running"]),
            "{change}: {whys:?}"
        );
        assert_eq!(listed.whys("state.read"), ["reads_unsettled"], "{change}");
        assert!(
            listed.whys("state.change").contains(&"reads_unsettled"),
            "{change}"
        );
    }
    for (_, change) in unchanged {
        let listed = answers.next().unwrap();
        assert_eq!(listed.whys("state.VALUE"), ["value"], "{change}");
        assert!(listed.whys("state.change").is_empty(), "{change}");
    }
}

#[test]
fn a_library_value_that_the_module_changes_after_binding_it_is_not_settled() {
    let listed = Source::of(&[(
        "state.py",
        "import random, time\nITEMS = [1, 2]\nrandom.shuffle(ITEMS)\n\
         TIMES = {}\nTIMES['started'] = time.time()\nNAMES = ['a']\n\
         def items(): return len(ITEMS)\ndef times(): return TIMES['started']\n\
         def names(): return NAMES[0]\n",
    )])
    .listed();
    assert_eq!(listed.whys("state.items"), ["reads_unsettled"]);
    assert_eq!(listed.whys("state.times"), ["reads_unsettled"]);
    assert!(listed.whys("state.names").is_empty());
}

#[test]
fn a_global_name_that_a_function_binds_in_any_way_is_not_settled() {
    let changes = [
        "return [NAME := NAME + 1 for _ in xs]",
        "return [[NAME := 1 for _ in xs] for _ in xs]",
        "return list(NAME := x for x in xs)",
        "import json as NAME",
        "import NAME.below",
        "from math import floor as NAME",
        "def NAME(x): return x",
        "async def NAME(x): return x",
        "class NAME: pass",
        "type NAME = int",
        "try: pass\n    except ValueError as NAME: pass",
        "match xs:\n        case NAME: pass",
        "match xs:\n        case [1, *NAME]: pass",
        "match xs:\n        case {'a': 1, **NAME}: pass",
        "for NAME in xs: pass",
        "with xs as NAME: pass",
        "del NAME",
        "def inner(x=(NAME := 1)): return x",
    ];
    let bounds = [
        "NAME = 0",
        "def NAME(x): return x",
        "from math import floor as NAME",
        "def other(x): return x\nNAME = other",
    ];
    let mut texts: Vec<String> = bounds
        .iter()
        .flat_map(|bound| {
            changes.map(|change| {
                format!(
                    "{bound}\ndef change(xs):\n    global NAME\n    {change}\ndef read(): return NAME\n"
                )
            })
        })
        .collect();
    texts.push(String::from(
        "NAME = 0\ndef change(xs):\n    global NAME\n    return [NAME for NAME in xs]\n",
    ));
    let mut listed =
        Cases::in_one_library(texts.iter().map(|text| [("state.py", text.clone())])).listed();
    let own = listed.pop().unwrap();
    for (listed, text) in listed.iter().zip(&texts) {
        assert!(
            listed.whys("state.NAME").contains(&"changed_while_running"),
            "{text}"
        );
        for name in ["state.read", "state.change"] {
            assert!(
                listed
                    .whys(name)
                    .iter()
                    .any(|why| ["reads_unsettled", "calls_unportable"].contains(why)),
                "{name}: {text}"
            );
        }
    }
    assert_eq!(own.whys("state.NAME"), ["value"]);
    assert!(own.whys("state.change").is_empty());
}

#[test]
fn a_name_set_on_a_library_module_from_elsewhere_is_listed_or_not_settled() {
    let registered = |change: &str| {
        [
            (
                "shop.py",
                String::from(
                    "from _tax import rate\nfrom _deep import *\ndef price(x): return x\n\
                 def other(x): return x\ndef total(x): return price(x)\n\
                 def taxed(x): return rate(x)\ndef deep(x): return depth(x)\n",
                ),
            ),
            ("_tax.py", String::from("def rate(x): return x\n")),
            ("_deep.py", String::from("def depth(x): return x\n")),
            (
                "register.py",
                format!("import shop, sys\ndef g(x): return x\n{change}\n"),
            ),
        ]
    };
    let unread = |listed: &Names, change: &str| {
        let reasons = &listed.get("shop.*")["reasons"];
        assert_eq!(listed.whys("shop.*"), ["binds_unread_names"], "{change}");
        assert_eq!(reasons[0]["by"], "register.py", "{change}");
        assert_eq!(reasons[0]["line"], 3, "{change}");
    };
    let adds_a_name = [
        "shop.cost = g",
        "for shop.cost in [g]: pass",
        "setattr(shop, 'cost', g)",
        "def fill(): shop.cost = g",
        "def fill(): setattr(shop, 'cost', g)",
        "sys.modules['shop'].cost = g",
        "shop.__dict__['cost'] = g",
    ];
    let sets_any_name = [
        "def export(f): setattr(shop, f.__name__, f); return f",
        "def drop(name): delattr(shop, name)",
        "def fill(call): call(shop)",
        "def fill(**names): shop.__dict__.update(names)",
    ];
    let set_and_read = [("price", "total"), ("rate", "taxed"), ("depth", "deep")];
    let sets_a_name = |name: &str| {
        [
            format!("shop.{name} = g"),
            format!("del shop.{name}"),
            format!("setattr(shop, '{name}', g)"),
            format!("delattr(shop, '{name}')"),
            format!("def fill(): setattr(shop, '{name}', g)"),
            format!("object.__setattr__(shop, '{name}', g)"),
            format!("shop.__setattr__('{name}', g)"),
            format!("setattr(sys.modules['shop'], '{name}', g)"),
            format!("shop.__dict__['{name}'] = g"),
        ]
    };
    let set_on_a_function = "setattr(shop.price, 'cached', 1)";
    let only_read = "def pick(name): return getattr(shop, name)";
    let mut changes: Vec<String> = adds_a_name.map(String::from).to_vec();
    changes.extend(sets_any_name.map(String::from));
    changes.extend(set_and_read.iter().flat_map(|(name, _)| sets_a_name(name)));
    changes.extend([set_on_a_function, only_read].map(String::from));
    let mut answers = Cases::in_one_library(changes.iter().map(|change| registered(change)))
        .listed()
        .into_iter();
    for change in adds_a_name {
        let listed = answers.next().unwrap();
        unread(&listed, change);
        assert!(listed.whys("shop.price").is_empty(), "{change}");
    }
    for change in sets_any_name {
        let listed = answers.next().unwrap();
        unread(&listed, change);
        for name in ["price", "other", "total", "taxed", "deep"] {
            let whys = listed.whys(&format!("shop.{name}"));
            assert_eq!(
                whys.first(),
                Some(&"changed_while_running"),
                "{name}: {change}"
            );
        }
    }
    for (name, reader) in set_and_read {
        for change in sets_a_name(name) {
            let listed = answers.next().unwrap();
            let whys = listed.whys(&format!("shop.{name}"));
            assert_eq!(whys, ["changed_while_running"], "{change}");
            assert!(
                !listed.whys(&format!("shop.{reader}")).is_empty(),
                "{change}"
            );
            assert!(listed.whys("shop.other").is_empty(), "{change}");
            assert!(!listed.by_name.contains_key("shop.*"), "{change}");
        }
    }
    let cached = answers.next().unwrap();
    assert_eq!(cached.whys("shop.price"), ["changed_while_running"]);
    let picked = answers.next().unwrap();
    assert!(picked.whys("shop.price").is_empty());
    assert!(!picked.by_name.contains_key("shop.*"));
}

#[test]
fn a_name_outside_the_library_is_understood_only_when_its_full_path_is_listed() {
    let source = |function: &str| {
        format!(
            "import datetime, decimal, functools, hashlib, math, os\n\
             from datetime import date as day\nfrom decimal import Decimal, getcontext as context\n\
             {function}\n"
        )
    };
    let not_understood = [
        ("def f(n): decimal.setcontext(n)", "decimal.setcontext"),
        (
            "def f(): return decimal.getcontext().prec",
            "decimal.getcontext",
        ),
        ("def f(): return context().prec", "decimal.getcontext"),
        ("def f(): context().prec: int", "decimal.getcontext"),
        (
            "def f(x):\n    with decimal.localcontext(): return x / 3",
            "decimal.localcontext",
        ),
        (
            "def f(x): return Decimal.from_float(x)",
            "decimal.Decimal.from_float",
        ),
        ("def f(): return day.today()", "datetime.date.today"),
        (
            "def f(x): return datetime.datetime.timestamp(x)",
            "datetime.datetime.timestamp",
        ),
        (
            "def f(xs): return list(map(datetime.datetime.timestamp, xs))",
            "datetime.datetime.timestamp",
        ),
        (
            "def f(x): return datetime.datetime.astimezone(x)",
            "datetime.datetime.astimezone",
        ),
        ("def f(x): return x.timestamp()", "x.timestamp()"),
        ("def f(x): return x.quantize(1)", "x.quantize(1)"),
        ("def f(x): return math.sin(x)", "math.sin"),
        ("def f(): return math", "math"),
        ("def f(x): return hashlib.new(x)", "hashlib.new"),
        ("def f(x): return os.path.abspath(x)", "os.path.abspath"),
        ("def f(x): return hash(x)", "hash"),
        ("def f(x): return str.format(x)", "str.format"),
        ("def f(): return __debug__", "__debug__"),
        ("def f(xs): return list({x for x in xs})", "{x for x in xs}"),
        ("def f(x): return list({x, 'a'})", "{x, 'a'}"),
    ];
    let understood = [
        "def f(x): return math.floor(x)",
        "def f(x): return Decimal(x) + 1",
        "def f(x): return day.fromisoformat(x).isoformat()",
        "def f(x): return datetime.date.isoformat(x)",
        "def f(xs): return list(map(str.strip, xs))",
        "def f(x): return x in {1, 2}",
    ];
    let functions = not_understood.iter().map(|(function, _)| function);
    let cases = Cases::in_one_library(
        functions
            .chain(&understood)
            .map(|function| [("paths.py", source(function))]),
    );
    let mut answers = cases.listed().into_iter();
    for ((function, named), words) in not_understood.into_iter().zip(cases.words()) {
        let listed = answers.next().unwrap();
        assert_eq!(listed.whys("paths.f"), ["not_understood"], "{function}");
        let written = &listed.get("paths.f")["reasons"][0]["written"];
        assert_eq!(written, named, "{function}");
        assert!(
            words.contains("not understood at line ") && words.contains(named),
            "{function}: {words}"
        );
    }
    for function in understood {
        let listed = answers.next().unwrap();
        assert!(listed.whys("paths.f").is_empty(), "{function}");
    }
}

#[test]
fn the_list_of_names_outside_the_library_holds_functions_and_no_module() {
    let checked = Command::new("python3")
        .args(["-I", "-B", "-c"])
        .arg(
            r#"
import ast, inspect, pkgutil, sys
lists = {}
for node in ast.parse(sys.argv[1]).body:
    if isinstance(node, ast.Assign) and node.targets[0].id.endswith("THE_SAME_EVERY_TIME"):
        exec(compile(ast.Module([node], []), "lists", "exec"), lists)
assert "decimal.Decimal" in lists["THE_SAME_EVERY_TIME"]
for path in sorted(lists["THE_SAME_EVERY_TIME"]):
    found = pkgutil.resolve_name(path)
    if inspect.ismodule(found) or not callable(found):
        sys.exit(f"{path} is no function or class: list each function by its full path")
for path in sorted(lists["METHODS_THE_SAME_EVERY_TIME"]):
    if not inspect.isclass(pkgutil.resolve_name(path.rpartition(".")[0])):
        sys.exit(f"{path} is no method: move it to THE_SAME_EVERY_TIME")
"#,
        )
        .arg(include_str!("../src/functions.py"))
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[test]
fn an_attribute_set_on_anything_not_bound_inside_the_function_is_a_reason() {
    let source = |function: &str| {
        format!("import decimal\nclass Shelf: pass\nSHELF = Shelf()\n{function}\n")
    };
    let bound = "def f(x):\n    def inner(): return x\n    inner.count = 1\n    return inner()";
    let not_bound = [
        (
            "def f(n): decimal.getcontext().prec = n",
            "decimal.getcontext().prec",
        ),
        (
            "def f(n): decimal.DefaultContext.prec = n",
            "decimal.DefaultContext.prec",
        ),
        ("def f(n): SHELF.size = n", "SHELF.size"),
        ("def f(shelf): shelf.size = 1", "shelf.size"),
        ("def f(shelf): shelf.size += 1", "shelf.size"),
        ("def f(shelf): del shelf.size", "shelf.size"),
        (
            "def f(shelves): shelves[0].size, x = 1, 2",
            "shelves[0].size",
        ),
        (
            "def f(shelf, xs): return [0 for shelf.size in xs]",
            "shelf.size",
        ),
        (
            "def f(shelf, xs): return {x: 0 for x in xs for shelf.size in xs}",
            "shelf.size",
        ),
        (
            "def f(xs): return [0 for decimal.getcontext().prec in xs]",
            "decimal.getcontext().prec",
        ),
        (
            "def f(x):\n    made = x\n    made.top.size = 1",
            "made.top.size",
        ),
        (
            "def f(shelf):\n    def fill(): shelf.size = 1\n    fill()",
            "shelf.size",
        ),
    ];
    let functions = not_bound.iter().map(|(function, _)| *function);
    let cases = Cases::in_one_library(
        functions
            .chain([bound])
            .map(|function| [("sets.py", source(function))]),
    );
    let mut answers = cases.listed().into_iter();
    for ((function, set), words) in not_bound.into_iter().zip(cases.words()) {
        let listed = answers.next().unwrap();
        assert_eq!(
            listed.whys("sets.f").first(),
            Some(&"sets_an_attribute"),
            "{function}"
        );
        let written = &listed.get("sets.f")["reasons"][0]["written"];
        assert_eq!(written, set, "{function}");
        assert!(
            words.contains(&format!("sets {set}, an attribute of something")),
            "{function}: {words}"
        );
    }
    let listed = answers.next().unwrap();
    assert!(listed.whys("sets.f").is_empty(), "{}", listed.get("sets.f"));
}

#[test]
fn a_public_module_lists_each_library_name_it_imports_that_is_not_listed_already() {
    let private = "def each(total, n): return total / n\ndef _hidden(x): return x\n";
    let imports = ["from _price import *", "from _price import each"];
    let mut answers = Cases::in_one_library(imports.map(|import| {
        [
            ("_price.py", String::from(private)),
            ("price.py", format!("{import}\n")),
        ]
    }))
    .listed()
    .into_iter();
    for import in imports {
        let listed = answers.next().unwrap();
        assert_eq!(listed.in_order(), ["_price.each", "price.each"], "{import}");
        assert_eq!(listed.whys("price.each"), ["other_name_for"], "{import}");
        assert_eq!(listed.get("price.each")["signature"], import);
        assert_eq!(listed.get("price.each")["public"], true, "{import}");
        assert_eq!(listed.get("_price.each")["public"], false, "{import}");
        assert!(listed.whys("_price.each").is_empty(), "{import}");
    }
    let listed = Source::of(&[
        ("_price.py", private),
        ("_slow.py", private),
        (
            "shown.py",
            "import os\ndef f(x): return x\ndef _g(x): return x\n",
        ),
        (
            "uses.py",
            "import os\nfrom os import path\nfrom shown import f\nfrom shown import _g as g\n\
             from shown import gone\nimport _price as prices\n\
             try:\n    from _price import each\nexcept ImportError:\n    from _slow import each\n",
        ),
        ("starred.py", "from shown import *\n"),
        ("maybe.py", "if len('a'):\n    from _price import *\n"),
    ])
    .listed();
    let public: Vec<&str> = listed
        .in_order()
        .into_iter()
        .filter(|name| listed.get(name)["public"] == true)
        .collect();
    let mut expected = [
        ("shown.f", &[] as &[&str]),
        ("starred.f", &["other_name_for"]),
        ("maybe.each", &["bound_only_sometimes"]),
        ("uses.g", &["other_name_for"]),
        ("uses.gone", &["not_bound"]),
        ("uses.prices", &["other_name_for"]),
        (
            "uses.each",
            &["bound_only_sometimes", "bound_more_than_once"],
        ),
    ];
    for (name, whys) in expected {
        assert_eq!(listed.whys(name), whys, "{name}");
    }
    let mut public = public;
    public.sort_unstable();
    expected.sort_unstable();
    assert_eq!(public, expected.map(|(name, _)| name));
}

#[test]
fn a_package_given_as_the_library_is_an_error_that_names_the_folder_that_holds_it() {
    let source = Source::of(&[("catalogue/__init__.py", "def f(x): return x\n")]);
    let ran = source.run(&["functions", "src/catalogue"]);
    assert!(!ran.status.success() && ran.stdout.is_empty(), "{ran:?}");
    let error = String::from_utf8_lossy(&ran.stderr);
    assert!(
        error.contains("it is itself a package: name the folder that holds it, src"),
        "{error}"
    );
    let holder = Names::of(
        &said(source.run(&["--json", "functions", "src"])),
        &source.text,
    );
    assert_eq!(holder.in_order(), ["catalogue.f"]);
}

#[test]
fn a_library_that_cannot_be_read_is_an_error_and_lists_nothing() {
    for (file, text, why) in [
        ("broken.py", "def f(:\n", "broken.py is not Python"),
        ("notes.txt", "", "holds no Python source"),
    ] {
        let ran = Source::of(&[(file, text)]).run(&["functions", "src"]);
        assert!(!ran.status.success() && ran.stdout.is_empty(), "{ran:?}");
        let error = String::from_utf8_lossy(&ran.stderr);
        assert!(error.contains(why), "{error}");
    }
    let dir = tempfile::tempdir().unwrap();
    let missing = Listing::of(dir.path(), &dir.path().join("python3")).unwrap_err();
    assert!(missing.to_string().contains("python3: "), "{missing}");
}

#[test]
fn the_seeded_library_can_be_ported_except_the_function_that_reads_the_clock() {
    let dir = tempfile::tempdir().unwrap();
    let seeded = fixtures::seed(dir.path()).unwrap();
    let listed = Names::of(
        &said(run_in(&seeded.repo, &["--json", "functions"])),
        "the seeded library",
    );
    for function in &FUNCTIONS {
        let name = format!("catalogue.{0}.{0}", function.name);
        assert_eq!(
            listed.whys(&name).is_empty(),
            function.ports.is_some(),
            "{name}"
        );
    }
    assert_eq!(
        listed.whys("catalogue.days_since.days_since"),
        ["not_understood"]
    );
    assert_eq!(
        listed.get("catalogue.days_since.days_since")["reasons"][0]["written"],
        "datetime.date.today"
    );
    let caller = "catalogue.cost_per_page.cost_per_page";
    for callee in [
        "catalogue.price_each.price_each",
        "catalogue.page_count.page_count",
    ] {
        assert!(listed.place(callee) < listed.place(caller), "{callee}");
    }
}
