use serde::Serialize;

use crate::check::{Judged, RunCheck};
use crate::session::Candidate;
use crate::workspace::{DETACHED, Workspace};
use crate::{Cx, Error, Stop};

#[doc = "```compile_fail,E0308
fn hand_off(cx: &mut lane::Cx<'_>, workspace: &lane::Workspace, measured: lane::Measured) {
    let _ = cx.hand_off(workspace, measured, &[]);
}
```

```compile_fail,E0308
fn land(cx: &mut lane::Cx<'_>, workspace: &lane::Workspace, measured: lane::Measured) {
    let _ = cx.land(workspace, measured, &[]);
}
```"]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Measured {
    pub check: String,
    pub commit: String,
    pub tree: Option<String>,
    #[serde(flatten)]
    pub judged: Judged,
    pub output_tail: Option<String>,
}

pub(crate) const CHECK_OUT_STEP: &str = "check_out";
pub(crate) const MEASURE_HEAD_STEP: &str = "measure_head";

#[derive(Serialize)]
struct CheckOutInput<'a> {
    commit: &'a str,
}

impl Cx<'_> {
    pub fn measure(
        &mut self,
        workspace: &Workspace,
        checks: &[RunCheck],
    ) -> Result<Vec<Measured>, Stop> {
        let head = self.step(MEASURE_HEAD_STEP, &(), |cx, _| {
            Ok(cx.git().head(&workspace.path).map_err(Error::from)?)
        })?;
        self.measured_at(workspace, Candidate::of(head), checks)
    }

    pub fn measure_at(
        &mut self,
        workspace: &Workspace,
        commit: &str,
        checks: &[RunCheck],
    ) -> Result<Vec<Measured>, Stop> {
        if workspace.branch != DETACHED {
            return Err(Error::MeasuresAwayFromItsBranch {
                branch: workspace.branch.clone(),
            }
            .into());
        }
        self.step(CHECK_OUT_STEP, &CheckOutInput { commit }, |cx, _| {
            let trees = cx.hold_tree_while_claimed()?;
            cx.git()
                .restore(&workspace.path, commit)
                .map_err(Error::from)?;
            drop(trees);
            cx.prepare(workspace)
        })?;
        self.measured_at(workspace, Candidate::of(commit.to_owned()), checks)
    }

    fn measured_at(
        &mut self,
        workspace: &Workspace,
        at: Candidate,
        checks: &[RunCheck],
    ) -> Result<Vec<Measured>, Stop> {
        let mut measured = Vec::new();
        for check in checks {
            let record = self.check_by_running(workspace, &at, check)?;
            measured.push(Measured {
                check: check.name.clone(),
                commit: at.commit().to_owned(),
                tree: record.tree,
                judged: record.judged,
                output_tail: record.output_tail,
            });
        }
        Ok(measured)
    }
}
