use std::io::Write;
use std::time::{Duration, Instant};

use crate::unit::{
    NOT_SET, SUFFIX, Unit, loaded, locked, memory_of, processes_below, read, unload,
    with_a_living_minder, write,
};
use crate::{ASK_FOR_THE_REAL_ONE, Manager, Refused, c};

const SLICE: &str = ".slice";
const KNOWN_FLAGS: &[&str] = &[
    "--user",
    "--runtime",
    "--no-block",
    "--all",
    "--plain",
    "--no-legend",
    "--timestamp=us+utc",
];
const BETWEEN_LOOKS: Duration = Duration::from_millis(10);
const PATIENCE: Duration = Duration::from_secs(300);
const NOT_LOADED: u8 = 5;

type Answer = Result<(), Refused>;

pub fn answers(manager: &Manager, arguments: &[String]) -> Answer {
    let (mut properties, mut words, mut flags) = (Vec::new(), Vec::new(), Vec::new());
    let mut left = arguments.iter().map(String::as_str);
    while let Some(word) = left.next() {
        match word {
            "-p" | "--property" => properties.extend(left.next().unwrap_or_default().split(',')),
            _ if word.starts_with('-') => flags.push(word),
            _ => words.push(word),
        }
    }
    if flags.iter().all(|flag| KNOWN_FLAGS.contains(flag)) {
        match words[..] {
            ["show", ref words @ ..] => return show(&properties, words),
            ["list-units", ref patterns @ ..] => return list_units(patterns),
            ["show-environment", ..] => return says(&manager.environment.join("\n")),
            ["stop", unit] => return stop(name_of(unit), !flags.contains(&"--no-block")),
            ["start", unit] | ["set-property", unit, ..] if unit.ends_with(SLICE) => return Ok(()),
            ["reset-failed", unit] => return reset_failed(name_of(unit)),
            _ => {}
        }
    }
    Err(Refused::because(format!(
        "the stand-in for systemctl does not answer {}: {ASK_FOR_THE_REAL_ONE}",
        arguments.join(" ")
    )))
}

fn says(text: &str) -> Answer {
    Ok(writeln!(std::io::stdout(), "{text}")?)
}

fn name_of(word: &str) -> &str {
    word.strip_suffix(SUFFIX).unwrap_or(word)
}

fn show(properties: &[&str], words: &[&str]) -> Answer {
    if properties == ["Version"] && words.is_empty() {
        return says("Version=stand-in");
    }
    if properties == ["NNames", "NFailedUnits"] && words.is_empty() {
        let units = loaded()?;
        let failed = units.iter().filter(|(_, unit)| unit.active == "failed");
        return says(&format!(
            "NNames={}\nNFailedUnits={}",
            units.len(),
            failed.count()
        ));
    }
    let not_loaded = Unit::not_loaded();
    let mut unknown = Vec::new();
    for key in properties {
        if shown(key, "", None, &not_loaded)?.is_none() {
            unknown.push(*key);
        }
    }
    if !unknown.is_empty() {
        return Err(cannot_show(&unknown, words));
    }
    let ([word], false) = (words, properties.is_empty()) else {
        return Err(cannot_show(properties, words));
    };
    let units = if word.contains('*') {
        matching(word)?
            .into_iter()
            .map(|(name, unit)| (name, Some(unit)))
            .collect()
    } else {
        let name = name_of(word);
        vec![(name.to_owned(), with_a_living_minder(name)?)]
    };
    let mut blocks = Vec::new();
    for (name, unit) in &units {
        let mut lines = Vec::new();
        for key in properties {
            let value = shown(key, name, unit.as_ref(), &not_loaded)?.unwrap_or_default();
            lines.push(format!("{key}={value}"));
        }
        blocks.push(lines.join("\n"));
    }
    says(&blocks.join("\n\n"))
}

fn cannot_show(properties: &[&str], words: &[&str]) -> Refused {
    Refused::because(format!(
        "the stand-in for systemctl cannot show {properties:?} of {words:?}: {ASK_FOR_THE_REAL_ONE}"
    ))
}

