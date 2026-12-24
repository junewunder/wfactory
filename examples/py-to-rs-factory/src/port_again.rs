use std::collections::BTreeSet;
use std::path::Path;

use wf::anyhow;
use wf::{Factory, Hand, NewUnit, SignedDuration, Unit, UnitState, json};

use crate::committed::Committed;
use crate::compare::usable_recording;
use crate::ledger::TIP;
use crate::port::{self, recording_path, rulings_path, shown};
use crate::port_library::{self, digest, original, read_library, recordable};
use crate::record::RECORDED;
use crate::rulings_said::usable_rulings;
use crate::since_ported::SincePorted;
use crate::{
    Changed, GENERATOR, Library, Listing, Recording, SETTINGS, Settings, Standing, land_recordings,
};

pub const FUNCTION: &str = "port-again";
const EVERY: SignedDuration = SignedDuration::from_mins(10);
const REMOTE: &str = "origin";

pub fn register(factory: Factory) -> Factory {
    factory.every(FUNCTION, EVERY, |hand| {
        file_what_is_due(hand).map_err(shown)
    })
}

struct Tip<'a> {
    committed: Committed<'a>,
    settings: Settings,
    listing: Listing,
    library: Library,
}

enum Due {
    Nothing,
    Recording { because: String, state: String },
    Port { state: String },
    Told { why: String },
}

fn file_what_is_due(hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?.to_path_buf();
    let units = hand.tracker().list(None)?;
    let whole_library = |unit: &&Unit| unit.kind == port_library::KIND && is_at_work(unit);
    if let Some(unit) = units.iter().find(whole_library) {
        return hand.say(&format!(
            "unit {} records and ports what changed in the whole library, so nothing is filed beside it",
            unit.id
        ));
    }
    let id = fetched_tip(&root)?;
    let committed = Committed {
        tree: &root,
        commit: &id,
    };
    let recorded = committed.files_in(RECORDED)?;
    if recorded.is_empty() {
        return Ok(());
    }
    let scratch = tempfile::tempdir()?;
    let settings = Settings::committed(&committed)?;
    let sources = settings.unpack(&committed, scratch.path())?;
    let (listing, library) = read_library(&sources, &settings.bench())?;
    let tip = Tip {
        committed,
        settings,
        listing,
        library,
    };
    for path in recorded {
        let written = tip.committed.read(&path).map_err(shown);
        let recording = match written
            .as_deref()
            .map_err(Clone::clone)
            .and_then(Recording::read)
        {
            Ok(recording) if recording_path(&recording.original) == path => recording,
            Ok(recording) => {
                hand.say(&format!("{path} is of {}", recording.original))?;
                continue;
            }
            Err(why) => {
                hand.say(&format!("{path} is not a whole recording: {why}"))?;
                continue;
            }
        };
        let function = &recording.original;
        match tip.due(&recording)? {
            Due::Nothing => {}
            Due::Told { why } => hand.say(&format!("{function}: {why}"))?,
            Due::Recording { because, state } => {
                let body = format!("Its recording is out of date: {because}.");
                let payload = json!(land_recordings::Payload {
                    functions: vec![function.clone()],
                });
                let new = NewUnit {
                    title: &format!("Record {function} again"),
                    body: &body,
                    kind: land_recordings::KIND,
                    payload: Some(&payload),
                    ..NewUnit::default()
                };
                file(hand, &units, function, &state, &new)?;
            }
            Due::Port { state } => {
                let payload = json!(port::Payload {
                    function: function.clone(),
                    only_if_the_landed_port_fails: true,
                });
                let new = NewUnit {
                    title: &format!("Port {function} again"),
                    kind: port::KIND,
                    payload: Some(&payload),
                    ..NewUnit::default()
                };
                file(hand, &units, function, &state, &new)?;
            }
        }
    }
    Ok(())
}

fn file(
    hand: &mut Hand<'_>,
    units: &[Unit],
    function: &str,
    state: &str,
    new: &NewUnit<'_>,
) -> anyhow::Result<()> {
    let key = format!("{FUNCTION}/{}/{function}/{state}", new.kind);
    let was_asked = |unit: &&Unit| unit.key.as_ref() == Some(&key);
    let is_on_it =
        |unit: &&Unit| unit.kind == new.kind && is_at_work(unit) && names(unit, function);
    if units.iter().any(|unit| was_asked(&unit) || is_on_it(&unit)) {
        return Ok(());
    }
    let now = hand.now();
    let filed = hand.tracker().ensure(&key, new, now)?;
    hand.say(&format!("{}: filed as unit {}", new.title, filed.id()))
}

