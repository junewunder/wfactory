use lane::{Clock, Mode, Submitted};
use tracing_subscriber::layer::SubscriberExt;
use tracker::Runs;
use wf::{Outcome, json};

use super::support::{SessionPlan, captured, exited};
use super::{Factory, GATE, passes, wrote};
use crate::unit_usage::OBSERVED;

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
    let (first, _) = captured(|| {
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            factory.work_in(Mode::Once)
        })
    });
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
    let settled = factory
        .session(SessionPlan::done("hi"))
        .session(wrote())
        .session(passes())
        .work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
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
