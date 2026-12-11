use serde::Serialize;

use crate::check::{Judged, RunCheck};
use crate::session::Candidate;
use crate::workspace::Workspace;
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

impl Cx<'_> {
    pub fn measure(
        &mut self,
        workspace: &Workspace,
        checks: &[RunCheck],
    ) -> Result<Vec<Measured>, Stop> {
        let head = self.git().head(&workspace.path).map_err(Error::from)?;
        let at = Candidate::of(head);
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
