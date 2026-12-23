mod kept;
mod tree;

use std::num::{NonZeroU32, NonZeroU64};

use serde::{Deserialize, Serialize};
use wf::anyhow::{self, Context, ensure};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches};
use wf::{
    Ask, Cx, Factory, Gathered, Hand, IssueRef, Issues, NewUnit, Outcome, Said, SignedDuration,
    Stop, Unit, WorkerChoice, Workspace, json,
};

use self::kept::{Kept, Readings};
use crate::arm::{self, Arm, fill};
use crate::intake::reading::{ANSWER_FORMAT, Reading, Reference};
use crate::issue_work::{ASSIGNMENT, assignment, gathered_in};
use crate::settings;

pub const KIND: &str = "reading";
pub const LANE: &str = "readings";
const COMMAND: &str = "reading";
const READER_LIMIT: SignedDuration = SignedDuration::from_mins(40);
const BEGUN: &str = "readings_begun";
const CHANGED: &str = "changed_by_reader";
const RESTORED: &str = "restored_after_reader";
const KEPT: &str = "reading_kept";
const ASKS_FOR_A_READING: &str = "Read the assignment below as whoever is about to do it would, and say what you understood. Do none of it: change no file, or your reading counts for nothing. You may read the code. Go by the gathered inputs, not by newer GitHub text. Ask the owner nothing: a choice you would have to ask about belongs in `decisions`.

Between the two rules is what the worker is told, word for word.

---

{told}

---

{format}

When you submit, the outcome is done and the report is that JSON object alone.";

#[derive(Args)]
struct Asks {
    #[arg(value_name = "ISSUE", help = "The issue's number")]
    issue: NonZeroU64,
    #[arg(
        long,
        value_name = "K",
        help = "How many readers to ask, each in a session of its own"
    )]
    readers: NonZeroU32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    issue: IssueRef,
    readers: NonZeroU32,
}

pub fn register(factory: Factory) -> Factory {
    factory
        .command(command(), queue)
        .program(KIND, read)
        .queued_lane(LANE, KIND)
}

fn command() -> Command {
    Asks::augment_args(
        Command::new(COMMAND)
            .about("Queue a unit that gives an issue to several fresh readers and keeps what each one understood")
            .after_help(format!("Only a lane of the kind {LANE} takes the unit: run one with lane --kind {LANE}, or start a run with up --kind {LANE}=1. The issue needs no label and is not changed, and nothing is landed. Each reader gets the issue as a worker would, in a session that cannot edit, and is told of no other reader. The unit's folder under {}/ in the state directory keeps reference.md, which is everything a reader was given, and reader-1.json and so on. Each of those holds a reading, or why it is invalid: the session gave none, or it changed the work tree. A later attempt of the unit starts over. Refused inside a unit's session, since it would spend sessions nobody approved.", kept::DIRECTORY)),
    )
}

fn queue(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let Asks { issue, readers } = Asks::from_arg_matches(matches)?;
    ensure!(
        std::env::var_os(lane::WF_UNIT).is_none(),
        "{} is set, so this is a unit's session, and {COMMAND} would spend {readers} more that nobody approved: ask the owner to run it",
        lane::WF_UNIT
    );
    let root = hand.root()?.to_path_buf();
    let repo = (crate::QUEUE.repository)(&root).map_err(anyhow::Error::msg)?;
    let at = IssueRef {
        repo,
        number: issue.get(),
    };
    let found = Issues::new(&crate::github(), &root, &at.repo)
        .view(at.number)
        .with_context(|| format!("cannot read {}", at.key()))?;
    let title = format!(
        "Ask {} what {} (#{}) asks for",
        fresh(readers),
        found.title,
        at.number
    );
    let now = hand.now();
    let unit = hand.tracker().add_unit(
        &NewUnit {
            title: &title,
            kind: KIND,
            payload: Some(&serde_json::to_value(Asked { issue: at, readers })?),
            ..NewUnit::default()
        },
        now,
    )?;
    hand.show(
        &format!("queued \"{title}\" (unit {unit}): a lane of the kind {LANE} takes it"),
        &json!({ "unit": unit, "readers": readers }),
    )
}

fn fresh(readers: NonZeroU32) -> String {
    match readers.get() {
        1 => String::from("1 fresh reader"),
        many => format!("{many} fresh readers"),
    }
}

