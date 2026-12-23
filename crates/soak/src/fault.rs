use std::path::Path;
use std::time::Duration;

use crate::rig::held;

pub struct Struck<'a> {
    pub root: &'a Path,
    pub function: &'a str,
}

pub type Does = fn(&Struck<'_>) -> std::io::Result<()>;

#[derive(Debug)]
pub struct Fault {
    pub name: &'static str,
    pub while_open: &'static [&'static str],
    pub lasts: Duration,
    pub inject: Does,
    pub undo: Does,
}

pub static FAULTS: [Fault; 1] = [Fault {
    name: "stalled-worker",
    while_open: &["session"],
    lasts: Duration::from_secs(1),
    inject: |struck| std::fs::write(held(struck.root, struck.function), ""),
    undo: |struck| std::fs::remove_file(held(struck.root, struck.function)),
}];

pub fn names() -> [&'static str; FAULTS.len()] {
    FAULTS.each_ref().map(|fault| fault.name)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const RECORDS: &str = "soak/faults";

    fn recorded() -> BTreeSet<String> {
        let records = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(RECORDS);
        std::fs::read_dir(records)
            .unwrap()
            .filter_map(|record| {
                let written = std::fs::read_to_string(record.unwrap().path()).unwrap();
                let record: toml::Table = toml::from_str(&written).unwrap();
                Some(record.get("rig_fault")?.as_str().unwrap().to_owned())
            })
            .collect()
    }

    fn mismatches(rig: &[&str], recorded: &BTreeSet<String>) -> Vec<String> {
        let unrecorded = rig
            .iter()
            .filter(|name| !recorded.contains(**name))
            .map(|name| {
                format!(
                    "the rig's fault {name} has no record: add {RECORDS}/{name}.toml with rig_fault = \"{name}\""
                )
            });
        let unknown = recorded
            .iter()
            .filter(|name| !rig.contains(&name.as_str()))
            .map(|name| {
                format!(
                    "a record in {RECORDS} names the rig fault {name}, which is not in FAULTS in crates/soak/src/fault.rs: write the name it has now"
                )
            });
        unrecorded.chain(unknown).collect()
    }

    #[test]
    fn every_fault_of_the_rig_has_a_record_and_every_recorded_rig_fault_exists() {
        let wrong = mismatches(&names(), &recorded());
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn a_fault_with_no_record_and_a_record_of_no_fault_are_refused() {
        let wrong = mismatches(&["flood"], &BTreeSet::from([String::from("draught")]));
        assert_eq!(wrong.len(), 2, "{wrong:?}");
        assert!(wrong[0].contains("add soak/faults/flood.toml"), "{wrong:?}");
        assert!(
            wrong[1].contains("names the rig fault draught"),
            "{wrong:?}"
        );
    }
}
