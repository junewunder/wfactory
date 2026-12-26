use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use serde_json::{Map, Value};

const PACKAGES: &str = "packages";
const PROJECT_ITSELF: &str = "";
const VERSION: &str = "version";
const LINK: &str = "link";
const INTEGRITY: &str = "integrity";
const RESOLVED: &str = "resolved";
const MAY_BE_LEFT_OUT: [&str; 2] = [OPTIONAL, "devOptional"];
const PUT_THERE_BY_HAND: &str = "extraneous";
const LEFT_OUT_HERE: &str = "ideallyInert";
const FOLDER: &str = "node_modules/";
const OTHERS_IT_ASKS_FOR: [&str; 3] = [NEEDS, "devDependencies", CAN_DO_WITHOUT];
const MADE_FOR: [(&str, &str); 2] = [("os", SYSTEM), ("cpu", PROCESSOR)];
const MAY_KEEP_IT_OUT: [&str; 3] = ["libc", "engines", "hasInstallScript"];
const NEEDS: &str = "dependencies";
const NEEDS_BESIDE_IT: &str = "peerDependencies";
const ABOUT_THOSE_BESIDE_IT: &str = "peerDependenciesMeta";
const CAN_DO_WITHOUT: &str = "optionalDependencies";
const OPTIONAL: &str = "optional";
const SYSTEM: &str = match std::env::consts::OS.as_bytes() {
    b"macos" => "darwin",
    _ => std::env::consts::OS,
};
const PROCESSOR: &str = match std::env::consts::ARCH.as_bytes() {
    b"x86_64" => "x64",
    b"aarch64" => "arm64",
    b"x86" => "ia32",
    _ => std::env::consts::ARCH,
};

type Packages = Map<String, Value>;

pub(super) fn why_not_installed(dir: &Path, lock: &str, installed: &str) -> Option<String> {
    let read = |name: &str| {
        std::fs::read(dir.join(name)).map_err(|error| match error.kind() {
            ErrorKind::NotFound => format!("there is no {name}"),
            _ => format!("cannot read {name}: {error}"),
        })
    };
    let (locked, there) = match (read(lock), read(installed)) {
        (Ok(locked), Ok(there)) => (locked, there),
        (Err(why), _) => return Some(why),
        (_, Err(why)) => {
            return Some(format!("{why}, which installing from {lock} writes"));
        }
    };
    if locked == there {
        return None;
    }
    let differs = match npm_packages(&locked).zip(npm_packages(&there)) {
        Some((locked, there)) => first_package_apart(&locked, &there)?,
        None => String::from("their content differs"),
    };
    Some(format!(
        "what is installed is not what {lock} asks for, going by {installed}: {differs}"
    ))
}

fn npm_packages(text: &[u8]) -> Option<Packages> {
    let mut lock: Value = serde_json::from_slice(text).ok()?;
    match lock.get_mut(PACKAGES)?.take() {
        Value::Object(packages) => Some(packages),
        _ => None,
    }
}

fn first_package_apart(locked: &Packages, there: &Packages) -> Option<String> {
    let is_there = |name: &str| there.get(name).filter(|it| !says(it, LEFT_OUT_HERE));
    let wanted: BTreeSet<String> = locked
        .iter()
        .filter(|(name, _)| *name == PROJECT_ITSELF || is_there(name).is_some())
        .flat_map(|(name, package)| asked_for_by(locked, name, package))
        .collect();
    let was_left_out = |name: &str, asked: &Value| {
        let found = there.get(name).filter(|it| says(it, LEFT_OUT_HERE));
        found.is_some_and(|found| is_same_package(asked, found))
    };
    let may_be_left_out = |name: &str, asked: &Value| {
        is_optional(asked)
            && (!wanted.contains(name)
                || was_left_out(name, asked)
                || !is_surely_installed_here(locked, name))
    };
    let mut asked_for = locked.iter().filter(|(name, _)| *name != PROJECT_ITSELF);
    let missing_or_other = asked_for.find_map(|(name, asked)| match is_there(name) {
        None if may_be_left_out(name, asked) => None,
        None => Some(format!("{name} is missing")),
        Some(found) => (!is_same_package(asked, found)).then(|| format!("{name} is another one")),
    });
    missing_or_other.or_else(|| {
        let mut too_many = there
            .iter()
            .filter(|(name, found)| !locked.contains_key(*name) && !says(found, PUT_THERE_BY_HAND));
        let (name, _) = too_many.next()?;
        Some(format!("{name} is no longer asked for"))
    })
}

