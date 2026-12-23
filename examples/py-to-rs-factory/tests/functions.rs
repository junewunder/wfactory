#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use py_to_rs_factory::{FUNCTIONS, Listing};
use serde_json::{Value, json};

struct Source {
    dir: tempfile::TempDir,
}

impl Source {
    fn of(files: &[(&str, &str)]) -> Source {
        let dir = tempfile::tempdir().unwrap();
        for (file, text) in files {
            let path = dir.path().join("src").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        Source { dir }
    }

    fn run(&self, args: &[&str]) -> Output {
        run_in(self.dir.path(), args)
    }

    fn listed(&self) -> Names {
        Names::of(&said(self.run(&["--json", "functions"])))
    }
}

fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_py-to-rs-factory"))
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

struct Names {
    groups: Vec<Vec<String>>,
    by_name: BTreeMap<String, Value>,
}

impl Names {
    fn of(shown: &str) -> Names {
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
        Names { groups, by_name }
    }

    fn in_order(&self) -> Vec<&str> {
        self.groups.iter().flatten().map(String::as_str).collect()
    }

    fn get(&self, name: &str) -> &Value {
        self.by_name
            .get(name)
            .unwrap_or_else(|| panic!("{name} is not in {:?}", self.in_order()))
    }

    fn whys(&self, name: &str) -> Vec<&str> {
        let listed = self.get(name);
        let whys: Vec<&str> = listed["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reason| reason["why"].as_str().unwrap())
            .collect();
        assert_eq!(listed["portable"], whys.is_empty(), "{listed}");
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
        ("shapes.kept", &["decorated"]),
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
            { "line": 9, "exception": "ValueError", "written": "raise ValueError('count')" },
            { "line": 13, "exception": null, "written": "raise" },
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
    ] {
        let name = format!("calls.{name}");
        assert_eq!(listed.whys(&name), ["not_understood"], "{name}");
        let shown = listed.get(&name);
        assert_eq!(shown["reasons"][0]["written"], call);
        assert_eq!(shown["calls"], json!([]), "{name}");
    }
    assert!(listed.whys("calls.text").is_empty());
    let words = said(source.run(&["functions"]));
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
    let words = said(source.run(&["functions"]));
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
    let words = said(source.run(&["functions"]));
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
        ("STARTED", &["value", "reads_the_clock"]),
        ("LIMIT", &["value"]),
        ("now", &["reads_the_clock"]),
        ("drawn", &["draws_at_random"]),
        ("home", &["outside"]),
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
         def joined(xs, key): return ''.join(map(', '.join, xs)) + '{key}'.format(key=key)\n",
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
fn a_library_value_changed_or_used_up_by_a_call_is_not_settled() {
    let source = |value: &str, change: &str| {
        format!(
            "import bisect, functools, heapq, itertools, operator, random, re, struct\n\
             VALUE = {value}\n\
             def change(x): {change}\n\
             def read(): return VALUE\n"
        )
    };
    for (value, change) in [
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
    ] {
        let listed = Source::of(&[("state.py", &source(value, change))]).listed();
        assert_eq!(
            listed.whys("state.VALUE"),
            ["value", "changed_while_running"],
            "{change}"
        );
        assert_eq!(listed.whys("state.read"), ["reads_unsettled"], "{change}");
        assert!(
            listed.whys("state.change").contains(&"reads_unsettled"),
            "{change}"
        );
    }
    for (value, change) in [
        ("[1, 2]", "return next(iter(VALUE))"),
        ("[1, 2]", "return next(n for n in VALUE if n > x)"),
        ("[1, 2]", "return bisect.bisect(VALUE, x)"),
        ("[1, 2]", "return heapq.nlargest(x, VALUE)"),
        ("3", "return heapq.heappush(x, VALUE)"),
        ("list(map(str, [1]))", "return x in VALUE"),
    ] {
        let listed = Source::of(&[("state.py", &source(value, change))]).listed();
        assert_eq!(listed.whys("state.VALUE"), ["value"], "{change}");
        assert!(listed.whys("state.change").is_empty(), "{change}");
    }
}

#[test]
fn a_public_module_lists_each_library_name_it_imports_that_is_not_listed_already() {
    let private = "def each(total, n): return total / n\ndef _hidden(x): return x\n";
    for import in ["from _price import *", "from _price import each"] {
        let listed =
            Source::of(&[("_price.py", private), ("price.py", &format!("{import}\n"))]).listed();
        assert_eq!(listed.in_order(), ["_price.each", "price.each"], "{import}");
        assert_eq!(listed.whys("price.each"), ["other_name_for"], "{import}");
        assert_eq!(listed.get("price.each")["signature"], import);
        assert_eq!(listed.get("price.each")["public"], true);
        assert_eq!(listed.get("_price.each")["public"], false);
        assert!(listed.whys("_price.each").is_empty());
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
    let holder = Names::of(&said(source.run(&["--json", "functions", "src"])));
    assert_eq!(holder.in_order(), ["catalogue.f"]);
}

#[test]
fn a_library_that_cannot_be_read_is_an_error_and_lists_nothing() {
    for (file, text, why) in [
        ("broken.py", "def f(:\n", "broken.py is not Python"),
        ("notes.txt", "", "holds no Python source"),
    ] {
        let ran = Source::of(&[(file, text)]).run(&["functions"]);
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
    let seeded = py_to_rs_factory::seed(dir.path()).unwrap();
    let listed = Names::of(&said(run_in(&seeded.repo, &["--json", "functions"])));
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
        ["reads_the_clock"]
    );
    let caller = "catalogue.cost_per_page.cost_per_page";
    for callee in [
        "catalogue.price_each.price_each",
        "catalogue.page_count.page_count",
    ] {
        assert!(listed.place(callee) < listed.place(caller), "{callee}");
    }
}
