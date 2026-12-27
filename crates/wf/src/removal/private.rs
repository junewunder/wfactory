use std::path::Path;

use os::DiskWalk;

use super::shown::{Item, Kind, Removal};
use crate::install::{Edit, OwnSettings};
use crate::own_harness::{folder_of, state_is_kept_elsewhere};

pub(super) fn look(
    main: &Path,
    state: &Path,
    shown: &mut Removal,
    disk: &mut DiskWalk,
) -> anyhow::Result<Vec<Edit>> {
    let folder = folder_of(main);
    if folder.symlink_metadata().is_ok() {
        shown
            .in_the_way
            .extend(state_is_kept_elsewhere(state, main));
    }
    let edits = OwnSettings::of_this_person().without_private_servers(Some(main))?;
    show(&edits, shown, disk);
    for part in crate::own_harness::files_in(&folder) {
        shown.items.push(Item {
            kind: Kind::Private,
            what: part.display().to_string(),
            used: Some(disk.measure(&part)),
        });
    }
    Ok(edits)
}

pub(super) fn show(edits: &[Edit], shown: &mut Removal, disk: &mut DiskWalk) {
    for edit in edits {
        let path = edit.path.display();
        shown.items.push(Item {
            kind: if edit.is_a_script {
                Kind::Launcher
            } else {
                Kind::Entries
            },
            what: if edit.removes_the_file() {
                path.to_string()
            } else {
                format!("wf's own lines in {path}")
            },
            used: edit.removes_the_file().then(|| disk.measure(&edit.path)),
        });
    }
}
