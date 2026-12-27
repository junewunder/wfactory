use jiff::Timestamp;
use jiff::tz::TimeZone;
use store::Store;
use tracker::{NewQuestion, NewUnit, On, QuestionOption, QuestionRef, Runs, Tracker, UnitId, Up};

use super::{Db, NO_SCOPES, TTL, add, at, at_8_percent, claim, land, loses_the_network, stick};
use crate::status::{LANDED_ON_THE_PAGE, Page, Shows, status, write_page};

const NOW: i64 = 9000;
const SCRIPT: &str = "<script>alert('a & b')</script> \"greets\"";
const SCRIPT_AS_TEXT: &str =
    "&lt;script&gt;alert(&#39;a &amp; b&#39;)&lt;/script&gt; &quot;greets&quot;";
const PICTURE: &str = "<img src=https://example.com/a.png>";
const TITLES: [&str; 8] = [
    "Which greeting does the page use?",
    "print the greeting",
    "parse the greeting",
    "test the greeting",
    "spell the greeting",
    "land the greeting",
    "translate the greeting",
    "sing the greeting",
];
const BEYOND_TITLES: [&str; 9] = [
    "Two greetings were found.",
    "Say hello",
    "Every page says hello.",
    "say-goodbye",
    "Every page says goodbye.",
    "The body of the greeting.",
    "the grammar is ambiguous",
    "unclassified",
    "read the grammar first",
];

fn option(key: &str, label: &str, changes: &str) -> QuestionOption {
    QuestionOption {
        key: key.to_owned(),
        label: label.to_owned(),
        changes: changes.to_owned(),
    }
}

fn claimed_by(store: &mut Store, lane: &str, title: &str) -> UnitId {
    let unit = add(store, title, &[], 8000);
    let claimed = Tracker::new(store)
        .claim(lane, TTL, at(8000))
        .unwrap()
        .unwrap();
    assert_eq!(claimed.unit.id, unit);
    unit
}

fn busy() -> (Db, Store) {
    let db = Db::new();
    let mut store = db.store();
    Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(2),
                ..Up::default()
            },
            at(0),
        )
        .unwrap();
    land(&mut store, "land the greeting", 100);
    let stuck = stick(&mut store, "spell the greeting", 200);
    Tracker::new(&mut store)
        .note(stuck, "read the grammar first", at(300))
        .unwrap();
    claimed_by(&mut store, "lane-1", "print the greeting");
    claimed_by(&mut store, "lane-2", "parse the greeting");
    Tracker::new(&mut store)
        .add_question(
            &NewQuestion {
                title: "Which greeting does the page use?",
                detail: "Two greetings were found.",
                name: Some("greeting"),
                options: &[
                    option("say-hello", "Say hello", "Every page says hello."),
                    option("say-goodbye", "Say goodbye", "Every page says goodbye."),
                ],
                default: Some("say-hello"),
                ..NewQuestion::default()
            },
            at(8100),
        )
        .unwrap();
    let asked = On::Question(QuestionRef::Name(String::from("greeting")));
    add(&mut store, "translate the greeting", &[asked], 8200);
    add(&mut store, "sing the greeting", &[On::Unit(stuck)], 8200);
    Tracker::new(&mut store)
        .add_unit(
            &NewUnit {
                title: "test the greeting",
                body: "The body of the greeting.",
                kind: "unit",
                ..NewUnit::default()
            },
            at(8300),
        )
        .unwrap();
    (db, store)
}

fn shown_since(store: &mut Store, shows: Shows, since: Timestamp) -> String {
    let os = test_services::Scripted::new();
    let shown = status(store, &os, at(NOW), Some(since), &NO_SCOPES, None).unwrap();
    Page::of("toy", &shown, store, shows, TimeZone::UTC)
        .unwrap()
        .html()
}

fn page(store: &mut Store, shows: Shows) -> String {
    shown_since(store, shows, at(NOW) - LANDED_ON_THE_PAGE)
}

