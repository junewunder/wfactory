use std::path::PathBuf;

use wf::{
    Ask, Check, Cx, Factory, Gh, IssueRef, Issues, LabelFilter, MustRunTests, Outcome, Outside,
    Ran, Run, RunCheck, Said, SignedDuration, Stop, Take, TakeFailed, TakeWait, Took, Unit,
    Verdict, Workspace,
};

pub const QUEUE_LANE: &str = "grind";
pub const ISSUES_LANE: &str = "issues";
pub const GRIND_KIND: &str = "grind";
pub const ISSUE_KIND: &str = "issue";
pub const CHANGE_KIND: &str = "change";
pub const CHANGE_CHECK: &str = "tests";
const CHANGE_TRIES: u32 = 3;
pub const GITHUB_LABEL: &str = "github";
pub const LANE_SEARCH: &str = "label:lane";
pub const REPO_VAR: &str = "TWO_TRACKERS_REPO";
pub const POLL_MS_VAR: &str = "TWO_TRACKERS_POLL_MS";
pub const GH_VAR: &str = "TWO_TRACKERS_GH";
pub const WORK_VAR: &str = "TWO_TRACKERS_WORK";

pub fn factory(program: &str) -> Factory {
    let repo = std::env::var(REPO_VAR).unwrap_or_else(|_| String::from("owner/repo"));
    let mut factory = Factory::new("two-trackers")
        .built_from("examples/two-trackers/Cargo.toml", program)
        .gh(gh())
        .needs_github_sign_in()
        .lane(QUEUE_LANE, |take| {
            take.queued(&LabelFilter::not([GITHUB_LABEL]))
        })
        .lane(ISSUES_LANE, move |take| take_an_issue(take, &repo))
        .program(GRIND_KIND, grind)
        .program(ISSUE_KIND, work_the_issue)
        .program(CHANGE_KIND, change);
    if let Ok(Ok(ms)) = std::env::var(POLL_MS_VAR).map(|ms| ms.parse()) {
        factory = factory.looks_at_jobs_every(SignedDuration::from_millis(ms));
    }
    for var in [REPO_VAR, GH_VAR, WORK_VAR, POLL_MS_VAR] {
        if let Ok(value) = std::env::var(var) {
            factory = factory.env(var, &value);
        }
    }
    factory
}

fn gh() -> Gh {
    Gh {
        program: std::env::var_os(GH_VAR).map_or_else(|| PathBuf::from("gh"), PathBuf::from),
        ..Gh::on(wf::SystemClock)
    }
}

fn take_an_issue(take: &mut Take<'_>, repo: &str) -> Result<Took, TakeFailed> {
    let handed_back = take.queued(&LabelFilter::only([GITHUB_LABEL]))?;
    if let Took::Claimed(_) = handed_back {
        return Ok(handed_back);
    }
    let issues = Issues::new(&gh(), take.checkout(), repo);
    let mut open = issues.list(LANE_SEARCH)?;
    open.sort_by_key(|issue| issue.number);
    let listed = issues.take_first(
        take,
        open.iter().map(|issue| Outside {
            labels: vec![String::from(GITHUB_LABEL)],
            ..issues.outside(issue, ISSUE_KIND)
        }),
    )?;
    Ok(match listed {
        Took::Nothing(TakeWait::Empty) => handed_back,
        listed => listed,
    })
}

fn the_work() -> Run {
    let command = std::env::var(WORK_VAR).unwrap_or_else(|_| String::from("true"));
    Run {
        name: String::from("work"),
        command: vec![command],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn grind(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let worked = cx.run(&workspace, the_work())?;
    Ok(if worked.succeeded() {
        Outcome::finished(format!("ground {}", unit.title))
    } else {
        Outcome::HandedBack {
            why: format!("the work ran {}", worked.how),
        }
    })
}

fn work_the_issue(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let at: IssueRef = unit.payload()?;
    let workspace = cx.workspace()?;
    let issues = Issues::new(&gh(), &workspace.path, &at.repo);
    if let Some(closed) = unless_still_open(cx, &workspace, &issues, &at)? {
        return Ok(closed);
    }
    let worked = cx.run(&workspace, the_work())?;
    if !worked.succeeded() {
        return Ok(Outcome::HandedBack {
            why: format!("the work on {} ran {}", at.key(), worked.how),
        });
    }
    if let Some(closed) = unless_still_open(cx, &workspace, &issues, &at)? {
        return Ok(closed);
    }
    let done = format!("wf unit {} finished this issue", unit.id);
    let closed = cx.run(&workspace, issues.close_step(at.number, &done))?;
    if !closed.succeeded() {
        return Ok(told_nothing(&at, &closed));
    }
    Ok(Outcome::finished(format!("closed {}", at.key())))
}

fn unless_still_open(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    issues: &Issues,
    at: &IssueRef,
) -> Result<Option<Outcome>, Stop> {
    let viewed = cx.run(workspace, issues.view_step(at.number))?;
    if !viewed.succeeded() {
        return Ok(Some(told_nothing(at, &viewed)));
    }
    let shown = std::fs::read_to_string(&viewed.output).unwrap_or_default();
    let issue = match wf::issue_in_output(&format!("issue view {}", at.number), &shown) {
        Ok(issue) => issue,
        Err(error) => {
            return Ok(Some(Outcome::HandedBack {
                why: error.to_string(),
            }));
        }
    };
    Ok((!issue.is_open()).then(|| Outcome::SetAside {
        note: format!("{} was closed while this unit worked it", at.key()),
    }))
}

fn told_nothing(at: &IssueRef, ran: &Ran) -> Outcome {
    Outcome::HandedBack {
        why: format!(
            "gh could not reach {} ({} ran {}): it is tried again on the next attempt",
            at.key(),
            ran.name,
            ran.how
        ),
    }
}

fn change(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gate = [Check::Run(tests())];
    let mut prompt = unit.body.clone();
    for _ in 0..CHANGE_TRIES {
        let candidate = match cx.session(&workspace, &asks(&prompt))? {
            Said::Done { candidate, .. } => candidate,
            Said::Cant { why, .. } => return Ok(Outcome::Cant { why }),
            Said::Needs { question, .. } => return Ok(Outcome::Needs { question }),
            Said::HandsBack { why, .. }
            | Said::Waits { report: why, .. }
            | Said::Lost { how: why } => return Ok(Outcome::HandedBack { why }),
            Said::Silent => {
                return Ok(Outcome::HandedBack {
                    why: String::from("the session ended without submitting"),
                });
            }
        };
        match cx.check(&workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => {
                return Ok(match cx.land(&workspace, checked, &gate)? {
                    Ok(landed) => Outcome::Landed(landed),
                    Err(refusal) => Outcome::HandedBack {
                        why: format!("{refusal:?}"),
                    },
                });
            }
            Verdict::Fail(findings) => prompt = format!("{}\n\n{findings}", unit.body),
            Verdict::NoVerdict { check, why } => {
                return Ok(Outcome::HandedBack {
                    why: format!("{check} gave no verdict: {why}"),
                });
            }
        }
    }
    Ok(Outcome::Cant {
        why: format!("{CHANGE_CHECK} still failed after {CHANGE_TRIES} sessions"),
    })
}

fn tests() -> RunCheck {
    RunCheck {
        name: String::from(CHANGE_CHECK),
        command: vec![String::from("./run-tests")],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}

fn asks(prompt: &str) -> Ask {
    Ask {
        prompt: prompt.to_owned(),
        time_limit: SignedDuration::from_mins(15),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: vec![tests()],
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    }
}
