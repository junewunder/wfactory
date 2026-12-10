use tracker::{On, QuestionRef, Standing};

use crate::ask_owner::with_answers;
use crate::command::Ran;
use crate::session::{Ask, Said, SessionRef};
use crate::session_jobs::ran_in_words;
use crate::wait_on::Wait;
use crate::workspace::Workspace;
use crate::{Cx, Stop};

pub const JOB_ENDED: &str = "The job you submitted waits on has ended. The work tree is as you left it: carry on from there with how it ended.";

pub fn with_job_ended(ask: &Ask, ran: &Ran, session: &SessionRef) -> Ask {
    Ask {
        prompt: format!(
            "{}\n\n---\n{JOB_ENDED}\n- {}",
            ask.prompt,
            ran_in_words(ran)
        ),
        continues: Some(session.clone()),
        ..ask.clone()
    }
}

impl Cx<'_> {
    pub fn session_until_settled(
        &mut self,
        workspace: &Workspace,
        ask: &Ask,
        rounds: u32,
    ) -> Result<Said, Stop> {
        let mut heard: Vec<Standing> = Vec::new();
        let mut next = ask.clone();
        let mut waited = 0;
        loop {
            let said = self.session(workspace, &next)?;
            if waited == rounds {
                return Ok(said);
            }
            next = match &said {
                Said::Needs { asked, .. } if !asked.is_empty() => {
                    let questions = asked
                        .iter()
                        .map(|id| On::Question(QuestionRef::Id(*id)))
                        .collect::<Vec<_>>();
                    heard.extend(self.wait_for_all(questions)?);
                    with_answers(ask, &heard)
                }
                Said::Waits { job, session, .. } => {
                    let woke = self.wait_on(Wait::on([job.on()]))?;
                    let Some(ran) = job.ran(&woke) else {
                        return Ok(said);
                    };
                    with_job_ended(&with_answers(ask, &heard), &ran, session)
                }
                _ => return Ok(said),
            };
            waited += 1;
        }
    }
}
