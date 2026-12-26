use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use lane::SessionIds;

use super::Factory;
use crate::cli::{GIT_HOOK, GitHook, GitHookArgs, Global};
use crate::guard::at_git::{GitAct, InGit, RefSent};
use crate::guard::packs::InForce;
use crate::guard::refusals::Settled;
use crate::guard::ways::Ways;
use crate::guard::{Judged, Judging};
use crate::hook::{Answer, App, Event, Moment, Step};
use crate::output;

pub const REFUSES_EXIT: u8 = 77;
const INDEX_ENV: &str = "GIT_INDEX_FILE";
const CODEX_THREAD_ENV: &str = "CODEX_THREAD_ID";
const SET_BY_AN_AGENT_APP: [&str; 11] = [
    lane::WF_UNIT,
    lane::CLAUDE_SESSION_VAR,
    CODEX_THREAD_ENV,
    "CLAUDECODE",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "COPILOT_CLI",
    "CURSOR_AGENT",
    "GEMINI_CLI",
    "OPENCODE",
    "AI_AGENT",
];
const ENDING_DESCENDANTS: Duration = Duration::from_millis(250);

pub(super) fn set_by_an_agent_app(
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<&'static str> {
    SET_BY_AN_AGENT_APP
        .into_iter()
        .find(|name| var(name).is_some_and(|value| !value.to_string_lossy().trim().is_empty()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Who {
    Person,
    Agent { app: App, session: Option<String> },
}

impl Who {
    fn of(vars: impl Fn(&str) -> Option<String>) -> Who {
        let set = |name: &str| vars(name).filter(|value| !value.trim().is_empty());
        let is_an_agent = set(lane::WFS_OWN_GIT).is_none()
            && set_by_an_agent_app(|name| vars(name).map(Into::into)).is_some();
        if !is_an_agent {
            return Who::Person;
        }
        let claudes = SessionIds::of(&vars).session;
        let codexs = set(CODEX_THREAD_ENV).filter(|_| claudes.is_none());
        let app = if codexs.is_some() {
            App::Codex
        } else {
            App::ClaudeCode
        };
        let is_in_a_lane = set(lane::WF_UNIT).is_some();
        Who::Agent {
            app,
            session: claudes.or(codexs).filter(|_| !is_in_a_lane),
        }
    }

    fn app(&self) -> App {
        match self {
            Who::Person => App::ClaudeCode,
            Who::Agent { app, .. } => *app,
        }
    }

    fn session(&self) -> Option<&str> {
        match self {
            Who::Person => None,
            Who::Agent { session, .. } => session.as_deref(),
        }
    }
}

impl Factory {
    pub(super) fn answer_git_hook(&self, args: &GitHookArgs, global: &Global) -> ExitCode {
        let about = args.hook.what_it_is_about();
        let answer = self.asked_by_git(args, global).unwrap_or_else(|error| {
            Answer::ForAgent(format!("Its guards could not look: {error:#}."))
        });
        let name = &self.name;
        let ended = match answer {
            Answer::Refusal(words) => {
                output::step(&format!("{name} refuses this {about}. {words}"));
                ExitCode::from(REFUSES_EXIT)
            }
            Answer::ForAgent(words) => {
                output::step(&format!(
                    "{name}, about this {about}, which goes on: {words}"
                ));
                ExitCode::SUCCESS
            }
            _ => ExitCode::SUCCESS,
        };
        os::start_nothing_more_and_end_descendants(ENDING_DESCENDANTS);
        ended
    }

    fn asked_by_git(&self, args: &GitHookArgs, global: &Global) -> anyhow::Result<Answer> {
        let act = act_of(args)?;
        let who = Who::of(|name| std::env::var(name).ok());
        let folder = match crate::logging::git_toplevel() {
            Some(top) => top,
            None => std::env::current_dir().context("cannot read the current directory")?,
        };
        let state_dir = crate::logging::state_dir(global.state_dir.as_deref())?;
        let ways = Ways::read(&state_dir).unwrap_or_default();
        let guards: Vec<InForce> = self
            .guards
            .to_judge(&ways)
            .filter(|held| held.guard.at_git.is_some())
            .collect();
        if guards.is_empty() {
            return Ok(Answer::Nothing);
        }
        let in_git = Arc::new(InGit {
            folder,
            act,
            answer_by: None,
        });
        let limit = self.hook_limits.before_tool.unsigned_abs();
        let judged = Judging::at_git(&guards, &in_git, who == Who::Person, limit).judged();
        if judged.has_nothing_to_log() {
            return Ok(Answer::Nothing);
        }
        let answer = self.settled_and_logged(&judged, &in_git, &who, global, &state_dir);
        Ok(match answer {
            Answer::Refusal(words) if who == Who::Person => Answer::Refusal(format!(
                "{words}\nIf it is right all the same, git {} --no-verify leaves this look out.",
                args.hook.what_it_is_about()
            )),
            answer => answer,
        })
    }

    fn settled_and_logged(
        &self,
        judged: &Judged<'_>,
        in_git: &InGit,
        who: &Who,
        global: &Global,
        state_dir: &Path,
    ) -> Answer {
        let event = Arc::new(event_of(in_git, who));
        crate::guard::hides_what_is_listed_where_it_acts(&event);
        let told_in_the_log = Global {
            quiet: true,
            ..global.clone()
        };
        let mut answered = None;
        let logged = crate::logging::create_state_dir(state_dir).and_then(|()| {
            crate::run_in(
                state_dir,
                &told_in_the_log,
                GIT_HOOK,
                |state_dir, clock, _| {
                    let settled = if who.session().is_some() {
                        judged.settled_in_git(in_git, &event, state_dir, clock())
                    } else {
                        Settled::default()
                    };
                    let answer = judged.answer(&settled, &self.name);
                    let is_refused = matches!(answer, Answer::Refusal(_));
                    answered = Some(answer);
                    let watched = judged.watched_call(is_refused, clock());
                    judged.log(&event, &settled, false, watched.as_ref(), None, state_dir);
                    Ok(ExitCode::SUCCESS)
                },
            )
        });
        if let Err(error) = logged {
            output::error(&error);
        }
        answered.unwrap_or_else(|| judged.answer(&Settled::default(), &self.name))
    }
}

fn act_of(args: &GitHookArgs) -> anyhow::Result<GitAct> {
    Ok(match args.hook {
        GitHook::PreCommit => GitAct::Commit {
            index: index_named_by_git()?,
        },
        GitHook::PrePush => {
            let mut input = String::new();
            std::io::stdin()
                .read_to_string(&mut input)
                .context("cannot read the refs git hands over")?;
            GitAct::Push {
                remote: args.given.first().cloned().unwrap_or_default(),
                refs: RefSent::each_in(&input)?,
            }
        }
    })
}

fn index_named_by_git() -> anyhow::Result<Option<PathBuf>> {
    std::env::var_os(INDEX_ENV)
        .filter(|index| !index.is_empty())
        .map(|index| std::path::absolute(index).context("cannot tell where git's index is"))
        .transpose()
}

fn event_of(in_git: &InGit, who: &Who) -> Event {
    let app = who.app();
    Event {
        app,
        session: who.session().unwrap_or_default().to_owned(),
        subagent: None,
        folder: in_git.folder.clone(),
        step: Step::of_this_process(),
        permission_mode: None,
        moment: Moment::BeforeTool(app.call_that_runs(&in_words(&in_git.act))),
    }
}

fn in_words(act: &GitAct) -> String {
    match act {
        GitAct::Commit { .. } => {
            let tree = Command::new("git").arg("write-tree").output();
            let tree = tree
                .ok()
                .filter(|written| written.status.success())
                .map(|written| String::from_utf8_lossy(&written.stdout).trim().to_owned())
                .unwrap_or_else(|| String::from("not known"));
            format!("git's pre-commit hook, for a commit of the tree {tree}")
        }
        GitAct::Push { remote, refs } => {
            let refs: Vec<String> = refs.iter().map(RefSent::in_words).collect();
            format!(
                "git's pre-push hook, for a push to {} of {}",
                crate::install::without_a_sign_in(remote),
                refs.join(", ")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who(set: &[(&str, &str)]) -> Who {
        Who::of(|name| {
            set.iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn an_agent_is_known_by_what_its_app_sets_and_wfs_own_git_is_none() {
        assert_eq!(who(&[("PATH", "/bin"), ("CLAUDECODE", "")]), Who::Person);
        for name in SET_BY_AN_AGENT_APP {
            assert!(matches!(who(&[(name, "1")]), Who::Agent { .. }), "{name}");
            let by_wf = who(&[(name, "1"), (lane::WFS_OWN_GIT, "1")]);
            assert_eq!(by_wf, Who::Person, "{name}");
        }
    }

    #[test]
    fn a_session_a_person_can_be_asked_in_is_named_and_a_lanes_is_not() {
        let codexs = who(&[(CODEX_THREAD_ENV, "t1")]);
        assert_eq!((codexs.app(), codexs.session()), (App::Codex, Some("t1")));
        let claudes = [("CLAUDECODE", "1"), (lane::CLAUDE_SESSION_VAR, "s1")];
        assert_eq!(who(&claudes).session(), Some("s1"));
        let in_a_lane = [claudes[0], claudes[1], (lane::WF_UNIT, "7")];
        assert_eq!(who(&in_a_lane).session(), None);
    }
}