fn asked_for_by(locked: &Packages, name: &str, package: &Value) -> Vec<String> {
    let others = OTHERS_IT_ASKS_FOR.iter();
    others
        .flat_map(|key| names_under(package, key))
        .filter_map(|other| nearest(locked, name, other))
        .collect()
}

fn cannot_do_without(locked: &Packages, name: &str, package: &Value) -> Vec<String> {
    let is_optional_beside_it = |other: &str| {
        let about = package.get(ABOUT_THOSE_BESIDE_IT);
        about
            .and_then(|about| about.get(other))
            .is_some_and(|it| says(it, OPTIONAL))
    };
    let beside_it = names_under(package, NEEDS_BESIDE_IT);
    names_under(package, NEEDS)
        .chain(beside_it.filter(|other| !is_optional_beside_it(other)))
        .filter(|other| !names_under(package, CAN_DO_WITHOUT).any(|it| it == *other))
        .filter_map(|other| nearest(locked, name, other))
        .collect()
}

fn names_under<'a>(package: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    let names = package.get(key).and_then(Value::as_object);
    names.into_iter().flat_map(Map::keys).map(String::as_str)
}

fn nearest(locked: &Packages, asked_from: &str, name: &str) -> Option<String> {
    let mut folder = asked_from;
    loop {
        let place = match folder {
            PROJECT_ITSELF => format!("{FOLDER}{name}"),
            _ => format!("{folder}/{FOLDER}{name}"),
        };
        if locked.contains_key(&place) {
            return Some(place);
        }
        if folder == PROJECT_ITSELF {
            return None;
        }
        let above = folder.rfind(&format!("/{FOLDER}"));
        folder = above.map_or(PROJECT_ITSELF, |at| &folder[..at]);
    }
}

fn is_optional(package: &Value) -> bool {
    MAY_BE_LEFT_OUT.iter().any(|key| says(package, key))
}

fn is_surely_installed_here(locked: &Packages, name: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut to_see = vec![name.to_owned()];
    while let Some(name) = to_see.pop() {
        let Some(package) = locked.get(&name).filter(|it| is_optional(it)) else {
            continue;
        };
        if !nothing_keeps_it_out(package) {
            return false;
        }
        let needed = cannot_do_without(locked, &name, package);
        if seen.insert(name) {
            to_see.extend(needed);
        }
    }
    true
}

fn nothing_keeps_it_out(package: &Value) -> bool {
    let fits = |(key, here): (&str, &str)| {
        let names = package.get(key).and_then(Value::as_array);
        names.is_none_or(|names| is_among(names, here))
    };
    MAY_KEEP_IT_OUT.iter().all(|key| package.get(key).is_none()) && MADE_FOR.into_iter().all(fits)
}

fn is_among(names: &[Value], here: &str) -> bool {
    let mut names = names.iter().filter_map(Value::as_str);
    let is_ruled_out = names
        .clone()
        .any(|name| name.strip_prefix('!') == Some(here));
    let only_rules_out = names.clone().all(|name| name.starts_with('!'));
    !is_ruled_out && (only_rules_out || names.any(|name| name == here || name == "any"))
}

fn says(package: &Value, key: &str) -> bool {
    package.get(key) == Some(&Value::Bool(true))
}

