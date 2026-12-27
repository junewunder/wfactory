use cost::Figures;
use wf::{Cx, Stop, Workspace};

pub const SHOW_PR_USAGE: wf::Personal<bool> = wf::Personal {
    name: "show_pr_usage",
    default: true,
    help: "Show the unit's attempts, sessions and tokens in its pull request.",
};

pub const OBSERVED: &str = "unit_usage";

pub fn observe(cx: &mut Cx<'_>, workspace: &Workspace) -> Result<Option<Figures>, Stop> {
    let unit = cx.unit();
    let state_dir = cx.state_dir();
    match cx.observe(workspace, OBSERVED, |_| cost::unit_usage(state_dir, unit)) {
        Ok(figures) => Ok(Some(figures)),
        Err(Stop::ObserveFailed { .. }) => Ok(None),
        Err(stop) => Err(stop),
    }
}

pub fn below(mut body: String, usage: Option<Figures>) -> String {
    let Some(figures) = usage.filter(|figures| figures.total.sessions > 0) else {
        return body;
    };
    let total = figures.total;
    body.push_str(&format!(
        "\n\n## Usage up to the opening of this pull request\n\n\
         - **Attempts** {} counted, {} not counted\n\
         - **Sessions** {} total ({} implementation, {} repair, {} review)\n\
         - **Tokens** {} in, {} cached, {} out\n\
         - **Sessions with unknown usage** {}",
        figures.attempts_counted,
        figures.attempts_not_counted,
        total.sessions,
        figures.implementation.sessions,
        figures.repair.sessions,
        figures.review.sessions,
        total.in_words(total.input_tokens),
        total.in_words(total.cached_input_tokens),
        total.in_words(total.output_tokens),
        total.usage_unknown,
    ));
    body
}