fn read(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let Asked { issue: at, readers } = unit.payload()?;
    let red_base = match settings() {
        Ok((_, red_base)) => red_base,
        Err(why) => return Ok(Outcome::HandedBack { why }),
    };
    let arm = match arm::named(None) {
        Ok(arm) => arm,
        Err(unknown) => {
            return Ok(Outcome::Cant {
                why: unknown.to_string(),
            });
        }
    };
    let workspace = cx.workspace_at_tip()?;
    let gh = cx.gh().clone();
    let issue = cx.gather(&workspace, ASSIGNMENT, |tree| {
        assignment(&gh, &tree.path, &at, &red_base)
    })?;
    let given = gathered_in(&workspace, &issue)?;
    let readings = Readings::of_unit(cx.state_dir(), cx.unit());
    let issue_text = cx.observe(&workspace, BEGUN, |tree| {
        readings.begin(&Reference::of(&given, &arm)?)?;
        let path = tree.path.join(issue.relative_path());
        std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))
    })?;
    let ask = ask(&arm, &at, issue);
    let mut understood = 0;
    for reader in 1..=readers.get() {
        let span = tracing::info_span!(
            "reading",
            unit = cx.unit().0,
            attempt = cx.attempt(),
            issue = at.key(),
            reader,
            readers = readers.get()
        );
        let _entered = span.enter();
        let kept = one_reading(cx, &workspace, &ask, &issue_text, reader)?;
        cx.observe(&workspace, KEPT, |_| readings.keep(&kept))?;
        understood += u32::from(kept.result.is_ok());
    }
    Ok(Outcome::Finished {
        note: format!(
            "{understood} of {} left a reading of {} (#{}), kept with the reference in {}",
            fresh(readers),
            given.title,
            given.number,
            readings.folder().display()
        ),
    })
}

fn one_reading(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    ask: &Ask,
    issue_text: &str,
    reader: u32,
) -> Result<Kept, Stop> {
    let said = cx.session(workspace, ask)?;
    let changed = cx.observe(workspace, CHANGED, |tree| {
        tree::changed(&tree.path, &tree.head, issue_text)
    })?;
    if !changed.is_empty() {
        cx.observe(workspace, RESTORED, |tree| {
            tree::restore(&tree.path, &tree.head)
        })?;
        cx.gather(workspace, ASSIGNMENT, |_| {
            Ok::<_, String>(issue_text.to_owned())
        })?;
    }
    let kept = Kept {
        reader,
        attempt: cx.attempt(),
        session: said.session().map(|session| session.id().to_owned()),
        result: understood(&said, &changed),
        answer: answer(&said).map(str::to_owned),
    };
    tracing::info!(
        name: "reading.ended",
        unit = cx.unit().0,
        attempt = cx.attempt(),
        reader,
        said = said.name(),
        valid = kept.result.is_ok(),
        why = kept.result.as_ref().err(),
        "reading.ended"
    );
    Ok(kept)
}

fn ask(arm: &Arm, at: &IssueRef, issue: Gathered) -> Ask {
    Ask {
        prompt: prompt(arm, at),
        time_limit: READER_LIMIT,
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
        read_first: vec![issue],
        worker: Some(WorkerChoice::default().read_only()),
        continues: None,
        silent_after: None,
    }
}

fn prompt(arm: &Arm, at: &IssueRef) -> String {
    let task = fill(arm.wording.work, &[("issue", &at.key()), ("feedback", "")]);
    let told = fill(
        arm.wording.prompt,
        &[("rules", &arm.rules.text()), ("task", &task)],
    );
    fill(
        ASKS_FOR_A_READING,
        &[("told", told.trim()), ("format", ANSWER_FORMAT)],
    )
}

fn answer(said: &Said) -> Option<&str> {
    match said {
        Said::Done { report: text, .. }
        | Said::Cant { why: text, .. }
        | Said::Needs { question: text, .. }
        | Said::HandsBack { why: text, .. }
        | Said::Waits { report: text, .. } => Some(text),
        Said::Silent | Said::Lost { .. } => None,
    }
}

fn understood(said: &Said, changed: &[String]) -> Result<Reading, String> {
    if !changed.is_empty() {
        return Err(format!(
            "the reader changed the work tree, which a reading only reads: {}",
            changed.join(", ")
        ));
    }
    match said {
        Said::Done { report, .. } => Reading::from_answer(report),
        Said::Lost { how } => Err(format!("the session was lost: {how}")),
        Said::Silent => Err(String::from("the session ended without submitting")),
        other => Err(format!(
            "the session submitted {}, and only done hands in a reading",
            other.name()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_is_told_all_a_worker_is_and_can_run_and_change_nothing() -> anyhow::Result<()> {
        let arm = arm::named(None).map_err(anyhow::Error::msg)?;
        let at = IssueRef {
            repo: "o/r".into(),
            number: 42,
        };
        let issue: Gathered = serde_json::from_value(json!({"name": ASSIGNMENT, "bytes": 9}))?;
        let ask = ask(&arm, &at, issue.clone());
        let task = fill(arm.wording.work, &[("issue", &at.key()), ("feedback", "")]);
        for told in [arm.rules.text().as_str(), task.trim(), ANSWER_FORMAT] {
            assert!(ask.prompt.contains(told), "{told}\n\n{}", ask.prompt);
        }
        assert_eq!(ask.read_first, [issue]);
        assert_eq!(ask.worker, Some(WorkerChoice::default().read_only()));
        assert_eq!((ask.may_run.len(), ask.may_start.len()), (0, 0));
        assert_eq!(ask.continues, None, "Start each reader fresh");
        Ok(())
    }

    #[test]
    fn a_session_that_hands_in_no_reading_is_invalid_and_says_why() {
        for (said, why) in [
            (Said::Silent, "ended without submitting"),
            (
                Said::Lost {
                    how: "it ran out of time".into(),
                },
                "it ran out of time",
            ),
        ] {
            let refused = understood(&said, &[]).unwrap_err();
            assert!(refused.contains(why), "{refused}");
            assert_eq!(answer(&said), None);
        }
    }
}
