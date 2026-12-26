use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::Known;
use crate::arguments::Arguments;
use crate::files::Files;
use crate::followed::Followed;
use crate::sources::{Contents, Declared, MAKEFILES, Place};
use crate::{System, paths, shell};

pub const PRESETS: &str = "CMakePresets.json";
pub const PROJECT: &str = "CMakeLists.txt";
const WHAT_IS_MISSING: &str = "its tests need a build folder and nothing says which: what is missing is a CMakePresets.json beside it with a test preset that is neither hidden nor disabled on this system";
const PICK_SOME_TESTS: &[&str] = &[
    "-R",
    "--tests-regex",
    "-L",
    "--label-regex",
    "-E",
    "--exclude-regex",
    "-LE",
    "--label-exclude",
    "-I",
    "--tests-information",
    "--rerun-failed",
    "--tests-from-file",
    "--exclude-from-file",
    "-N",
    "--show-only",
];
const TEST: &str = "test";

#[derive(Default)]
struct Presets {
    usable: Vec<String>,
    left_out: Vec<String>,
}

pub fn read_presets(place: &Place<'_>, text: &str, known: &Known<'_>) -> Result<Contents, String> {
    let presets = presets(place, text, known.here)?;
    let is_run = |name: &str| {
        known
            .already_run
            .iter()
            .any(|ran| runs_the_preset(ran, name, place.directory))
    };
    Ok(Contents {
        declared: presets
            .usable
            .iter()
            .filter(|name| !is_run(name))
            .map(|name| Declared::usual(format!("ctest --preset {}", shell::quoted(name)), ""))
            .collect(),
        left_out: presets.left_out,
        ..Contents::default()
    })
}

pub fn read_project(place: &Place<'_>, _: &str, known: &Known<'_>) -> Result<Contents, String> {
    let is_part_of_another = paths::upward(place.directory)
        .skip(1)
        .any(|above| place.files.has(&paths::inside(above, PROJECT)));
    let beside = place.files.text(&paths::inside(place.directory, PRESETS));
    let has_a_preset_or_is_broken = match beside {
        Ok(None) => false,
        Ok(Some(text)) => {
            presets(place, &text, known.here).map_or(true, |presets| !presets.usable.is_empty())
        }
        Err(_) => true,
    };
    let are_tests_run = || {
        known
            .already_run
            .iter()
            .any(|ran| may_run_tests_of(ran, place))
    };
    let missing = !is_part_of_another && !has_a_preset_or_is_broken && !are_tests_run();
    Ok(Contents {
        missing: missing.then(|| WHAT_IS_MISSING.to_owned()),
        ..Contents::default()
    })
}

fn runs_the_preset(ran: &Followed, name: &str, directory: &str) -> bool {
    let Some((program, rest)) = ran.words.split_first() else {
        return false;
    };
    let names_it = rest
        .windows(2)
        .any(|pair| pair[0] == "--preset" && pair[1] == name)
        || rest
            .iter()
            .any(|word| word.strip_prefix("--preset=") == Some(name));
    let picks_some = rest.iter().any(|word| {
        let flag = word.split('=').next().unwrap_or(word);
        PICK_SOME_TESTS.contains(&flag)
    });
    paths::file_name(program) == "ctest"
        && ran.directory.as_deref() == Some(directory)
        && names_it
        && !picks_some
}

fn may_run_tests_of(ran: &Followed, place: &Place<'_>) -> bool {
    let Some((program, rest)) = ran.words.split_first() else {
        return false;
    };
    let program = paths::file_name(program);
    let given = Arguments::of(program, rest);
    let directory = match (program, given.options.value(&["-C", "--directory"])) {
        ("make" | "gmake" | "ninja", Some(to)) => ran
            .directory
            .as_deref()
            .and_then(|from| paths::joined(from, to)),
        _ => ran.directory.clone(),
    };
    let is_the_repositorys_own = || {
        let names_a_makefile = given.options.has(&["-f", "--file", "--makefile"]);
        let is_beside_one = directory.as_deref().is_some_and(|directory| {
            MAKEFILES
                .iter()
                .any(|name| place.files.has(&paths::inside(directory, name)))
        });
        !ran.scripts.is_empty() || names_a_makefile || is_beside_one
    };
    let runs_tests = match program {
        "ctest" => true,
        "cmake" => rest.iter().any(|word| word == TEST),
        "ninja" => given.words().contains(&TEST),
        "make" | "gmake" => given.words().contains(&TEST) && !is_the_repositorys_own(),
        _ => false,
    };
    let is_in_another_project = directory.as_deref().is_some_and(|directory| {
        let is_in_this_one = paths::upward(directory).any(|at| at == place.directory);
        !is_in_this_one
            && paths::upward(directory).any(|at| place.files.has(&paths::inside(at, PROJECT)))
    });
    runs_tests && !is_in_another_project
}

