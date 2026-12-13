use wf::{
    Ask, Check, Cx, Factory, MergeMethod, Merges, Outcome, PullRequest, RunCheck, Said,
    SignedDuration, Stop, Unit, Verdict,
};

fn ask(prompt: &str) -> Ask {
    Ask {
        prompt: prompt.to_owned(),
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
    }
}

fn gate() -> Vec<Check> {
    vec![Check::Run(RunCheck {
        name: String::from("tests"),
        command: vec![String::from("true")],
        time_limit: SignedDuration::from_mins(1),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    })]
}

fn lands_through_its_pull_request(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        return Ok(Outcome::HandedBack {
            why: String::from("the session did not finish"),
        });
    };
    match cx.check(&workspace, &candidate, &gate())? {
        Verdict::Pass(checked) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                title: unit.title.clone(),
                body: unit.body.clone(),
                merges: Merges::Factory,
                method: MergeMethod::Squash,
                fix: ask("Fix what the pull request needs."),
                gate: gate(),
                rounds: 3,
            },
        ),
        Verdict::Fail(findings) => Ok(Outcome::HandedBack {
            why: findings.output_tail,
        }),
        Verdict::NoVerdict { why, .. } => Ok(Outcome::Cant { why }),
    }
}

#[test]
fn a_factory_built_on_wf_alone_can_land_through_a_pull_request() {
    let _factory = Factory::new("facade").program("issue", lands_through_its_pull_request);
}
