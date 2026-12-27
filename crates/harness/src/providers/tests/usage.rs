use lane::{Clock, Mode, Submitted};
use tracker::Runs;
use wf::{Outcome, json};

use super::support::{SessionPlan, captured, exited};
use super::{Factory, GATE, passes, wrote};
use crate::unit_usage::OBSERVED;

#[test]
fn leaving_usage_off_the_pull_request_keeps_the_local_figures() {
    let factory = Factory::new(&[], None);
    let harness = &factory.harness;
    let log = harness.state_dir.join("log.db");
    let (layer, guard) = logdb::open(&log, "fixture".into(), |error| panic!("{error}")).unwrap();
    factory.session(wrote()).session(passes());
    let (settled, _) = captured(|| {
        test_log::captured_by(layer, || {
            factory.with_setup(|setup| {
                setup
                    .passed_env
                    .insert(crate::unit_usage::SHOW_PR_USAGE.variable(), "false".into());
                lane::work(
                    setup,
                    &lane::Programs::new().with(crate::KIND, super::maintain),
                    Mode::Once,
                )
                .unwrap()
            })
        })
    });
    drop(guard);
    let body = factory.body();
    assert!(
        body.contains("read it all") && !body.contains("## Usage"),
        "{body}"
    );
    let figures = cost::unit_usage(&harness.state_dir, settled[0].unit).unwrap();
    assert_eq!(figures.total.sessions, 2);
}

#[test]
fn the_pull_request_includes_the_handed_back_sessions_usage_without_its_path_or_id() {
    let factory = Factory::new(&[], None);
    let harness = &factory.harness;
    let log = harness.state_dir.join("log.db");
    let (layer, guard) = logdb::open(&log, "fixture".into(), |error| panic!("{error}")).unwrap();
    factory.session(SessionPlan {
        output: Some(
            json!({"type": "result", "usage": {
                "input_tokens": 1000,
                "cache_creation_input_tokens": 20,
                "cache_read_input_tokens": 300,
                "output_tokens": 40
            }})
            .to_string(),
        ),
        ..SessionPlan::says(Submitted::HandsBack, "try again later")
    });
    let (first, _) = captured(|| test_log::captured_by(layer, || factory.work_in(Mode::Once)));
    drop(guard);
    assert!(
        matches!(first[0].ended, Ok(Outcome::HandedBack { .. })),
        "{first:?}"
    );
    Runs::new(&mut harness.store())
        .do_not_count(
            first[0].unit,
            first[0].attempt,
            "provider unavailable",
            harness.clock.now(),
        )
        .unwrap();
    let records = logdb::Reader::open(&log, None)
        .unwrap()
        .events(&logdb::Filter {
            name: Some("session.ended".into()),
            limit: 1,
            ..logdb::Filter::default()
        })
        .unwrap();
    let record = &records[0].fields;
    harness.check_does(GATE, |spec| {
        let greeting = std::fs::read_to_string(spec.dir.join(super::support::GREETING)).unwrap();
        vec![exited(if greeting == "hi" { 1 } else { 0 })]
    });
    factory
        .session(SessionPlan::done("hi"))
        .session(wrote())
        .session(passes())
        .work_until_it_opens();
    let body = factory.body();
    let (_, usage) = body.trim_end().split_once("read it all\n```\n\n").unwrap();
    for key in ["workspace", "session"] {
        let private = record[key].as_str().unwrap();
        assert!(
            !private.is_empty() && !usage.contains(private),
            "Keep {key} out of the usage section"
        );
    }
    assert_eq!(
        usage,
        "## Usage up to the opening of this pull request\n\n\
         - **Attempts** 1 counted, 1 not counted\n\
         - **Sessions** 4 total (2 implementation, 1 repair, 1 review)\n\
         - **Tokens** at least 1,020 in, at least 300 cached, at least 40 out\n\
         - **Sessions with unknown usage** 3"
    );
    let observed: i64 = harness.sql().query_row(
        "SELECT count(*) FROM effect WHERE kind = 'observe' AND json_extract(input, '$.name') = ?1",
        [OBSERVED], |row| row.get(0)
    ).unwrap();
    assert_eq!(
        observed, 1,
        "Journal the usage once before opening, so replay keeps the same figures"
    );
}
