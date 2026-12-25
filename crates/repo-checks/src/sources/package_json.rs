use serde_json::Value;

use super::{Contents, Declared, Place};
use crate::{paths, shell};

const LOCK_FILES: &[(&str, &str)] = &[
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
    ("package-lock.json", "npm"),
    ("npm-shrinkwrap.json", "npm"),
];
const MANAGERS: &[&str] = &["npm", "pnpm", "yarn", "bun"];
const WHEN_NOTHING_SAYS: &str = "npm";

pub fn read(place: &Place<'_>, text: &str) -> Result<Contents, String> {
    let package: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let Value::Object(package) = package else {
        return Err(String::from("it holds no JSON object"));
    };
    let mut contents = Contents {
        package: package
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned),
        ..Contents::default()
    };
    let scripts = match package.get("scripts") {
        None => return Ok(contents),
        Some(Value::Object(scripts)) => scripts,
        Some(_) => return Err(String::from("its scripts are not an object")),
    };
    let manager = manager(place);
    for (name, script) in scripts {
        let Some(script) = script.as_str() else {
            contents
                .left_out
                .push(format!("its script {name} is not text"));
            continue;
        };
        contents.declared.push(Declared {
            name: name.clone(),
            command: format!("{manager} run {}", shell::quoted(name)),
            runs: vec![script.to_owned()],
            calls: ["pre", "post"]
                .iter()
                .map(|when| format!("{when}{name}"))
                .filter(|around| scripts.contains_key(around))
                .collect(),
            ..Declared::default()
        });
    }
    Ok(contents)
}

fn manager(place: &Place<'_>) -> &'static str {
    paths::upward(place.directory)
        .find_map(|directory| {
            named_in(place, directory).or_else(|| {
                LOCK_FILES
                    .iter()
                    .find(|(lock, _)| place.files.has(&paths::inside(directory, lock)))
                    .map(|(_, manager)| *manager)
            })
        })
        .unwrap_or(WHEN_NOTHING_SAYS)
}

fn named_in(place: &Place<'_>, directory: &str) -> Option<&'static str> {
    let file = paths::inside(directory, "package.json");
    if !place.files.has(&file) {
        return None;
    }
    let package: Value = serde_json::from_str(&place.files.text(&file).ok()??).ok()?;
    let named = package.get("packageManager")?.as_str()?;
    let named = named.split('@').next()?;
    MANAGERS.iter().copied().find(|manager| *manager == named)
}