#[test]
fn status_and_its_page_name_the_kinds_mine_does_not_limit() {
    let db = Db::new();
    let mut store = db.store();
    Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(2),
                kinds: Some(vec!["issues".into(), "custom".into()]),
                mine: Some(true),
                ..Up::default()
            },
            at(0),
        )
        .unwrap();
    let os = test_services::Scripted::new();
    let mut shown = status(&mut store, &os, at(NOW), None, &NO_SCOPES, None).unwrap();
    shown.outside_mine = vec!["custom".into()];
    let page = Page::of("toy", &shown, &mut store, Shows::Everything, TimeZone::UTC)
        .unwrap()
        .html();
    for text in [crate::output::Render::human(&shown), page] {
        assert!(
            text.contains("--mine does not limit lanes of kind custom"),
            "{text}"
        );
    }
}

fn section<'a>(html: &'a str, id: &str) -> &'a str {
    let start = html.find(&format!("<section id=\"{id}\">")).unwrap();
    let length = html[start..].find("</section>").unwrap();
    &html[start..start + length]
}

fn tags(html: &str) -> Vec<&str> {
    html.split('<')
        .skip(1)
        .map(|rest| rest.split_once('>').expect("every tag ends").0)
        .collect()
}

#[test]
fn the_page_holds_every_title_with_what_waits_for_the_owner_first() {
    let (_db, mut store) = busy();
    let html = page(&mut store, Shows::Everything);
    for title in TITLES {
        assert!(html.contains(title), "{title} is missing: {html}");
    }
    let order: Vec<usize> = ["waits", "lanes", "landed", "stuck", "queue"]
        .iter()
        .map(|id| html.find(&format!("<section id=\"{id}\">")).unwrap())
        .collect();
    assert!(order.is_sorted(), "{order:?}");
    for (id, holds) in [
        (
            "waits",
            &[
                "Which greeting does the page use?",
                "Two greetings were found.",
                "Say hello",
                "what the asker would pick",
                "Every page says hello.",
                "Say goodbye",
                "Every page says goodbye.",
                "translate the greeting",
                "1 unit is stuck",
            ][..],
        ),
        (
            "lanes",
            &[
                "lane-1",
                "print the greeting",
                "lane-2",
                "parse the greeting",
            ],
        ),
        (
            "landed",
            &["Landed in the last day: 1", "land the greeting", "abc123"],
        ),
        (
            "stuck",
            &[
                "spell the greeting",
                "the grammar is ambiguous",
                "read the grammar first",
                "sing the greeting",
            ],
        ),
        (
            "queue",
            &[
                "Ready to take: 1",
                "test the greeting",
                "Needs something first: 2",
                "translate the greeting",
                "sing the greeting",
            ],
        ),
    ] {
        let within = section(&html, id);
        for text in holds {
            assert!(within.contains(text), "{id} lacks {text:?}: {within}");
        }
    }
    assert!(
        html.contains("Made 2027-01-15 10:30 +00:00"),
        "the page says when it was made: {html}"
    );
}

#[test]
fn the_page_names_the_cause_of_each_unit_in_an_incident_and_leaves_out_an_unclassified_one() {
    let db = Db::new();
    let mut store = db.store();
    loses_the_network(&mut store, "fetch the parser", 9);
    loses_the_network(&mut store, "fetch the lexer", 9);
    stick(&mut store, "spell the greeting", 10);
    let os = test_services::Scripted::new();
    let shown = status(&mut store, &os, at(NOW), None, &NO_SCOPES, None).unwrap();
    let in_an_incident_once = shown
        .needs_the_owner
        .stuck
        .iter()
        .filter(|line| line.incident.is_some() && line.in_a_row == 1)
        .count();
    assert_eq!(in_an_incident_once, 2);
    let html = page(&mut store, Shows::Everything);
    let stuck = section(&html, "stuck");
    let cause_of = |title: &str| {
        let (_, after) = stuck.split_once(title).unwrap();
        let (unit, _) = after.split_once("</li>").unwrap();
        (unit.contains("Cause network"), unit.contains("Cause"))
    };
    assert_eq!(cause_of("fetch the parser"), (true, true), "{stuck}");
    assert_eq!(cause_of("fetch the lexer"), (true, true), "{stuck}");
    assert_eq!(cause_of("spell the greeting"), (false, false), "{stuck}");
    assert!(!stuck.contains("unclassified"), "{stuck}");
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains(", network: 2 units stuck since") && !text.contains("cause network"),
        "the incident's heading alone names the cause in the text: {text}"
    );
}

