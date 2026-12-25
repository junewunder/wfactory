use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use test_services::HttpRequest;
use tracker::{
    Cursor, Due, Messages, NewQuestion, QuestionId, QuestionOption, QuestionRef, Resolution,
    Tracker, UnitId,
};

use super::*;

const BUTTON_TOKEN: &str = "tk_buttons0123456789abcdef";

struct Kept {
    topic: String,
    id: String,
    answer: Value,
}

struct StandIn {
    server: HttpServer,
    kept: Arc<Mutex<Vec<Kept>>>,
}

fn answer_to(request: &HttpRequest, kept: &mut Vec<Kept>) -> (String, String) {
    let line = request.head.lines().next().unwrap();
    let path = line.split(' ').nth(1).unwrap();
    let is_signed_with = |token: &str| {
        let header = format!("Authorization: Bearer {token}\r\n");
        request.head.contains(&header)
    };
    let refused = || {
        let words = json!({"code": 40301, "http": 403, "error": "forbidden"});
        (String::from("403 Forbidden"), words.to_string())
    };
    if let Some(asked) = path.strip_prefix("/replies/json?poll=1&since=") {
        if !is_signed_with(TOKEN) {
            return refused();
        }
        let seen = match asked {
            "none" => kept.len(),
            after => kept
                .iter()
                .position(|kept| kept.id == after)
                .map_or(0, |seen| seen + 1),
        };
        let lines: String = kept[seen..]
            .iter()
            .filter(|kept| kept.topic == "replies")
            .map(|kept| format!("{}\n", kept.answer))
            .collect();
        return (String::from("200 OK"), lines);
    }
    let published = match path {
        "/" if is_signed_with(TOKEN) => serde_json::from_str(&request.body).unwrap(),
        "/replies" if is_signed_with(BUTTON_TOKEN) => {
            json!({"topic": "replies", "message": request.body})
        }
        _ => return refused(),
    };
    let id = format!("m{:011}", kept.len());
    let mut answer = published;
    answer["id"] = json!(id);
    answer["event"] = json!("message");
    let topic = answer["topic"].as_str().unwrap().to_owned();
    let body = answer.to_string();
    kept.push(Kept { topic, id, answer });
    (String::from("200 OK"), body)
}

impl StandIn {
    fn new() -> StandIn {
        let kept = Arc::new(Mutex::new(Vec::new()));
        let keeps = Arc::clone(&kept);
        let server = HttpServer::answering_with(move |request| {
            answer_to(request, &mut keeps.lock().unwrap())
        })
        .unwrap();
        StandIn { server, kept }
    }

    fn operator(&self) -> Operator {
        let operator = Operator::who_wrote(&format!(
            "server = \"{}\"\ntopic = \"maps\"\ntoken_file = \"token\"\nreply_topic = \"replies\"\nreply_token_file = \"button-token\"\n",
            self.server.address()
        ));
        std::fs::write(operator.dir.path().join("button-token"), BUTTON_TOKEN).unwrap();
        operator
    }

    fn sent_to_the_phone(&self) -> Vec<Value> {
        let kept = self.kept.lock().unwrap();
        kept.iter()
            .filter(|kept| kept.topic == "maps")
            .map(|kept| kept.answer.clone())
            .collect()
    }

    fn press(&self, button: &Value) {
        let address = self.server.address();
        let path = button["url"].as_str().unwrap().strip_prefix(address);
        let body = button["body"].as_str().unwrap();
        let signed: String = button["headers"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, value)| format!("{name}: {}\r\n", value.as_str().unwrap()))
            .collect();
        let mut phone = TcpStream::connect(address.strip_prefix("http://").unwrap()).unwrap();
        write!(
            phone,
            "{} {} HTTP/1.1\r\n{signed}Content-Length: {}\r\n\r\n{body}",
            button["method"].as_str().unwrap(),
            path.unwrap(),
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        phone.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }
}

struct Factory<'a> {
    _operator: &'a Operator,
    store: Store,
    sender: Sender,
    now: Timestamp,
    told: Cursor,
}