fn shown(
    key: &str,
    name: &str,
    loaded: Option<&Unit>,
    not_loaded: &Unit,
) -> Result<Option<String>, Refused> {
    let unit = loaded.unwrap_or(not_loaded);
    Ok(Some(match key {
        "Id" => format!("{name}{SUFFIX}"),
        "LoadState" => String::from(loaded.map_or("not-found", |_| "loaded")),
        "ActiveState" => unit.active.clone(),
        "SubState" => unit.sub.clone(),
        "Result" => unit.result.clone(),
        "ExecMainStatus" => unit.status.to_string(),
        "ExecMainCode" => unit.code.to_string(),
        "MainPID" => unit.pid.to_string(),
        "MemoryCurrent" => match unit.minder {
            Some(minder) => memory_of(&processes_below(minder)?).to_string(),
            None => String::from(NOT_SET),
        },
        "ControlGroup" => String::new(),
        "MemoryPeak" => unit.memory_peak.clone(),
        "CPUUsageNSec" => unit.cpu_ns.clone(),
        "ExecMainExitTimestamp" => unit.ended_at.clone(),
        "TimeoutStopUSec" => format!("{}ms", unit.stop_timeout.as_millis()),
        "NRestarts" | "RestartSteps" => String::from("0"),
        "RestartUSec" => String::from("100ms"),
        "RestartMaxDelayUSec" => String::from("infinity"),
        "WorkingDirectory" | "FragmentPath" | "ExecMainStartTimestamp" | "StateChangeTimestamp" => {
            String::new()
        }
        "Environment" => {
            let entries: Vec<String> = unit.environment.iter().map(|entry| quoted(entry)).collect();
            entries.join(" ")
        }
        _ => return Ok(None),
    }))
}

fn quoted(entry: &str) -> String {
    let is_special = |c: char| c.is_whitespace() || "\"'\\$`".contains(c);
    if !entry.contains(is_special) {
        return entry.to_owned();
    }
    let mut quoted = String::from("\"");
    for c in entry.chars() {
        match c {
            '\n' => quoted.push_str("\\n"),
            '\\' | '"' | '$' | '`' => quoted.extend(['\\', c]),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

fn matching(pattern: &str) -> Result<Vec<(String, Unit)>, Refused> {
    if pattern.contains(['?', '[', '\\']) {
        return Err(Refused::because(format!(
            "the stand-in for systemctl knows no wildcard but *, not {pattern}: {ASK_FOR_THE_REAL_ONE}"
        )));
    }
    let mut units = loaded()?;
    units.retain(|(name, _)| matches(pattern, &format!("{name}{SUFFIX}")));
    Ok(units)
}

fn matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((before, after)) => name.strip_prefix(before).is_some_and(|rest| {
            rest.char_indices()
                .map(|(at, _)| &rest[at..])
                .chain([""])
                .any(|rest| matches(after, rest))
        }),
    }
}

fn list_units(patterns: &[&str]) -> Answer {
    for pattern in patterns {
        for (name, unit) in matching(pattern)? {
            says(&format!(
                "{name}{SUFFIX} loaded {} {} {}",
                unit.active, unit.sub, unit.command
            ))?;
        }
    }
    Ok(())
}

fn stop(name: &str, waits: bool) -> Answer {
    let held = locked()?;
    let Some(mut unit) = with_a_living_minder(name)? else {
        return Err(Refused::with_code(
            format!("Failed to stop {name}{SUFFIX}: Unit {name}{SUFFIX} not loaded."),
            NOT_LOADED,
        ));
    };
    if let Some(minder) = unit.minder {
        unit.stop_asked = true;
        write(name, &unit)?;
        c::kill(minder, c::SIGUSR1)?;
    } else if unit.active == "active" {
        unload(name)?;
    }
    drop(held);
    let began = Instant::now();
    while waits && with_a_living_minder(name)?.is_some_and(|unit| unit.active != "failed") {
        if began.elapsed() >= PATIENCE {
            return Err(Refused::because(format!(
                "waited 5 minutes in vain: {name}{SUFFIX} to stop"
            )));
        }
        std::thread::sleep(BETWEEN_LOOKS);
    }
    Ok(())
}

fn reset_failed(name: &str) -> Answer {
    let _held = locked()?;
    let Some(unit) = read(name)? else {
        return Err(Refused::because(format!(
            "Failed to reset failed state of unit {name}{SUFFIX}: Unit {name}{SUFFIX} not loaded."
        )));
    };
    if unit.active == "failed" {
        unload(name)?;
    }
    Ok(())
}