#[test]
fn a_lane_says_since_when_it_is_on_its_step() {
    let (_db, mut store) = busy();
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT id, attempt, 0, 'session', '{}', ?1 FROM unit WHERE holder = 'lane-2'",
            [at(NOW - 3900).as_millisecond()],
        )
        .unwrap();
    let html = page(&mut store, Shows::TitlesOnly);
    assert!(
        section(&html, "lanes").contains("Attempt 1, session since 09:25 (1 h 5 min)"),
        "{html}"
    );
}

#[test]
fn a_title_with_markup_in_it_appears_as_text_wherever_the_page_shows_it() {
    let db = Db::new();
    let mut store = db.store();
    land(&mut store, SCRIPT, 10);
    let stuck = stick(&mut store, SCRIPT, 20);
    add(&mut store, SCRIPT, &[], 30);
    claim(&mut store, 30);
    Tracker::new(&mut store)
        .add_question(
            &NewQuestion {
                title: SCRIPT,
                detail: SCRIPT,
                options: &[option("a", SCRIPT, SCRIPT), option("b", SCRIPT, SCRIPT)],
                ..NewQuestion::default()
            },
            at(40),
        )
        .unwrap();
    add(&mut store, SCRIPT, &[On::Unit(stuck)], 50);
    add(&mut store, SCRIPT, &[], 60);
    Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(1),
                ..Up::default()
            },
            at(70),
        )
        .unwrap();
    for shows in [Shows::Everything, Shows::TitlesOnly] {
        let html = page(&mut store, shows);
        assert!(
            !tags(&html).iter().any(|tag| tag.contains("script")),
            "{shows:?}: {html}"
        );
        for id in ["waits", "lanes", "landed", "stuck", "queue"] {
            assert!(
                section(&html, id).contains(SCRIPT_AS_TEXT),
                "{shows:?} {id}: {html}"
            );
        }
    }
}

#[test]
fn the_page_says_when_a_plan_no_lane_waits_for_is_tried_next() {
    let (db, mut store) = busy();
    let file = db._dir.path().join("usage.json");
    let limits = lane::RateLimits {
        five_hour: None,
        seven_day: Some(lane::Window {
            used_percent: 100,
            resets_at: at(NOW + 96 * 3600),
            refused: true,
        }),
    };
    lane::take_reading(lane::Plan::Claude, &file, &limits, at(NOW), at(NOW)).unwrap();
    let why = lane::read_usage(&file).pause(at(NOW), 8).unwrap().why;
    let os = test_services::Scripted::new();
    let mut shown = status(&mut store, &os, at(NOW), None, &NO_SCOPES, None).unwrap();
    shown.with_plans(
        at_8_percent(&[lane::Plan::Claude, lane::Plan::Codex]),
        Some(&file),
    );
    let next = (at(NOW) + lane::PLAN_TRY_EVERY).to_zoned_datetime(TimeZone::UTC);
    let next = crate::usage::next_try(&next.strftime("%H:%M").to_string());
    for (shows, says_why) in [(Shows::Everything, true), (Shows::TitlesOnly, false)] {
        let page = Page::of("toy", &shown, &mut store, shows, TimeZone::UTC).unwrap();
        let html = page.html();
        let lanes = section(&html, "lanes");
        assert!(lanes.contains("claude is paused until"), "{lanes}");
        assert!(lanes.contains(&next), "{lanes}");
        assert_eq!(lanes.contains(&why), says_why, "{lanes}");
        assert!(!lanes.contains("codex"), "{lanes}");
    }
}

#[test]
fn the_page_names_no_address_to_load_anything_from() {
    let (_db, mut store) = busy();
    add(&mut store, PICTURE, &[], 8400);
    let html = page(&mut store, Shows::Everything);
    assert!(html.contains("&lt;img src=https://example.com/a.png&gt;"));
    let (_, style) = html.split_once("<style>").unwrap();
    let (style, _) = style.split_once("</style>").unwrap();
    for loads in ["url(", "@import", "//"] {
        assert!(!style.contains(loads), "the style holds {loads}: {style}");
    }
    for tag in tags(&html) {
        let name = tag.split_whitespace().next().unwrap();
        assert!(
            ![
                "script", "link", "img", "iframe", "object", "embed", "base", "form"
            ]
            .contains(&name)
                && !tag.contains("src=")
                && !tag.contains("srcset")
                && !tag.contains("//"),
            "<{tag}> can load something: the page must need nothing but itself"
        );
        if let Some((_, to)) = tag.split_once("href=") {
            assert!(to.starts_with("\"#"), "<{tag}> leads out of the page");
        }
    }
    assert!(
        html.contains("content=\"default-src 'none'; style-src 'unsafe-inline'\""),
        "the browser is told to load nothing either"
    );
}