impl<'a> Factory<'a> {
    fn of(operator: &'a Operator) -> Factory<'a> {
        Factory {
            _operator: operator,
            store: open(&operator.dir.path().join("state.db")),
            sender: Sender::with(operator.file(), operator.curl()),
            now: Timestamp::from_second(1_800_000_000).unwrap(),
            told: Cursor::START,
        }
    }

    fn asks(&mut self, options: usize) -> (QuestionId, UnitId) {
        let options: Vec<QuestionOption> = (1..=options)
            .map(|number| QuestionOption {
                key: format!("way-{number}"),
                label: format!("Way {number}"),
                changes: String::from("the names"),
            })
            .collect();
        let mut tracker = Tracker::new(&mut self.store);
        let unit = tracker.add("Name the maps", "", "unit", self.now).unwrap();
        let question = NewQuestion {
            title: "Which names?",
            options: &options,
            blocks: &[unit],
            ..NewQuestion::default()
        };
        let question = tracker.add_question(&question, self.now).unwrap().id;
        self.now += tracker::SETTLED_AFTER + SignedDuration::from_secs(1);
        let mut news = tracker::news(self.store.sql().unwrap(), self.told, self.now, "").unwrap();
        self.told = news.cursor;
        news.items
            .retain(|item| item.kind == NewsKind::QuestionAsked);
        let mut messages = Messages::new(&mut self.store);
        messages.record(&news.items, news.cursor, self.now).unwrap();
        while let Some(next) = messages.send_next("toy", Due::All, self.now).unwrap() {
            let taken = self.sender.send(&next.message);
            assert_eq!(taken, Ok(()));
            messages.answered(next.id, &taken, self.now).unwrap();
        }
        (question, unit)
    }

    fn reads_replies(&mut self) -> usize {
        let after = tracker::replies_read_up_to(self.store.sql().unwrap()).unwrap();
        let replies = self.sender.replies(after.as_deref()).unwrap();
        tracker::take_replies(&mut self.store, &replies, self.now).unwrap();
        replies.texts.len()
    }

    fn chosen(&mut self, question: QuestionId) -> Option<String> {
        let (question, _) = Tracker::new(&mut self.store)
            .question(&QuestionRef::Id(question))
            .unwrap();
        match question.resolution {
            Some(Resolution::Answered { chosen, .. }) => chosen,
            _ => None,
        }
    }

    fn claims(&mut self) -> Option<UnitId> {
        Tracker::new(&mut self.store)
            .claim("lane-1", SignedDuration::from_hours(1), self.now)
            .unwrap()
            .ok()
            .map(|claim| claim.unit.id)
    }
}

fn open(path: &Path) -> Store {
    Store::open(path, uuid::Uuid::from_u128(1)).unwrap()
}

#[test]
fn pressing_a_button_answers_the_question_and_the_waiting_unit_can_be_claimed() {
    let stand_in = StandIn::new();
    let operator = stand_in.operator();
    let mut factory = Factory::of(&operator);
    let (question, unit) = factory.asks(2);
    assert_eq!((factory.reads_replies(), factory.claims()), (0, None));
    let phone = stand_in.sent_to_the_phone();
    let buttons = phone[0]["actions"].as_array().unwrap();
    assert_eq!(buttons.len(), 2, "{phone:?}");
    assert_eq!(buttons[1]["label"], "Way 2");
    assert!(!phone[0].to_string().contains(TOKEN), "{phone:?}");

    stand_in.press(&buttons[1]);
    assert_eq!(factory.reads_replies(), 1);
    assert_eq!(factory.chosen(question).as_deref(), Some("way-2"));
    assert_eq!(factory.claims(), Some(unit));

    stand_in.press(&buttons[0]);
    assert_eq!(
        factory.reads_replies(),
        1,
        "what was read is not read again"
    );
    assert_eq!(factory.chosen(question).as_deref(), Some("way-2"));
}

#[test]
fn a_button_pressed_while_the_factory_was_down_answers_once_it_runs_again() {
    let stand_in = StandIn::new();
    let operator = stand_in.operator();
    let mut factory = Factory::of(&operator);
    let (question, _) = factory.asks(2);
    drop(factory);
    stand_in.press(&stand_in.sent_to_the_phone()[0]["actions"][0]);
    let mut again = Factory::of(&operator);
    assert_eq!(again.reads_replies(), 1);
    assert_eq!(again.chosen(question).as_deref(), Some("way-1"));
}

#[test]
fn a_button_for_one_question_answers_no_other() {
    let stand_in = StandIn::new();
    let operator = stand_in.operator();
    let mut factory = Factory::of(&operator);
    let (first, _) = factory.asks(2);
    let (second, _) = factory.asks(2);
    let mut button = stand_in.sent_to_the_phone()[0]["actions"][0].clone();
    let body = button["body"].as_str().unwrap();
    let forged = body.replace(&format!(" {first} "), &format!(" {second} "));
    assert_ne!(body, forged);
    button["body"] = json!(forged);
    stand_in.press(&button);
    assert_eq!(factory.reads_replies(), 1);
    for question in [first, second] {
        assert_eq!(factory.chosen(question), None);
    }
}

#[test]
fn three_options_are_buttons_and_the_text_names_the_others_and_how_to_choose_them() {
    let stand_in = StandIn::new();
    let operator = stand_in.operator();
    let mut factory = Factory::of(&operator);
    factory.asks(3);
    factory.asks(5);
    let phone = stand_in.sent_to_the_phone();
    let text = |number: usize| phone[number]["message"].as_str().unwrap();
    for sent in &phone {
        assert_eq!(sent["actions"].as_array().unwrap().len(), 3, "{sent}");
    }
    assert!(!text(0).contains("tracker answer"), "{phone:?}");
    for named in ["- Way 4\n", "- Way 5\n", "tracker answer"] {
        assert!(text(1).contains(named), "{phone:?}");
    }
}

#[test]
fn without_a_reply_topic_no_topic_is_read_and_a_message_has_no_button() {
    let server = HttpServer::answering("200 OK", ACCEPTED).unwrap();
    let operator = Operator::of(&server);
    let mut factory = Factory::of(&operator);
    factory.asks(2);
    assert_eq!(factory.reads_replies(), 0);
    let heard = server.heard();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(!heard[0].body.contains("actions"), "{heard:?}");
}

#[test]
fn a_reply_topic_that_cannot_be_read_is_told_without_a_token() {
    for (status, body) in [
        (
            "403 Forbidden",
            format!("forbidden for {TOKEN} {BUTTON_TOKEN}"),
        ),
        ("200 OK", format!("<html>sign in, {BUTTON_TOKEN}</html>")),
        ("200 OK", String::from(r#"{"id":"a&b","event":"message"}"#)),
    ] {
        let server = HttpServer::answering(status, &body).unwrap();
        let mut stand_in = StandIn::new();
        stand_in.server = server;
        let operator = stand_in.operator();
        let why = Sender::with(operator.file(), operator.curl())
            .replies(None)
            .unwrap_err();
        assert!(why.contains(stand_in.server.address()), "{why}");
        assert!(why.contains("replies"), "{why}");
        assert!(!why.contains(TOKEN) && !why.contains(BUTTON_TOKEN), "{why}");
    }
}