fn is_same_package(asked: &Value, found: &Value) -> bool {
    let told_by_both = |key: &str| asked.get(key).zip(found.get(key));
    let comes_from_the_same = [INTEGRITY, RESOLVED]
        .into_iter()
        .find_map(told_by_both)
        .is_none_or(|(asked, found)| asked == found);
    asked.get(VERSION) == found.get(VERSION)
        && says(asked, LINK) == says(found, LINK)
        && comes_from_the_same
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::why_not_installed;

    fn why_not(locked: &str, there: &str) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("lock"), locked).unwrap();
        std::fs::write(dir.path().join("there"), there).unwrap();
        why_not_installed(dir.path(), "lock", "there")
    }

    fn npm(packages: &Value) -> String {
        json!({"name": "app", "lockfileVersion": 3, "packages": packages}).to_string()
    }

    fn locked_by_npm() -> Value {
        json!({
            "": {"name": "app", "dependencies": {"a": "^1.0.0"}, "optionalDependencies": {"elsewhere": "1"}},
            "node_modules/a": {"version": "1.0.0", "resolved": "https://one.example/a", "integrity": "sha512-a"},
            "node_modules/elsewhere": {"version": "1.0.0", "optional": true, "os": ["made-up"], "dependencies": {"below": "1"}},
            "node_modules/below": {"version": "1.0.0", "optional": true},
            "node_modules/w": {"resolved": "packages/w", "link": true},
            "packages/w": {"version": "1.0.0"},
        })
    }

    fn installed_by_npm() -> Value {
        let mut there = locked_by_npm();
        let packages = there.as_object_mut().unwrap();
        packages.remove("");
        packages.remove("node_modules/elsewhere");
        packages.remove("node_modules/below");
        there
    }

    #[test]
    fn what_npm_writes_when_it_installs_counts_though_it_is_no_copy_of_the_lock_file() {
        let locked = npm(&locked_by_npm());
        assert_eq!(why_not(&locked, &npm(&installed_by_npm())), None);
        let mut otherwise = installed_by_npm();
        otherwise["node_modules/a"]["license"] = json!("MIT");
        otherwise["node_modules/a"]["resolved"] = json!("https://mirror.example/a");
        otherwise["node_modules/tried"] = json!({"version": "3.0.0", "extraneous": true});
        otherwise["node_modules/elsewhere"] =
            json!({"version": "0.9.0", "optional": true, "ideallyInert": true});
        assert_eq!(why_not(&locked, &npm(&otherwise)), None);
    }

    #[test]
    fn a_package_that_npm_has_yet_to_add_change_or_take_out_is_named() {
        let there = npm(&installed_by_npm());
        for (package, now, said) in [
            (
                "node_modules/b",
                json!({"version": "1.0.0"}),
                "node_modules/b is missing",
            ),
            (
                "node_modules/a",
                json!({"version": "1.1.0", "integrity": "sha512-a"}),
                "node_modules/a is another one",
            ),
            (
                "node_modules/a",
                json!({"version": "1.0.0", "integrity": "sha512-b"}),
                "node_modules/a is another one",
            ),
            (
                "node_modules/w",
                json!({"resolved": "packages/v", "link": true}),
                "node_modules/w is another one",
            ),
        ] {
            let mut locked = locked_by_npm();
            locked[package] = now;
            let why = why_not(&npm(&locked), &there).unwrap();
            assert!(why.ends_with(said), "{why}");
        }
        let mut without = locked_by_npm();
        without.as_object_mut().unwrap().remove("node_modules/a");
        let why = why_not(&npm(&without), &there).unwrap();
        assert!(
            why.ends_with("node_modules/a is no longer asked for"),
            "{why}"
        );
    }

    #[test]
    fn an_optional_package_that_npm_would_install_here_is_missed() {
        let there = npm(&installed_by_npm());
        for (made_for, is_missed) in [
            (json!({}), true),
            (
                json!({"os": [super::SYSTEM], "cpu": [super::PROCESSOR]}),
                true,
            ),
            (json!({"os": ["!made-up"]}), true),
            (json!({"os": [format!("!{}", super::SYSTEM)]}), false),
            (json!({"cpu": ["made-up"]}), false),
            (json!({"libc": ["musl"]}), false),
            (json!({"engines": {"node": ">=99"}}), false),
            (json!({"hasInstallScript": true}), false),
        ] {
            let mut locked = locked_by_npm();
            locked[""]["optionalDependencies"]["new"] = json!("1");
            let mut new = made_for.clone();
            new["version"] = json!("1.0.0");
            new["optional"] = json!(true);
            locked["node_modules/new"] = new;
            let why = why_not(&npm(&locked), &there);
            assert_eq!(why.is_some(), is_missed, "{made_for}: {why:?}");
        }
        let mut locked = locked_by_npm();
        locked["node_modules/a"]["optionalDependencies"] = json!({"new": "1"});
        locked["node_modules/a/node_modules/new"] = json!({"version": "1.0.0", "optional": true});
        let why = why_not(&npm(&locked), &there).unwrap();
        assert!(
            why.ends_with("node_modules/a/node_modules/new is missing"),
            "{why}"
        );
    }

    #[test]
    fn an_optional_package_goes_with_one_it_cannot_do_without() {
        let there = npm(&installed_by_npm());
        for (asks, is_missed) in [
            (json!({"dependencies": {"native": "1"}}), false),
            (json!({"peerDependencies": {"native": "1"}}), false),
            (
                json!({"peerDependencies": {"native": "1"}, "peerDependenciesMeta": {"native": {"optional": true}}}),
                true,
            ),
            (json!({"optionalDependencies": {"native": "1"}}), true),
            (
                json!({"dependencies": {"native": "1"}, "optionalDependencies": {"native": "1"}}),
                true,
            ),
            (json!({"dependencies": {"plain": "1"}}), true),
        ] {
            let mut locked = locked_by_npm();
            locked[""]["optionalDependencies"]["new"] = json!("1");
            let mut new = asks.clone();
            new["version"] = json!("1.0.0");
            new["optional"] = json!(true);
            locked["node_modules/new"] = new;
            locked["node_modules/native"] =
                json!({"version": "1.0.0", "optional": true, "hasInstallScript": true});
            locked["node_modules/plain"] =
                json!({"version": "1.0.0", "optional": true, "dependencies": {"new": "1"}});
            let why = why_not(&npm(&locked), &there);
            assert_eq!(why.is_some(), is_missed, "{asks}: {why:?}");
        }
    }

    #[test]
    fn an_optional_package_that_npm_noted_as_left_out_is_missed_only_once_it_is_another() {
        let new = json!({"version": "1.0.0", "optional": true, "os": [super::SYSTEM], "cpu": [super::PROCESSOR]});
        let mut locked = locked_by_npm();
        locked[""]["optionalDependencies"]["new"] = json!("1");
        locked["node_modules/new"] = new.clone();
        let mut there = installed_by_npm();
        there["node_modules/new"] = new;
        there["node_modules/new"]["ideallyInert"] = json!(true);
        assert_eq!(why_not(&npm(&locked), &npm(&there)), None);
        locked["node_modules/new"]["version"] = json!("1.1.0");
        let why = why_not(&npm(&locked), &npm(&there)).unwrap();
        assert!(why.ends_with("node_modules/new is missing"), "{why}");
        locked["node_modules/new"] = json!({"version": "1.0.0"});
        let why = why_not(&npm(&locked), &npm(&there)).unwrap();
        assert!(why.ends_with("node_modules/new is missing"), "{why}");
    }

    #[test]
    fn any_other_two_files_have_to_be_the_same_to_the_byte() {
        assert_eq!(why_not("a: 1\n", "a: 1\n"), None);
        for (locked, there) in [("a: 1\n", "a: 2\n"), ("{}", "{ }"), ("a", "")] {
            let why = why_not(locked, there).unwrap();
            assert!(why.ends_with("their content differs"), "{why}");
        }
    }
}
