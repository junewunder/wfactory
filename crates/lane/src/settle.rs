use tracker::{On, QuestionRef, Standing};

use crate::ask_owner::with_answers;
use crate::command::Ran;
use crate::session::{Ask, Said};
use crate::session_jobs::ran_in_words;
use crate::wait_on::Wait;
use crate::workspace::Workspace;
use crate::{Cx, Stop};

pub const JOB_ENDED: &str = "The job a session submitted waits on has ended. The work tree is as the last session left it: carry on from there with how the job ended.";

pub fn with_jobs_ended(ask: &Ask, ran: &[Ran]) -> Ask {
    if ran.is_empty() {
        return ask.clone();
    }
    let lines: Vec<String> = ran
        .iter()
        .map(|ran| format!("- {}", ran_in_words(ran)))
        .collect();
    Ask {
        prompt: format!("{}\n\n---\n{JOB_ENDED}\n{}", ask.prompt, lines.join("\n")),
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
        let mut jobs_ran: Vec<Ran> = Vec::new();
        let mut next = ask.clone();
        let mut waited = 0;
        loop {
            let said = self.session_again_if_a_repair_is_lost(workspace, &next)?;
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
                    let mut fresh = with_jobs_ended(&with_answers(ask, &heard), &jobs_ran);
                    let choice = next.choice();
                    if choice.name.is_some() {
                        fresh.worker = Some(choice);
                    }
                    fresh
                }
                Said::Waits { job, session, .. } => {
                    let woke = self.wait_on(Wait::on([job.on()]))?;
                    let Some(ran) = job.ran(&woke) else {
                        return Ok(said);
                    };
                    jobs_ran.push(ran);
                    Ask {
                        continues: Some(session.clone()),
                        ..with_jobs_ended(&with_answers(ask, &heard), &jobs_ran)
                    }
                }
                _ => return Ok(said),
            };
            waited += 1;
        }
    }
}
