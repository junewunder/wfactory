use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wf::anyhow::{self, Context};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches};
use wf::{Factory, Hand, SignedDuration, json};

const MICROS_IN_A_MILLI: i64 = 1000;

#[derive(Args)]
#[command(
    about = "Show how many bytes of rules, prompt, tool descriptions and first inputs each arm's sessions started with",
    after_help = "Sizes are bytes, not tokens. A session is one session step in the journal and belongs to the arm its unit and attempt were given. Reviews are left out: an arm gives them nothing.\n\nThe parts overlap. The rules are within the harness's prompt, and that is within the prompt handed to the worker unless wf continued a session with other words. What wf adds is the median prompt handed over less the median harness's prompt. It covers the list of first inputs, the footer on how to end, and what wf wrote for a repair. With an even number of sizes, the median is halfway between the middle two, rounded down.\n\nA session that lacks an event, or whose event gives no size, is counted under without and left out of the median and largest of that event's parts. A session someone opened and used to take a unit has no worker.selected or tools.offered.\n\nWith --json it prints one object with the field arms. Each has arm (null for sessions with no arm.given), sessions, parts, wf_adds and without. A part has part, sessions (those with a size), median and largest, both null when no session has a size."
)]
struct Carried {
    #[arg(
        long,
        value_name = "DURATION",
        value_parser = wf::parse_report_window,
        help = "Only sessions that started in the last DURATION, such as 2h or 7d"
    )]
    since: Option<SignedDuration>,
}

