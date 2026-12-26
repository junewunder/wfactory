use std::path::Path;

use improve::{InRepository, ToTakeOut, quoted};
use mining::{AssignmentFiles, StateLog};
use wf::Factory;
use wf::anyhow::Result;

use crate::Keeping;
use crate::issue_work::ASSIGNMENT;
use crate::retired::LIST;
use crate::trial::ISSUE;

const ASSIGNMENT_FILES: [&str; 2] = [ASSIGNMENT, ISSUE];

const RECORDS_A_RETIREMENT: &str = "wfactory experiment retire";

pub fn register(factory: Factory) -> Factory {
    let factory = mining::register_naming(factory, &ASSIGNMENT_FILES, Some(RECORDS_A_RETIREMENT));
    improve::register::<Keeping>(factory)
}

impl InRepository for Keeping {
    const ASSIGNMENT_FILES: &'static [&'static str] = &ASSIGNMENT_FILES;

    fn how_to_retire(out: &ToTakeOut<'_>) -> String {
        let kept_text = if out.is_new_there { "" } else { " --text TEXT" };
        let listed = if out.is_a_guide && out.is_new_there {
            format!("\nthen add the guide to {LIST}")
        } else {
            String::new()
        };
        format!(
            "{}\ntake it out, then: {RECORDS_A_RETIREMENT} --title {} --path {}{kept_text} --observed {} --return-when TEXT{listed}",
            out.files(),
            quoted(&format!("Take out {}", out.piece)),
            quoted(out.piece),
            quoted(out.observed),
        )
    }
}

pub fn open(state_dir: &Path) -> Result<StateLog> {
    let files = AssignmentFiles::named(&ASSIGNMENT_FILES.map(String::from));
    Ok(StateLog::open(state_dir)?.with_assignment_in(files))
}
