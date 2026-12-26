use std::collections::BTreeSet;

use super::{About, Counts, Figures, Seen, SharedFigure};
use crate::facts::{Ended, Facts, StartedBy};

const SESSIONS: SharedFigure = SharedFigure {
    name: "sessions",
    says: "Sessions that began in the week.",
    about_the_person: "how many sessions ran here each week, yours and those of lanes",
    counts: Counts::Sessions,
};
const STARTED_BY: SharedFigure = SharedFigure {
    name: "sessions_by_starter",
    says: "Sessions by who started them. of is person, program or lane.",
    about_the_person: "how many of them you opened yourself",
    counts: Counts::Sessions,
};
const APPS: SharedFigure = SharedFigure {
    name: "sessions_by_app",
    says: "Sessions by the agent app they ran in. of is the app.",
    about_the_person: "which agent apps you use",
    counts: Counts::Sessions,
};
const MODELS: SharedFigure = SharedFigure {
    name: "sessions_by_model",
    says: "Sessions a model answered in, one row for each model. of is the model, without its date.",
    about_the_person: "which models you use",
    counts: Counts::Sessions,
};
const ENDED: SharedFigure = SharedFigure {
    name: "sessions_by_end",
    says: "Sessions by how they ended. of is after_an_answer, interrupted, on_a_provider_error or still_open.",
    about_the_person: "how often you interrupt a session or leave it open",
    counts: Counts::Sessions,
};
const CALLS: SharedFigure = SharedFigure {
    name: "calls",
    says: "Tool calls in a session, over the sessions where they are known.",
    about_the_person: "how long your sessions tend to be, in tool calls",
    counts: Counts::SpreadOverSessions,
};
const FAILED_CALLS: SharedFigure = SharedFigure {
    name: "failed_calls",
    says: "Tool calls that failed in a session, over the sessions where they are known.",
    about_the_person: "how many of those calls fail",
    counts: Counts::SpreadOverSessions,
};
const EDITS: SharedFigure = SharedFigure {
    name: "edits",
    says: "Edits in a session, over the sessions where they are known.",
    about_the_person: "how much your sessions edit",
    counts: Counts::SpreadOverSessions,
};
const CHECKS_RUN: SharedFigure = SharedFigure {
    name: "checks_run",
    says: "Runs of the repository's own checks in a session, over the sessions where they are known.",
    about_the_person: "how often your sessions check their work",
    counts: Counts::SpreadOverSessions,
};
const CHECKS_FAILED: SharedFigure = SharedFigure {
    name: "checks_failed",
    says: "Runs of the repository's own checks that failed in a session, over the sessions where they are known.",
    about_the_person: "how often those checks fail",
    counts: Counts::SpreadOverSessions,
};
const GUARDS_FIRED: SharedFigure = SharedFigure {
    name: "guards_fired",
    says: "Times a guard fired in a session, over the sessions in which it did. of is the guard.",
    about_the_person: "which guards stop your sessions, and how often",
    counts: Counts::SpreadOverSessions,
};
const GUIDES_GIVEN: SharedFigure = SharedFigure {
    name: "guides_given",
    says: "Times a guide was given in a session, over the sessions in which it was. of is the guide.",
    about_the_person: "which guides your sessions are given, and how often",
    counts: Counts::SpreadOverSessions,
};

pub(crate) const OWN: Figures = Figures {
    figures: &[
        SESSIONS,
        STARTED_BY,
        APPS,
        MODELS,
        ENDED,
        CALLS,
        FAILED_CALLS,
        EDITS,
        CHECKS_RUN,
        CHECKS_FAILED,
        GUARDS_FIRED,
        GUIDES_GIVEN,
    ],
    read: |here, seen| read(here.facts, seen),
};

const fn starter(by: StartedBy) -> &'static str {
    match by {
        StartedBy::Person => "person",
        StartedBy::Program => "program",
        StartedBy::Lane { .. } => "lane",
    }
}

const fn end(ended: Ended) -> &'static str {
    match ended {
        Ended::AfterAnAnswer => "after_an_answer",
        Ended::Interrupted => "interrupted",
        Ended::OnAProviderError => "on_a_provider_error",
        Ended::StillOpen => "still_open",
    }
}

pub(super) fn read(every: &[Facts], seen: &mut Seen<'_>) -> anyhow::Result<()> {
    for facts in every {
        let session = facts.session.as_str();
        seen.count(&SESSIONS, session, 1)?;
        if let Some(by) = facts.started_by {
            seen.count_of(&STARTED_BY, session, About::Word(starter(by)), 1)?;
        }
        seen.count_of(&APPS, session, About::App(facts.app.clone()), 1)?;
        let models: BTreeSet<&String> = facts.models.iter().flatten().collect();
        for model in models {
            seen.count_of(&MODELS, session, About::Model(model.clone()), 1)?;
        }
        if let Some(ended) = facts.ended {
            seen.count_of(&ENDED, session, About::Word(end(ended)), 1)?;
        }
        for (figure, known) in [
            (&CALLS, facts.calls),
            (&FAILED_CALLS, facts.failed_calls),
            (&EDITS, facts.edits),
            (&CHECKS_RUN, facts.checks.map(|checks| checks.run)),
            (&CHECKS_FAILED, facts.checks.map(|checks| checks.failed)),
        ] {
            if let Some(count) = known {
                seen.count(figure, session, count)?;
            }
        }
        for (guard, times) in facts.guards.iter().flatten() {
            seen.count_of(&GUARDS_FIRED, session, About::Guard(guard.clone()), *times)?;
        }
        for (guide, times) in facts.guides.iter().flatten() {
            seen.count_of(&GUIDES_GIVEN, session, About::Guide(guide.clone()), *times)?;
        }
    }
    Ok(())
}
