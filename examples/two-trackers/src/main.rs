use std::path::PathBuf;
use std::process::ExitCode;

use two_trackers::{
    GH_VAR, GITHUB_LABEL, GRIND_KIND, ISSUE_KIND, ISSUES_LANE, LANE_SEARCH, QUEUE_LANE, REPO_VAR,
    WORK_VAR,
};
use wf::{
    Cx, Factory, Gh, IssueRef, Issues, LabelFilter, Outcome, Outside, Ran, Run, SignedDuration,
    Stop, Take, TakeFailed, TakeWait, Took, Unit, Workspace,
};

fn main() -> ExitCode {
    let repo = std::env::var(REPO_VAR).unwrap_or_else(|_| String::from("owner/repo"));
    let mut factory = Factory::new("two-trackers")
        .lane(QUEUE_LANE, |take| {
            take.queued(&LabelFilter::not([GITHUB_LABEL]))
        })
        .lane(ISSUES_LANE, move |take| take_an_issue(take, &repo))
        .program(GRIND_KIND, grind)
        .program(ISSUE_KIND, work_the_issue);
    for var in [REPO_VAR, GH_VAR, WORK_VAR] {
        if let Ok(value) = std::env::var(var) {
            factory = factory.env(var, &value);
        }
    }
    factory.main()
}

fn gh() -> Gh {
    Gh {
        program: std::env::var_os(GH_VAR).map_or_else(|| PathBuf::from("gh"), PathBuf::from),
        ..Gh::default()
    }
}

fn take_an_issue(take: &mut Take<'_>, repo: &str) -> Result<Took, TakeFailed> {
    let handed_back = take.queued(&LabelFilter::only([GITHUB_LABEL]))?;
    if let Took::Claimed(_) = handed_back {
        return Ok(handed_back);
    }
    let issues = Issues::new(&gh(), take.checkout(), repo);
    let mut open = issues
        .list(LANE_SEARCH)
        .map_err(|error| error.to_string())?;
    open.sort_by_key(|issue| issue.number);
    let listed = take.claim_first(open.iter().map(|issue| Outside {
        labels: vec![String::from(GITHUB_LABEL)],
        ..issues.outside(issue, ISSUE_KIND)
    }))?;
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
        Outcome::Finished {
            note: format!("ground {}", unit.title),
        }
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
    let mark = format!(
        "wf unit {} took this issue, at attempt {}",
        unit.id,
        cx.attempt()
    );
    let marked = cx.run(&workspace, issues.comment_step(at.number, &mark))?;
    if !marked.succeeded() {
        return Ok(told_nothing(&at, &marked));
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
    Ok(Outcome::Finished {
        note: format!("closed {}", at.key()),
    })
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
