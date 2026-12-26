use super::FinishedCheck;

pub const GATE_TAKES_THIS_PASS: &str = "The gate can reuse this pass for the same check and command on this tree if its limits are no stricter.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reuse {
    ByTheGate,
    AdvisoryOnly,
    WhileFilesStay,
    ByNoGateWithSubmodulesEdited,
    ForTheFilesAskedAbout,
    FilesChanged,
    ChangedByItsRun,
    FilesUnknown,
}

pub(super) fn note(finished: &FinishedCheck) -> Option<String> {
    let words = match finished.reuse? {
        Reuse::ByTheGate => GATE_TAKES_THIS_PASS,
        Reuse::AdvisoryOnly => {
            "This run is advisory. If this check needs a fresh pass, the gate runs it again after you submit."
        }
        Reuse::WhileFilesStay | Reuse::ByNoGateWithSubmodulesEdited
            if finished.target.is_some() =>
        {
            "While the files stay as they are and no later run fails on them, run_check answers with this pass for the same target in every session and starts nothing."
        }
        Reuse::WhileFilesStay => {
            "While the files stay as they are and no later run fails on them, run_check answers with this pass in every session and starts nothing, and a unit's gate can take it for the same check and command if its limits are no stricter."
        }
        Reuse::ByNoGateWithSubmodulesEdited => {
            "While the files stay as they are, run_check answers with this pass, but the gate does not take it: a submodule holds changed or new files, which no commit of this repository holds. Commit them in the submodule, or undo them, and run the check again."
        }
        Reuse::ForTheFilesAskedAbout => {
            "It ran on a copy, and this pass is kept for the files as they were when the check was asked for: run_check answers with it whenever the files are those again."
        }
        Reuse::ChangedByItsRun => {
            "This pass is not reused: the run itself changed files in its copy, counting untracked ones git does not ignore."
        }
        Reuse::FilesChanged => {
            "This pass is not reused: the files changed after it started, counting untracked ones git does not ignore. Call run_check again to check them as they are now."
        }
        Reuse::FilesUnknown => "This pass is not reused: which files it ran on could not be read.",
    };
    Some(String::from(words))
}