fn is_at_work(unit: &Unit) -> bool {
    !matches!(
        unit.state,
        UnitState::Done | UnitState::Dropped | UnitState::Stuck | UnitState::Parked
    )
}

fn names(unit: &Unit, function: &str) -> bool {
    match unit.kind.as_str() {
        port::KIND => unit
            .payload::<port::Payload>()
            .is_ok_and(|payload| payload.function == function),
        _ => unit
            .payload::<land_recordings::Payload>()
            .is_ok_and(|payload| payload.functions.iter().any(|named| named == function)),
    }
}

fn fetched_tip(root: &Path) -> anyhow::Result<String> {
    let checkout = Committed {
        tree: root,
        commit: TIP,
    };
    checkout.git(&["fetch", "--quiet", REMOTE])?;
    let id = checkout.git(&["rev-parse", "--verify", TIP])?;
    Ok(String::from(id.trim()))
}

impl Tip<'_> {
    fn due(&self, recording: &Recording) -> anyhow::Result<Due> {
        let function = &recording.original;
        match Standing::of(recording, &self.library) {
            Standing::Current => self.port_due(recording),
            Standing::Unknown { why } => Ok(Due::Told { why }),
            Standing::OutOfDate { reasons } => {
                let described = self
                    .library
                    .functions
                    .iter()
                    .find(|described| described.original() == *function);
                let Some(described) = described else {
                    return Ok(Due::Told {
                        why: String::from(
                            "it is gone from the library, so a port of it has no original and stays as it is",
                        ),
                    });
                };
                let imported_from = self.settings.imported_from();
                let read_from: BTreeSet<String> = recording
                    .files
                    .keys()
                    .chain(described.files.keys())
                    .map(|file| imported_from.join(file).display().to_string())
                    .chain([String::from(SETTINGS)])
                    .collect();
                let read_from: Vec<String> = read_from.into_iter().collect();
                let now = json!({
                    "recorded_at": self.last_change_to(&[recording_path(function)])?,
                    "library_changed_at": self.last_change_to(&read_from)?,
                    "files": described.files,
                    "inputs": described.inputs,
                    "python": self.library.python,
                    "unicode": self.library.unicode,
                    "generator": GENERATOR,
                });
                let reasons: Vec<String> = reasons.iter().map(Changed::to_string).collect();
                Ok(Due::Recording {
                    because: reasons.join("; "),
                    state: digest(now.to_string().as_bytes()),
                })
            }
        }
    }

    fn last_change_to(&self, paths: &[String]) -> anyhow::Result<Option<String>> {
        Ok(self.committed.changes_to(paths)?.into_iter().next())
    }

    fn port_due(&self, recording: &Recording) -> anyhow::Result<Due> {
        let function = &recording.original;
        let path = rulings_path(function);
        let written = self.committed.read_if_there(&path)?;
        let rulings = match usable_rulings(written, &path, function) {
            Ok(rulings) if rulings.waiver().is_some() => return Ok(Due::Nothing),
            Ok(rulings) => rulings,
            Err(why) => return Ok(Due::Told { why: shown(why) }),
        };
        let port = self.settings.port_path(function);
        let Some(since) = SincePorted::at(&self.committed, &port, recording, &rulings)? else {
            return Ok(Due::Nothing);
        };
        if let Err(why) = self.can_be_ported(recording) {
            return Ok(Due::Told {
                why: format!(
                    "its answers changed since its port landed, and it cannot be ported again: {why}"
                ),
            });
        }
        let wanted_from = since.wanted_from(&self.committed, function, &rulings)?;
        let state = json!([since.ported_at, since.wanted, wanted_from]);
        Ok(Due::Port {
            state: digest(state.to_string().as_bytes()),
        })
    }

    fn can_be_ported(&self, recording: &Recording) -> Result<(), String> {
        let function = &recording.original;
        let listed = self
            .listing
            .names()
            .find(|listed| original(&listed.name) == *function)
            .ok_or("it is no public name of the library, nor used by one")?;
        recordable(listed, function, &self.library)?;
        let path = recording_path(function);
        usable_recording(Ok(&recording.written()), Path::new(&path), function, None)
            .map(|_| ())
            .map_err(shown)
    }
}
