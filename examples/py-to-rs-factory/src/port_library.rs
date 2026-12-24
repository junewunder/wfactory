use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wf::anyhow::{self, bail};
use wf::{
    Cx, Factory, HowItRan, NewUnit, On, Outcome, Standing, Stands, Stop, Unit, UnitId, Workspace,
    json,
};

use crate::compare::usable_recording;
use crate::land_recordings;
use crate::ledger::{self, LINES_OPEN};
use crate::port::{self, recording_path, rulings_path, shown};
use crate::rulings_said::{read_if_there, usable_rulings};
use crate::{
    Bench, Case, Described, GENERATOR, Library, Listed, Listing, Reason, Recording, SETTINGS,
    Settings, Standing as RecordingStanding,
};

pub const KIND: &str = "library";

pub fn register(factory: Factory) -> Factory {
    factory.program(KIND, port_library)
}

#[derive(Debug, Serialize, Deserialize)]
struct Seen {
    to_port: Vec<ToPort>,
    to_record: BTreeMap<String, String>,
    recorded_from: String,
    labels: Vec<String>,
    priority: i64,
}

struct Recorded {
    seen: Seen,
    asked_last: Option<UnitId>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ToPort {
    function: String,
    calls: Vec<String>,
    answers: String,
    port: String,
}

impl ToPort {
    fn key(&self) -> String {
        format!(
            "{} with the recorded answers {} at {}",
            self.function, self.answers, self.port
        )
    }
}

impl Seen {
    fn asks_for_the_same_work_as(&self, other: &Seen) -> bool {
        self.to_port == other.to_port && self.recorded_from == other.recorded_from
    }
}

fn port_library(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let Recorded { seen, asked_last } = with_recordings_landed(cx, unit)?;
    let mut filed: BTreeMap<&str, UnitId> = BTreeMap::new();
    for wanted in &seen.to_port {
        let id = file_port(cx, &seen, wanted, &filed)?;
        filed.insert(&wanted.function, id);
    }
    let ended = cx.wait_for_all(filed.values().copied().map(On::Unit))?;
    let (workspace, now) = see_the_tip(cx, unit)?;
    if !now.asks_for_the_same_work_as(&seen) {
        return Ok(Outcome::HandedBack {
            why: String::from(
                "the library or its recordings changed while the ports were written: the next attempt files what is new",
            ),
        });
    }
    let ran = cx.run(&workspace, ledger::derived_at(&workspace.head)?)?;
    let derived = cx.observe(&workspace, "the ledger", |_| {
        std::fs::read_to_string(&ran.output)
    })?;
    let note = [
        vec![derived.trim_end().to_owned()],
        beside_the_ledger(&filed, &ended, &now, asked_last),
    ]
    .concat()
    .join("\n");
    Ok(match ran.how {
        HowItRan::Exited { code: 0 } => Outcome::Finished { note },
        HowItRan::Exited { code } if code == i32::from(LINES_OPEN) => {
            cx.name_cause("open in the ledger");
            Outcome::Cant { why: note }
        }
        how => Outcome::HandedBack {
            why: format!("there is no ledger ({how}): {note}"),
        },
    })
}

fn with_recordings_landed(cx: &mut Cx<'_>, unit: &Unit) -> Result<Recorded, Stop> {
    let mut asked_last = None;
    let mut asked = BTreeSet::new();
    loop {
        let (_, seen) = see_the_tip(cx, unit)?;
        if seen.to_record.is_empty() || !asked.insert(seen.recorded_from.clone()) {
            return Ok(Recorded { seen, asked_last });
        }
        let payload = json!(land_recordings::Payload {
            functions: seen.to_record.keys().cloned().collect(),
        });
        let id = cx.add_unit(
            &format!("recordings from {}", seen.recorded_from),
            &NewUnit {
                title: "Record what the library's functions answer",
                kind: land_recordings::KIND,
                payload: Some(&payload),
                labels: &seen.labels,
                priority: seen.priority,
                ..NewUnit::default()
            },
        )?;
        asked_last = Some(id);
        cx.wait_for_all([On::Unit(id)])?;
    }
}

fn file_port(
    cx: &mut Cx<'_>,
    seen: &Seen,
    wanted: &ToPort,
    filed: &BTreeMap<&str, UnitId>,
) -> Result<UnitId, Stop> {
    let is_called = |other: &&ToPort| wanted.calls.contains(&other.function);
    let callees: Vec<(&ToPort, UnitId)> = seen
        .to_port
        .iter()
        .filter(is_called)
        .filter_map(|callee| Some((callee, *filed.get(callee.function.as_str())?)))
        .collect();
    let needs: Vec<On> = callees.iter().map(|(_, id)| On::Unit(*id)).collect();
    let body = match callees.is_empty() {
        true => String::new(),
        false => format!(
            "It calls functions whose ports have landed, except that one the owner waived has no port. The port is one file that stands alone, so copy what it needs from theirs:\n\n{}",
            callees
                .iter()
                .map(|(callee, _)| format!("- `{}` in {}\n", callee.function, callee.port))
                .collect::<String>()
        ),
    };
    cx.add_unit(
        &wanted.key(),
        &NewUnit {
            title: &format!("Port {}", wanted.function),
            body: &body,
            kind: port::KIND,
            needs: &needs,
            payload: Some(&json!(port::Payload {
                function: wanted.function.clone(),
                only_if_the_landed_port_fails: true,
            })),
            labels: &seen.labels,
            priority: seen.priority,
            ..NewUnit::default()
        },
    )
}

fn beside_the_ledger(
    filed: &BTreeMap<&str, UnitId>,
    ended: &[Standing],
    now: &Seen,
    recorded_by: Option<UnitId>,
) -> Vec<String> {
    let mut said = Vec::new();
    for (function, id) in filed {
        let standing = ended.iter().find(|standing| standing.on == On::Unit(*id));
        match standing.map(|standing| &standing.stands) {
            Some(Stands::Done { .. }) => {}
            Some(other) => said.push(format!("the port of {function}, unit {id}, is {other}")),
            None => said.push(format!("the port of {function}, unit {id}, has not ended")),
        }
    }
    if let Some(id) = recorded_by {
        said.extend(
            now.to_record.keys().map(|function| {
                format!("the note of unit {id} says how recording {function} went")
            }),
        );
    }
    said
}

fn see_the_tip(cx: &mut Cx<'_>, unit: &Unit) -> Result<(Workspace, Seen), Stop> {
    let workspace = cx.workspace_at_tip()?;
    let seen = cx.observe(&workspace, "the library", |workspace| {
        see(&workspace.path, unit).map_err(shown)
    })?;
    Ok((workspace, seen))
}

pub fn read_library(sources: &Path, bench: &Bench) -> anyhow::Result<(Listing, Library)> {
    let package = bench.package.as_deref();
    let listing =
        Listing::of_package(sources, package, &bench.python).map_err(anyhow::Error::from_boxed)?;
    if listing.names().next().is_none() {
        bail!("the package {SETTINGS} names defines no public name: is the library there?");
    }
    let library = bench.describe(sources).map_err(anyhow::Error::msg)?;
    Ok((listing, library))
}

fn see(tree: &Path, unit: &Unit) -> anyhow::Result<Seen> {
    let settings = Settings::in_tree(tree)?;
    let sources = tree.join(settings.imported_from());
    let (listing, library) = read_library(&sources, &settings.bench())?;
    let mut to_port = Vec::new();
    let mut to_record = BTreeMap::new();
    let mut recorded_from = BTreeMap::new();
    for listed in listing.names() {
        let function = original(&listed.name);
        let Ok(described) = recordable(listed, &function, &library) else {
            continue;
        };
        let path = recording_path(&function);
        let written = std::fs::read_to_string(tree.join(&path)).map_err(|error| error.to_string());
        if let Err(why) = is_current(&written, &function, &library) {
            recorded_from.insert(function.clone(), (&described.files, &described.inputs));
            to_record.insert(function, why);
            continue;
        }
        let written = written.unwrap_or_default();
        let recording = usable_recording(Ok(&written), Path::new(&path), &function, None);
        if let Ok(recording) = recording
            && rulings_can_be_used(tree, &function)
        {
            let answers: Vec<String> = recording.cases.iter().map(Case::written).collect();
            to_port.push(ToPort {
                calls: listed.calls.iter().map(|name| original(name)).collect(),
                answers: digest(answers.join("\n").as_bytes()),
                port: settings.port_path(&function),
                function,
            });
        }
    }
    let recorded_from = json!({
        "functions": recorded_from,
        "python": library.python,
        "unicode": library.unicode,
        "generator": GENERATOR,
        "seconds_for_an_answer": settings.limits.seconds_for_an_answer,
        "inputs_drawn": settings.limits.inputs_drawn,
    });
    Ok(Seen {
        to_port,
        to_record,
        recorded_from: digest(recorded_from.to_string().as_bytes()),
        labels: unit.labels.clone(),
        priority: unit.priority,
    })
}

fn rulings_can_be_used(tree: &Path, function: &str) -> bool {
    let path = rulings_path(function);
    read_if_there(&tree.join(&path))
        .and_then(|written| usable_rulings(written, &path, function))
        .is_ok()
}

pub fn recordable<'library>(
    listed: &Listed,
    function: &str,
    library: &'library Library,
) -> Result<&'library Described, String> {
    if !listed.portable() {
        let reasons: Vec<String> = listed.reasons.iter().map(Reason::to_string).collect();
        return Err(reasons.join("; "));
    }
    let described = library
        .functions
        .iter()
        .find(|described| described.original() == function)
        .ok_or("no file of the library defines it at its top level")?;
    described.takes()?;
    Ok(described)
}

pub fn is_current(
    written: &Result<String, String>,
    function: &str,
    library: &Library,
) -> Result<(), String> {
    let recording = Recording::read(written.as_ref()?)?;
    if recording.original != function {
        return Err(format!("it is of {}", recording.original));
    }
    match RecordingStanding::of(&recording, library) {
        RecordingStanding::Current => Ok(()),
        RecordingStanding::Unknown { why } => Err(why),
        RecordingStanding::OutOfDate { reasons } => {
            let reasons: Vec<String> = reasons.iter().map(ToString::to_string).collect();
            Err(reasons.join("; "))
        }
    }
}

pub fn original(listed: &str) -> String {
    match listed.rsplit_once('.') {
        Some((module, name)) => format!("{module}:{name}"),
        None => String::from(listed),
    }
}

pub fn digest(of: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(of))
}
