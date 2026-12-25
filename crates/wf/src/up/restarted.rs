use std::process::ExitCode;

use jiff::SignedDuration;
use lane::Returned;
use serde::Serialize;

use crate::output::Render;

pub const COMES_BACK_WITHIN: SignedDuration = SignedDuration::from_mins(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemberRestarted {
    pub name: String,
    pub came_back: bool,
    pub job: Option<String>,
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestartedLine {
    pub run: i64,
    pub members: Vec<MemberRestarted>,
}

impl MemberRestarted {
    pub fn of(name: String, returned: Returned) -> MemberRestarted {
        let (job, why) = match returned {
            Returned::Back { job } => (Some(job), None),
            Returned::Failed { why } => (None, Some(why)),
            Returned::NotYet { why } => (None, Some(format!("after {COMES_BACK_WITHIN:#}, {why}"))),
        };
        MemberRestarted {
            name,
            came_back: why.is_none(),
            job,
            why,
        }
    }
}

impl RestartedLine {
    pub fn all_came_back(&self) -> bool {
        self.members.iter().all(|member| member.came_back)
    }

    pub fn exit_code(&self) -> ExitCode {
        if self.all_came_back() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}

impl Render for RestartedLine {
    fn human(&self) -> String {
        self.members
            .iter()
            .map(|member| match &member.why {
                None => format!(
                    "{} came back: its new process {} ran its first look",
                    member.name,
                    member.job.as_deref().unwrap_or_default()
                ),
                Some(why) => format!("{} did not come back: {why}", member.name),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
