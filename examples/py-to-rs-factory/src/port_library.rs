use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use py_to_rs_factory::{
    Bench, Described, GENERATOR, Library, Listed, Listing, Reason, Recording, SOURCES,
    Standing as RecordingStanding,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wf::anyhow::{self, bail};
use wf::{Cx, Factory, NewUnit, On, Outcome, Standing, Stands, Stop, Unit, UnitId, json};

use crate::compare::usable_recording;
use crate::land_recordings;
use crate::port::{self, port_path, recording_path, rulings_path, shown};
use crate::rulings_said::{read_if_there, usable_rulings};

pub const KIND: &str = "library";

pub fn register(factory: Factory) -> Factory {
    factory.program(KIND, port_library)
}

#[derive(Debug, Serialize, Deserialize)]
struct Seen {
    to_port: Vec<ToPort>,
    to_record: BTreeMap<String, String>,
    recorded_from: String,
    waived: BTreeMap<String, String>,
    has_a_port: BTreeSet<String>,
    cannot_be_ported: Vec<LeftOut>,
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
    recording: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct LeftOut {
    name: String,
    why: String,
}

impl ToPort {
    fn key(&self) -> String {
        format!("{} as recorded in {}", self.function, self.recording)
    }
}

impl Seen {
    fn asks_for_the_same_work_as(&self, other: &Seen) -> bool {
        self.to_port == other.to_port && self.recorded_from == other.recorded_from
    }

    fn left_out(&self, recorded_by: Option<UnitId>) -> Vec<String> {
        let details = recorded_by.map_or_else(String::new, |id| {
            format!("; the note of unit {id} says how recording it went")
        });
        let cannot = self
            .cannot_be_ported
            .iter()
            .map(|LeftOut { name, why }| format!("{name}: {why}"));
        let unrecorded = self.to_record.iter().map(|(function, why)| {
            format!("{function}: recording it gave no recording to port by: {why}{details}")
        });
        cannot.chain(unrecorded).collect()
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
    let now = see_the_tip(cx, unit)?;
    if !now.asks_for_the_same_work_as(&seen) {
        return Ok(Outcome::HandedBack {
            why: String::from(
                "the library or its recordings changed while the ports were written: the next attempt files what is new",
            ),
        });
    }
    Ok(Outcome::Finished {
        note: note(&filed, &ended, &now, now.left_out(asked_last)),
    })
}

fn with_recordings_landed(cx: &mut Cx<'_>, unit: &Unit) -> Result<Recorded, Stop> {
    let mut asked_last = None;
    let mut asked = BTreeSet::new();
    loop {
        let seen = see_the_tip(cx, unit)?;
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
    let callees: Vec<(&str, UnitId)> = wanted
        .calls
        .iter()
        .filter_map(|callee| Some((callee.as_str(), *filed.get(callee.as_str())?)))
        .collect();
    let needs: Vec<On> = callees.iter().map(|(_, id)| On::Unit(*id)).collect();
    let body = match callees.is_empty() {
        true => String::new(),
        false => format!(
            "It calls functions whose ports have landed, except that one the owner waived has no port. The port is one file that stands alone, so copy what it needs from theirs:\n\n{}",
            callees
                .iter()
                .map(|(callee, _)| format!("- `{callee}` in {}\n", port_path(callee)))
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
            })),
            labels: &seen.labels,
            priority: seen.priority,
            ..NewUnit::default()
        },
    )
}

fn note(
    filed: &BTreeMap<&str, UnitId>,
    ended: &[Standing],
    now: &Seen,
    mut left_out: Vec<String>,
) -> String {
    let mut ported = Vec::new();
    for (function, id) in filed {
        let stands = ended
            .iter()
            .find(|standing| standing.on == On::Unit(*id))
            .map(|standing| &standing.stands);
        match stands {
            Some(Stands::Done { .. }) => match now.waived.get(*function) {
                Some(waiver) => left_out.push(format!("{function}: {waiver}")),
                None if now.has_a_port.contains(*function) => ported.push(*function),
                None => left_out.push(format!(
                    "{function}: unit {id} ended, but {} is not there",
                    port_path(function)
                )),
            },
            Some(other) => left_out.push(format!("{function}: its port is {other}")),
            None => left_out.push(format!("{function}: its port has not ended")),
        }
    }
    let mut note = match ported.as_slice() {
        [] => String::from("ported nothing"),
        ported => format!("ported {}", ported.join(", ")),
    };
    if !left_out.is_empty() {
        note.push_str(&format!("\nnot ported:\n- {}", left_out.join("\n- ")));
    }
    note
}

fn see_the_tip(cx: &mut Cx<'_>, unit: &Unit) -> Result<Seen, Stop> {
    let workspace = cx.workspace_at_tip()?;
    cx.observe(&workspace, "the library", |workspace| {
        see(&workspace.path, unit).map_err(shown)
    })
}

fn see(tree: &Path, unit: &Unit) -> anyhow::Result<Seen> {
    let sources = tree.join(SOURCES);
    let bench = Bench::default();
    let listing = Listing::of(&sources, &bench.python).map_err(anyhow::Error::from_boxed)?;
    if listing.names().next().is_none() {
        bail!("{SOURCES} defines no public name: is the library there?");
    }
    let library = bench.describe(&sources).map_err(anyhow::Error::msg)?;
    let mut to_port = Vec::new();
    let mut to_record = BTreeMap::new();
    let mut waived = BTreeMap::new();
    let mut has_a_port = BTreeSet::new();
    let mut cannot_be_ported = Vec::new();
    let mut recorded_from = BTreeMap::new();
    for listed in listing.names().filter(|listed| can_be_a_function(listed)) {
        let function = original(&listed.name);
        let described = match recordable(listed, &function, &library) {
            Ok(described) => described,
            Err(why) => {
                cannot_be_ported.push(LeftOut {
                    name: function,
                    why,
                });
                continue;
            }
        };
        let path = recording_path(&function);
        let written = std::fs::read_to_string(tree.join(&path)).map_err(|error| error.to_string());
        if let Err(why) = is_current(&written, &function, &library) {
            recorded_from.insert(function.clone(), &described.files);
            to_record.insert(function, why);
            continue;
        }
        let written = written.unwrap_or_default();
        match usable_recording(
            Ok(&written),
            Path::new(&path),
            &function,
            Path::new(SOURCES),
        )
        .and_then(|_| waiver(tree, &function))
        {
            Ok(waiver) => {
                if let Some(waiver) = waiver {
                    waived.insert(function.clone(), waiver);
                }
                if tree.join(port_path(&function)).is_file() {
                    has_a_port.insert(function.clone());
                }
                to_port.push(ToPort {
                    calls: listed.calls.iter().map(|name| original(name)).collect(),
                    recording: digest(written.as_bytes()),
                    function,
                });
            }
            Err(why) => cannot_be_ported.push(LeftOut {
                name: function,
                why: shown(why),
            }),
        }
    }
    let recorded_from = json!({
        "functions": recorded_from,
        "python": library.python,
        "unicode": library.unicode,
        "generator": GENERATOR,
    });
    Ok(Seen {
        to_port,
        to_record,
        recorded_from: digest(recorded_from.to_string().as_bytes()),
        waived,
        has_a_port,
        cannot_be_ported,
        labels: unit.labels.clone(),
        priority: unit.priority,
    })
}

fn waiver(tree: &Path, function: &str) -> anyhow::Result<Option<String>> {
    let path = rulings_path(function);
    let rulings = usable_rulings(read_if_there(&tree.join(&path))?, &path, function)?;
    Ok(rulings.waiver().map(|ruling| {
        format!(
            "the owner waived it (q:{}): {:?}",
            ruling.question, ruling.words
        )
    }))
}

fn can_be_a_function(listed: &Listed) -> bool {
    let because = |is: fn(&Reason) -> bool| listed.reasons.iter().any(is);
    let is_another_name = because(|reason| matches!(reason, Reason::OtherNameFor { .. }));
    let is_a_value = because(|reason| matches!(reason, Reason::Value));
    let is_bound_again = because(|reason| matches!(reason, Reason::BoundMoreThanOnce { .. }));
    !is_another_name && (!is_a_value || is_bound_again)
}

fn recordable<'library>(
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

fn is_current(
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

fn original(listed: &str) -> String {
    match listed.rsplit_once('.') {
        Some((module, name)) => format!("{module}:{name}"),
        None => String::from(listed),
    }
}

fn digest(of: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(of))
}
