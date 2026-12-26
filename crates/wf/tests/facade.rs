use wf::{
    Answer, Ask, CandidateId, Check, Cx, Factory, JobId, MergeMethod, Merges, MustRunTests, On,
    Outcome, PullRequest, QuestionId, QuestionOption, Reply, RunCheck, Said, SignedDuration, Stop,
    Unit, Verdict,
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
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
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
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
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
                review: None,
                gate: gate(),
                after_review: Vec::new(),
                rounds: 3,
                base_moved: wf::BaseMoved::MergesAsChecked,
                conflict_rounds: wf::CONFLICT_ROUNDS,
                resolvers: Vec::new(),
                remarks_send_it_back: false,
            },
        ),
        Verdict::Fail(findings) => Ok(Outcome::HandedBack {
            why: findings.output_tail,
        }),
        Verdict::NoVerdict { why, .. } => Ok(Outcome::Cant { why }),
    }
}

fn chosen(answer: &Answer) -> Option<(QuestionId, &QuestionOption)> {
    match &answer.reply {
        Reply::Answered {
            option: Some(option),
            ..
        } => Some((answer.question, option)),
        Reply::Answered { option: None, .. }
        | Reply::Withdrawn { .. }
        | Reply::Defaulted { .. } => None,
    }
}

fn reads_its_answers(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let answers = cx.answers()?;
    let picked = answers.iter().filter_map(chosen).count();
    Ok(Outcome::finished(format!(
        "{picked} answers picked an option"
    )))
}

fn names_its_ids(candidate: CandidateId, job: JobId) -> (String, On) {
    (format!("candidate {}", candidate.0), On::Job(job))
}

#[test]
fn a_factory_built_on_wf_alone_can_land_through_a_pull_request() {
    let _factory = Factory::new("facade").program("issue", lands_through_its_pull_request);
}

#[test]
fn a_factory_built_on_wf_alone_can_name_what_cx_hands_it() {
    let _factory = Factory::new("facade").program("asks", reads_its_answers);
    let (said, _) = names_its_ids(CandidateId(1), JobId(2));
    assert_eq!(said, "candidate 1");
}
