mod kept;
mod looked;

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command, value_parser};
use lane::KeptTexts;
use os::{Apart, JobName};
use wf::first_look::WorkTree;
use wf::hook::{Answer, Event, Handler, Moment, StartedBy, StateDir};
use wf::{Factory, Hand};

use crate::branch::branch_here;
use crate::news::kept::{Asked, NewsOfSession};
use crate::news::looked::looked;

pub const PULL_REQUEST_NEWS: &str = "pull request news";
const COMMAND: &str = "pull-request-news";
const LOOK: &str = "look";
const SESSION: &str = "session";
const ASKED: &str = "asked";
const FAILED: u8 = 1;
const LONGEST_LOOK: Duration = Duration::from_mins(2);
const LONGEST_START: Duration = Duration::from_millis(900);
const PASSED_ON_BESIDE_THE_SIGN_IN: [&str; 4] = ["HOME", "PATH", "GH_HOST", lane::GITHUB_FILE_ENV];

pub fn tells_of_its_pull_request(factory: Factory) -> Factory {
    let look = Command::new(LOOK)
        .about("Ask GitHub about the pull request of the branch a session opened on, and keep what is new for its next tool call")
        .arg(Arg::new(SESSION).value_name("SESSION").required(true))
        .arg(
            Arg::new(ASKED)
                .value_name("ASKED")
                .required(true)
                .value_parser(value_parser!(i64)),
        );
    factory
        .on_hook_where(
            PULL_REQUEST_NEWS,
            is_concerned_by,
            Handler::WithoutStore(ask_or_tell),
        )
        .subcommands(
            Command::new(COMMAND)
                .about("Look up what became of a branch's pull request, for a session that opened on it")
                .hide(true),
            FAILED,
            [(look, wf::Handler::WithoutStore(look_for_a_session))],
        )
}

fn opens(event: &Event) -> bool {
    matches!(
        event.moment,
        Moment::SessionStarts(StartedBy::New | StartedBy::Resumed)
    )
}

fn is_of_a_session_wf_started(event: &Event) -> bool {
    event.step.is_some()
        || [lane::WF_UNIT, lane::WF_REVIEW]
            .iter()
            .any(|name| std::env::var_os(name).is_some())
}

fn name_of_the_session(event: &Event) -> String {
    format!("{}.{}", event.app, event.session)
}

fn is_concerned_by(event: &Event, state_dir: &StateDir) -> bool {
    if event.session.is_empty() || event.subagent.is_some() || is_of_a_session_wf_started(event) {
        return false;
    }
    let has_news = || {
        state_dir.find().is_ok_and(|state_dir| {
            NewsOfSession::in_state(&state_dir, &name_of_the_session(event)).waits()
        })
    };
    opens(event) || (matches!(event.moment, Moment::AfterTool { .. }) && has_news())
}

fn ask_or_tell(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let session = name_of_the_session(event);
    if opens(event) {
        ask(event, &session, hand)?;
        return Ok(Answer::Nothing);
    }
    let told = NewsOfSession::in_state(hand.state_dir(), &session).tell(hand.now())?;
    Ok(told.map_or(Answer::Nothing, Answer::ForAgent))
}

fn work_tree_of(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<WorkTree> {
    let factorys = WorkTree::around(hand.root()?)
        .context("cannot find the repository of the factory's checkout")?;
    let sessions = WorkTree::around(&event.folder)
        .filter(|sessions| sessions.repository == factorys.repository);
    Ok(sessions.unwrap_or(factorys))
}

fn ask(event: &Event, session: &str, hand: &Hand<'_, ()>) -> anyhow::Result<()> {
    let is_a_trial = !matches!(KeptTexts::in_state_dir(hand.state_dir()), Ok(None));
    if is_a_trial {
        return Ok(());
    }
    let root = work_tree_of(event, hand)?.top;
    let Some(branch) = branch_here(Path::new(&root))? else {
        return Ok(());
    };
    if branch == hand.default_branch()?.branch {
        return Ok(());
    }
    let asked = Asked {
        at: hand.now().as_microsecond(),
        root,
        branch,
    };
    let look = looks_apart(&asked, session, hand)?;
    NewsOfSession::in_state(hand.state_dir(), session).ask(asked, hand.now())?;
    look.start(LONGEST_START)?;
    Ok(())
}

fn looks_apart(asked: &Asked, session: &str, hand: &Hand<'_, ()>) -> anyhow::Result<Apart> {
    let words = |path: &Path| path.to_string_lossy().into_owned();
    let command = [
        words(&os::executable()?),
        String::from("--quiet"),
        String::from("--state-dir"),
        words(&std::path::absolute(hand.state_dir())?),
        COMMAND.to_owned(),
        LOOK.to_owned(),
        String::from("--"),
        session.to_owned(),
        asked.at.to_string(),
    ];
    Ok(Apart {
        name: JobName::new(format!("{COMMAND}-{}-{}", asked.at, std::process::id()))?,
        command: command.into(),
        dir: (&asked.root).into(),
        env: std::collections::BTreeMap::new(),
        passed_by_name: PASSED_ON_BESIDE_THE_SIGN_IN
            .into_iter()
            .chain(lane::SIGN_IN_ENV)
            .map(str::to_owned)
            .collect(),
        time_limit: LONGEST_LOOK,
    })
}

fn look_for_a_session(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let session = matches
        .get_one::<String>(SESSION)
        .context("name the session")?;
    let at = *matches
        .get_one::<i64>(ASKED)
        .context("say which time it asked")?;
    let span = tracing::info_span!("pull_request_news", session);
    let _entered = span.enter();
    let news = NewsOfSession::in_state(hand.state_dir(), session);
    let Some(asked) = news.asked(at)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let found = looked(hand, &asked);
    if let Err(error) = &found {
        tracing::warn!(name: "pull_request_news.look_failed", error = format!("{error:#}"), "pull_request_news.look_failed");
    }
    news.found(at, found.as_ref().map(Option::as_ref), hand.now())?;
    found.map(|_| ExitCode::SUCCESS)
}