pub fn register(factory: Factory) -> Factory {
    factory.command(Carried::augment_args(Command::new("carried")), run)
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let Carried { since } = Carried::from_arg_matches(matches)?;
    let since_micros = wf::since_micros(hand.now(), since)?;
    let state_dir = hand.state_dir();
    let reader = logdb::Reader::open(
        &wf::log_path(state_dir),
        Some(&state_dir.join(wf::DATABASE_FILE)),
    )?;
    let mut by_arm: BTreeMap<Option<String>, Vec<Session>> = BTreeMap::new();
    for session in sessions(&reader, since_micros)? {
        let arm = session.given.as_ref().map(|given| given.arm.clone());
        by_arm.entry(arm).or_default().push(session);
    }
    let arms: Vec<ArmCarried> = by_arm
        .into_iter()
        .map(|(arm, sessions)| ArmCarried::of(arm, &sessions))
        .collect();
    let human = if arms.is_empty() {
        "no sessions".to_owned()
    } else {
        arms.iter()
            .map(ArmCarried::human)
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    hand.show(&human, &json!({ "arms": arms }))
}

#[derive(Debug, Clone, Deserialize)]
struct Given {
    arm: String,
    rules_bytes: u64,
    prompt_bytes: u64,
    first_inputs_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct Selected {
    prompt_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct Offered {
    effect: i64,
    tool_bytes: u64,
    instruction_bytes: u64,
}

#[derive(Debug)]
struct Session {
    given: Option<Given>,
    selected: Option<Selected>,
    offered: Option<Offered>,
}

#[derive(Debug, PartialEq, Eq, Hash, Deserialize)]
struct Attempt {
    unit: i64,
    attempt: i64,
}

struct Logged<T> {
    at_millis: i64,
    fields: T,
}

type ByAttempt<T> = HashMap<Attempt, Vec<Logged<T>>>;

fn sized<T: DeserializeOwned>(reader: &logdb::Reader, name: &str) -> anyhow::Result<ByAttempt<T>> {
    let mut found = ByAttempt::new();
    for row in reader.events(&logdb::Filter {
        name: Some(name.to_owned()),
        limit: u32::MAX,
        ..logdb::Filter::default()
    })? {
        if let Ok(attempt) = Attempt::deserialize(&row.fields)
            && let Ok(fields) = T::deserialize(&row.fields)
        {
            found.entry(attempt).or_default().push(Logged {
                at_millis: row.at_micros.div_euclid(MICROS_IN_A_MILLI),
                fields,
            });
        }
    }
    Ok(found)
}

fn sessions(reader: &logdb::Reader, since_micros: Option<i64>) -> anyhow::Result<Vec<Session>> {
    let given = sized::<Given>(reader, "arm.given")?;
    let selected = sized::<Selected>(reader, "worker.selected")?;
    let offered = sized::<Offered>(reader, "tools.offered")?;
    let journal = reader.query(
        "SELECT id, unit, attempt, started_at,
                (SELECT min(later.started_at) FROM state.effect later
                 WHERE later.unit = effect.unit AND later.attempt = effect.attempt
                   AND later.seq > effect.seq)
         FROM state.effect WHERE kind = 'session' ORDER BY id",
    )?;
    let mut sessions = Vec::new();
    for row in &journal.rows {
        let [effect, unit, attempt, started_at, next_step_at] = row.as_slice() else {
            anyhow::bail!(
                "the journal gave a session with {} columns, not 5",
                row.len()
            );
        };
        let integer = |value: &wf::Value| {
            value
                .as_i64()
                .context("a journal id or time is not an integer")
        };
        let effect = integer(effect)?;
        let started_at = integer(started_at)?;
        if since_micros.is_some_and(|since| started_at * MICROS_IN_A_MILLI < since) {
            continue;
        }
        let attempt = Attempt {
            unit: integer(unit)?,
            attempt: integer(attempt)?,
        };
        let ran = started_at..next_step_at.as_i64().unwrap_or(i64::MAX);
        sessions.push(Session {
            given: given.get(&attempt).and_then(|asks| {
                asks.iter()
                    .rfind(|ask| ask.at_millis <= started_at)
                    .or(asks.first())
                    .map(|ask| ask.fields.clone())
            }),
            selected: selected.get(&attempt).and_then(|starts| {
                starts
                    .iter()
                    .find(|start| ran.contains(&start.at_millis))
                    .map(|start| start.fields.clone())
            }),
            offered: offered.get(&attempt).and_then(|offers| {
                offers
                    .iter()
                    .find(|offer| offer.fields.effect == effect)
                    .map(|offer| offer.fields.clone())
            }),
        });
    }
    Ok(sessions)
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Part {
    Rules,
    HarnessPrompt,
    HandedPrompt,
    ToolDescriptions,
    Instructions,
    FirstInputs,
}

impl Part {
    const ALL: [Part; 6] = [
        Part::Rules,
        Part::HarnessPrompt,
        Part::HandedPrompt,
        Part::ToolDescriptions,
        Part::Instructions,
        Part::FirstInputs,
    ];

    fn in_words(self) -> &'static str {
        match self {
            Part::Rules => "rules",
            Part::HarnessPrompt => "the harness's whole prompt",
            Part::HandedPrompt => "prompt as handed to the worker",
            Part::ToolDescriptions => "tool descriptions",
            Part::Instructions => "instructions",
            Part::FirstInputs => "first inputs",
        }
    }

    fn bytes(self, session: &Session) -> Option<u64> {
        let Session {
            given,
            selected,
            offered,
        } = session;
        match self {
            Part::Rules => given.as_ref().map(|given| given.rules_bytes),
            Part::HarnessPrompt => given.as_ref().map(|given| given.prompt_bytes),
            Part::FirstInputs => given.as_ref().map(|given| given.first_inputs_bytes),
            Part::HandedPrompt => selected.as_ref().map(|selected| selected.prompt_bytes),
            Part::ToolDescriptions => offered.as_ref().map(|offered| offered.tool_bytes),
            Part::Instructions => offered.as_ref().map(|offered| offered.instruction_bytes),
        }
    }
}

#[derive(Debug, Serialize)]
struct Size {
    part: Part,
    sessions: usize,
    median: Option<u64>,
    largest: Option<u64>,
}

impl Size {
    fn of(part: Part, sessions: &[Session]) -> Size {
        let mut bytes: Vec<u64> = sessions
            .iter()
            .filter_map(|session| part.bytes(session))
            .collect();
        bytes.sort_unstable();
        Size {
            part,
            sessions: bytes.len(),
            median: median(&bytes),
            largest: bytes.last().copied(),
        }
    }
}

fn median(sorted: &[u64]) -> Option<u64> {
    let upper = sorted.get(sorted.len() / 2)?;
    let lower = sorted.get(sorted.len().checked_sub(1)? / 2)?;
    Some(lower.midpoint(*upper))
}

#[derive(Debug, Serialize)]
struct Without {
    #[serde(rename = "arm.given")]
    given: usize,
    #[serde(rename = "worker.selected")]
    selected: usize,
    #[serde(rename = "tools.offered")]
    offered: usize,
}

#[derive(Debug, Serialize)]
struct ArmCarried {
    arm: Option<String>,
    sessions: usize,
    parts: [Size; Part::ALL.len()],
    wf_adds: Option<i64>,
    without: Without,
}

impl ArmCarried {
    fn of(arm: Option<String>, sessions: &[Session]) -> ArmCarried {
        let median_of = |part| Size::of(part, sessions).median;
        let mut parts = Part::ALL.map(|part| Size::of(part, sessions));
        parts.sort_by_key(|size| Reverse((size.median, size.largest)));
        let lacking =
            |lacks: fn(&Session) -> bool| sessions.iter().filter(|session| lacks(session)).count();
        ArmCarried {
            arm,
            sessions: sessions.len(),
            parts,
            wf_adds: median_of(Part::HandedPrompt)
                .zip(median_of(Part::HarnessPrompt))
                .and_then(|(handed, given)| handed.checked_signed_diff(given)),
            without: Without {
                given: lacking(|session| session.given.is_none()),
                selected: lacking(|session| session.selected.is_none()),
                offered: lacking(|session| session.offered.is_none()),
            },
        }
    }

    fn human(&self) -> String {
        let bytes =
            |size: Option<u64>| size.map_or_else(|| "unknown".to_owned(), |it| it.to_string());
        let mut rows = vec![["MEDIAN", "LARGEST", "PART"].map(String::from)];
        rows.extend(self.parts.iter().map(|size| {
            [
                bytes(size.median),
                bytes(size.largest),
                size.part.in_words().to_owned(),
            ]
        }));
        let mut lines = vec![
            format!(
                "{}: {}",
                self.arm.as_deref().unwrap_or("no arm on record"),
                counted(self.sessions)
            ),
            wf::table(&rows),
            match self.wf_adds {
                Some(adds) => format!("wf adds {adds} bytes to the median prompt"),
                None => "what wf adds to the prompt is unknown".to_owned(),
            },
        ];
        let Without {
            given,
            selected,
            offered,
        } = self.without;
        lines.extend(
            [
                ("arm.given", given),
                ("worker.selected", selected),
                ("tools.offered", offered),
            ]
            .into_iter()
            .filter(|(_, without)| *without > 0)
            .map(|(event, without)| format!("{} without sizes from {event}", counted(without))),
        );
        lines.join("\n")
    }
}

fn counted(sessions: usize) -> String {
    match sessions {
        1 => "1 session".to_owned(),
        more => format!("{more} sessions"),
    }
}
