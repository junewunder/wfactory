use std::path::Path;

use mining::{AssignmentFiles, StateLog};
use wf::Factory;
use wf::anyhow::Result;

use crate::issue_work::ASSIGNMENT;
use crate::trial::ISSUE;

const ASSIGNMENT_FILES: [&str; 2] = [ASSIGNMENT, ISSUE];

const RECORDS_A_RETIREMENT: &str = "wfactory experiment retire";

pub fn register(factory: Factory) -> Factory {
    let factory = mining::register_naming(factory, &ASSIGNMENT_FILES, Some(RECORDS_A_RETIREMENT));
    improve::register_with_assignment_in(factory, &ASSIGNMENT_FILES)
}

pub fn open(state_dir: &Path) -> Result<StateLog> {
    let files = AssignmentFiles::named(&ASSIGNMENT_FILES.map(String::from));
    Ok(StateLog::open(state_dir)?.with_assignment_in(files))
}