fn presets(place: &Place<'_>, text: &str, here: System) -> Result<Presets, String> {
    let file = paths::inside(place.directory, PRESETS);
    let mut read = Presets::default();
    let mut all = Vec::new();
    collect(place.files, &file, text, &mut all, &mut read.left_out)?;
    let mut named: BTreeMap<&str, &Value> = BTreeMap::new();
    let mut in_order = Vec::new();
    for preset in &all {
        if let Some(name) = preset.get("name").and_then(Value::as_str)
            && named.insert(name, preset).is_none()
        {
            in_order.push(name);
        }
    }
    let mut conditions = BTreeMap::new();
    for name in in_order {
        if named[name].get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        match condition(name, &named, &mut conditions) {
            Ok(condition) => {
                let is_disabled =
                    condition.is_some_and(|condition| holds(condition, here) == Some(false));
                if !is_disabled {
                    read.usable.push(name.to_owned());
                }
            }
            Err(error) => read
                .left_out
                .push(format!("its test preset {name} is not listed: {error}")),
        }
    }
    Ok(read)
}

fn collect(
    files: &Files,
    file: &str,
    text: &str,
    all: &mut Vec<Value>,
    left_out: &mut Vec<String>,
) -> Result<(), String> {
    let mut to_read = vec![(file.to_owned(), text.to_owned())];
    let mut seen = BTreeSet::from([file.to_owned()]);
    while let Some((at, text)) = to_read.pop() {
        let mut presets: Value = match serde_json::from_str(&text) {
            Ok(presets @ Value::Object(_)) => presets,
            other => {
                let error = other.map_or_else(
                    |error| error.to_string(),
                    |_| String::from("it holds no JSON object"),
                );
                if at == file {
                    return Err(error);
                }
                left_out.push(format!("it includes {at}, which does not parse: {error}"));
                continue;
            }
        };
        if let Some(Value::Array(tests)) = presets.get_mut("testPresets").map(Value::take) {
            all.extend(tests);
        }
        for include in strings(presets.get("include")) {
            let path = include.replace("${fileDir}", ".");
            let included = paths::joined(paths::parent(&at), &path);
            match included.map(|path| (files.text(&path), path)) {
                Some((Ok(Some(text)), path)) => {
                    if seen.insert(path.clone()) {
                        to_read.push((path, text));
                    }
                }
                _ => left_out.push(format!(
                    "it includes {include}, whose test presets are not listed"
                )),
            }
        }
    }
    Ok(())
}

fn strings(value: Option<&Value>) -> Vec<&str> {
    match value {
        Some(Value::Array(values)) => values.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(value)) => vec![value],
        _ => Vec::new(),
    }
}

type Condition<'p> = Result<Option<&'p Value>, String>;

fn condition<'p>(
    name: &'p str,
    presets: &BTreeMap<&'p str, &'p Value>,
    known: &mut BTreeMap<&'p str, Condition<'p>>,
) -> Condition<'p> {
    if let Some(known) = known.get(name) {
        return known.clone();
    }
    let Some(preset) = presets.get(name) else {
        return Err(format!("it inherits {name}, which no file read here has"));
    };
    known.insert(name, Err(format!("{name} inherits itself")));
    let mut inherited = Ok(None);
    for parent in strings(preset.get("inherits")) {
        match (condition(parent, presets, known), &inherited) {
            (Err(error), _) => {
                inherited = Err(error);
                break;
            }
            (Ok(found), Ok(None)) => inherited = Ok(found),
            (Ok(_), _) => {}
        }
    }
    let own = match preset.get("condition") {
        Some(own) => inherited.map(|_| Some(own).filter(|own| !own.is_null())),
        None => inherited,
    };
    known.insert(name, own.clone());
    own
}

fn holds(condition: &Value, here: System) -> Option<bool> {
    if let Value::Bool(holds) = condition {
        return Some(*holds);
    }
    let filled = |value: &Value| {
        let system = match here {
            System::Linux => "Linux",
            System::Mac => "Darwin",
            System::Windows => "Windows",
        };
        let text = value.as_str()?.replace("${hostSystemName}", system);
        (!text.contains('$')).then_some(text)
    };
    let value = |name: &str| filled(condition.get(name)?);
    let are_equal = || Some(value("lhs")? == value("rhs")?);
    let is_in_the_list = || {
        let wanted = value("string")?;
        let list = condition.get("list")?.as_array()?;
        any_is(true, list.iter().map(|one| Some(filled(one)? == wanted)))
    };
    let each = |decides: bool| {
        let all = condition.get("conditions")?.as_array()?;
        any_is(decides, all.iter().map(|one| holds(one, here)))
    };
    match condition.get("type")?.as_str()? {
        "const" => condition.get("value")?.as_bool(),
        "equals" => are_equal(),
        "notEquals" => are_equal().map(|equal| !equal),
        "inList" => is_in_the_list(),
        "notInList" => is_in_the_list().map(|is_in| !is_in),
        "anyOf" => each(true),
        "allOf" => each(false),
        "not" => holds(condition.get("condition")?, here).map(|holds| !holds),
        _ => None,
    }
}

fn any_is(decides: bool, each: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let mut is_known = true;
    for one in each {
        if one == Some(decides) {
            return Some(decides);
        }
        is_known &= one.is_some();
    }
    is_known.then_some(!decides)
}