#[test]
fn titles_only_leaves_out_bodies_reports_and_reasons() {
    let (_db, mut store) = busy();
    let run = Runs::new(&mut store).open_run().unwrap().unwrap();
    Runs::new(&mut store)
        .leave_down(run.id, 2, "its worker died twice", || at(8500))
        .unwrap();
    let everything = page(&mut store, Shows::Everything);
    assert!(everything.contains("its worker died twice"), "{everything}");
    let titles = page(&mut store, Shows::TitlesOnly);
    for title in TITLES {
        assert!(titles.contains(title), "{title} is missing: {titles}");
    }
    for said in BEYOND_TITLES.into_iter().chain(["its worker died twice"]) {
        assert!(!titles.contains(said), "{said:?} is in the page: {titles}");
    }
}

#[test]
fn the_page_lists_what_landed_since_the_time_asked_for() {
    let (_db, mut store) = busy();
    let html = shown_since(&mut store, Shows::Everything, at(NOW - 600));
    let landed = section(&html, "landed");
    assert!(
        landed.contains("Landed since 10:20: 0") && !landed.contains("land the greeting"),
        "{landed}"
    );
}

#[test]
fn a_quiet_factory_says_so() {
    let db = Db::new();
    let mut store = db.store();
    let html = page(&mut store, Shows::Everything);
    for says in [
        "Nothing waits for you.",
        "No run is open",
        "Landed in the last day: 0",
        "Nothing is stuck.",
        "Nothing is queued.",
    ] {
        assert!(html.contains(says), "{says:?} is missing: {html}");
    }
}

#[test]
fn a_page_is_replaced_whole_and_keeps_who_may_read_it() {
    use std::os::unix::fs::PermissionsExt;

    let (_db, mut store) = busy();
    let os = test_services::Scripted::new();
    let shown = status(&mut store, &os, at(NOW), None, &NO_SCOPES, None).unwrap();
    let page = Page::of("toy", &shown, &mut store, Shows::Everything, TimeZone::UTC).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let to = folder.path().join("factory.html");
    std::fs::write(&to, "x".repeat(1 << 20)).unwrap();
    std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o604)).unwrap();
    let written = write_page(&page, &to).unwrap();
    assert_eq!(written.made_at, at(NOW));
    assert_eq!(std::fs::read_to_string(&to).unwrap(), page.html());
    let mode = std::fs::metadata(&to).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o604);
    assert_eq!(
        std::fs::read_dir(folder.path()).unwrap().count(),
        1,
        "nothing half-written stays beside the page"
    );
    let nowhere = folder.path().join("missing/factory.html");
    let refused = write_page(&page, &nowhere).unwrap_err().to_string();
    assert!(refused.contains("missing/factory.html"), "{refused}");
}

#[test]
fn a_lane_whose_job_waits_for_a_build_folder_shows_who_holds_it() {
    let (_db, mut store) = busy();
    let unit = Tracker::new(&mut store)
        .list(None)
        .unwrap()
        .into_iter()
        .find(|unit| unit.title == "print the greeting")
        .unwrap();
    let os = test_services::Scripted::new();
    let output = tempfile::tempdir().unwrap();
    let mut request = super::job_request("cargo test", "/tree", output.path());
    request.tag = Some(format!("t{}.a{}.e1.c0.r1", unit.id, unit.attempt));
    let mut jobs = jobs::Jobs::new(&mut store, &os);
    let job = jobs.launch(&request, "lane", at(8400)).unwrap();
    os.set(
        &job.name,
        os::Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
    );
    os.set_waits_for_folder(&job.name, Ok(super::held_by(None)));
    jobs.observe(job.id, at(8400)).unwrap();
    let shown = status(&mut store, &os, at(NOW), None, &NO_SCOPES, None).unwrap();
    let html = Page::of("toy", &shown, &mut store, Shows::Everything, TimeZone::UTC)
        .unwrap()
        .html();
    let lanes = section(&html, "lanes");
    assert!(
        lanes.contains("A job waits for a build folder")
            && lanes.contains(
                "process 9, outside any job wf started holds the build folder /tree/target/debug"
            ),
        "{lanes}"
    );
}
