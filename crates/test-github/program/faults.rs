use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::github::GitHub;
use crate::state::{ASKED, CHANGED, KNOWN, WENT_WRONG, a_change_was_made};
use crate::{Answer, Refused};

const FAULT: &str = "fault";
const KILLS: &str = "kills the caller after call ";
const REFUSES: &str = "refuses call ";
const LOSES: &str = "loses the answer to call ";
const NO_ANSWER: &str = "gh: Bad Gateway (HTTP 502)";

static THE_ANSWER_IS_LOST: AtomicBool = AtomicBool::new(false);

pub enum Fault {
    KillsTheCaller,
    LosesTheAnswer,
}

pub fn is_the_answer_lost() -> bool {
    THE_ANSWER_IS_LOST.load(Ordering::Relaxed)
}

pub fn of_this_call(github: &GitHub) -> Answer<Option<Fault>> {
    github.makes_folder(KNOWN)?;
    github.append(ASKED, ".")?;
    let Some(told) = github.text(FAULT)? else {
        return Ok(None);
    };
    let nth = this_call(github)?;
    let is_now = |fault: &str| told.strip_prefix(fault) == Some(&nth);
    let fault = if is_now(REFUSES) {
        github.write(WENT_WRONG, &told)?;
        return Err(Refused::because(NO_ANSWER));
    } else if is_now(KILLS) {
        Fault::KillsTheCaller
    } else if is_now(LOSES) {
        Fault::LosesTheAnswer
    } else {
        return Ok(None);
    };
    THE_ANSWER_IS_LOST.store(true, Ordering::Relaxed);
    Ok(Some(fault))
}

fn this_call(github: &GitHub) -> Answer<String> {
    Ok(github.text_or(ASKED, "")?.len().to_string())
}

pub fn notes_a_change(github: &GitHub) -> Answer {
    if a_change_was_made() {
        github.append(CHANGED, &(this_call(github)? + "\n"))?;
    }
    Ok(())
}

impl Fault {
    pub fn follows(self, github: &GitHub, answer: Answer) -> Answer {
        github.write(WENT_WRONG, &github.needed(FAULT)?)?;
        if let Fault::KillsTheCaller = self {
            let caller = std::os::unix::process::parent_id().to_string();
            let killed = Command::new("kill").args(["-KILL", &caller]).status();
            if !killed.is_ok_and(|killed| killed.success()) {
                github.remove(WENT_WRONG)?;
                return Err(Refused::because("the fake gh could not kill its caller"));
            }
        }
        answer.and(Err(Refused::because(NO_ANSWER)))
    }
}
