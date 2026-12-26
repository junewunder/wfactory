mod looked;
mod things;

use anyhow::Context;
use lane::{Gh, Stopwatch, ToolError};
use machines::pull_request_wait::{Event, State};
use machines::{Machine, step};
use serde::Serialize;
use wf::{Checkout, SignedDuration, Timestamp};

use crate::branch::pull_request_of_the_branch;
use crate::waiting::looked::{LOOK_AGAIN, Looked, Looks, Tried};

pub use crate::waiting::things::{Thing, What};

const SOMEONE_ELSE_LOOKS: SignedDuration = SignedDuration::from_secs(1);
const TRY_AGAIN_SOON: SignedDuration = SignedDuration::from_secs(5);
const FAILURES_BEFORE_ANY_LOOK: u32 = 2;
const FAILURES_IN_A_ROW: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wait {
    pub number: Option<u64>,
    pub after: i64,
    pub at_most: SignedDuration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    Woken,
    TimeOver,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Waited {
    pub ended: Ended,
    pub number: Option<u64>,
    pub url: Option<String>,
    pub title: Option<String>,
    pub things: Vec<Thing>,
    pub told_before: Vec<Thing>,
    pub awaited: Vec<String>,
    pub not_known: Vec<String>,
    pub left_out: Vec<String>,
    pub after: i64,
    pub next: Option<String>,
}

fn section(title: &str, lines: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut lines = lines.into_iter().peekable();
    let title = lines.peek().map(|_| title.to_owned());
    title.into_iter().chain(lines).collect()
}

impl Waited {
    fn new(ended: Ended, wait: &Wait, looked: Option<Looked>, unread: Option<String>) -> Waited {
        let Some(looked) = looked else {
            return Waited {
                ended,
                number: wait.number,
                url: None,
                title: None,
                things: Vec::new(),
                told_before: Vec::new(),
                awaited: Vec::new(),
                not_known: unread.into_iter().collect(),
                left_out: Vec::new(),
                after: wait.after,
                next: None,
            };
        };
        let remarks_left_out = (looked.remarks_left_out > 0).then(|| {
            format!(
                "Remarks by accounts this factory does not read, which wake no wait: {}",
                looked.remarks_left_out
            )
        });
        let (things, told_before) = looked
            .things
            .into_iter()
            .partition(|thing| thing.first_seen_in_look > wait.after);
        Waited {
            ended,
            number: Some(looked.number),
            url: Some(looked.url),
            title: looked.title,
            things,
            told_before,
            awaited: looked.awaited,
            not_known: looked.not_known.into_iter().chain(unread).collect(),
            left_out: looked
                .left_out
                .human()
                .into_iter()
                .chain(remarks_left_out)
                .collect(),
            after: looked.look.max(wait.after),
            next: None,
        }
    }

    pub fn is_merged(&self) -> bool {
        let mut things = self.things.iter().chain(&self.told_before);
        things.any(|thing| thing.what == What::Merged)
    }

    pub fn human(&self) -> String {
        let number = self.number.map_or_else(
            || String::from("the pull request of this branch"),
            |number| format!("#{number}"),
        );
        let title = self.title.as_ref().map(|title| format!(" ({title})"));
        let says = match (self.ended, self.things.len()) {
            (Ended::TimeOver, _) => String::from("the time is over and nothing new needs you"),
            (Ended::Woken, 0) => String::from("nothing is left to wait for"),
            (Ended::Woken, 1) => String::from("1 new thing"),
            (Ended::Woken, many) => format!("{many} new things"),
        };
        let url = self.url.as_ref().map(|url| format!(". {url}"));
        let mut lines = vec![format!(
            "{number}{}: {says}{}",
            title.unwrap_or_default(),
            url.unwrap_or_default()
        )];
        lines.extend(self.things.iter().map(Thing::human));
        let awaits_nothing =
            self.ended == Ended::TimeOver && self.awaited.is_empty() && self.not_known.is_empty();
        if awaits_nothing {
            lines.push(String::from(
                "Still awaited: nothing that this wait knows of",
            ));
        }
        lines.extend(section("Still awaited:", self.awaited.iter().cloned()));
        lines.extend(section(
            "Told before, and still so:",
            self.told_before.iter().map(Thing::human),
        ));
        lines.extend(section(
            "Not known:",
            self.not_known.iter().map(|what| format!("- {what}")),
        ));
        lines.extend(self.left_out.iter().cloned());
        lines.extend(
            self.next
                .as_ref()
                .map(|next| format!("Wait for the next thing with: {next}")),
        );
        lines.join("\n")
    }
}

fn limited_until(error: &anyhow::Error) -> Option<Timestamp> {
    let tool = match error.downcast_ref::<lane::Error>() {
        Some(lane::Error::Tool(tool)) => Some(tool),
        _ => error.downcast_ref::<ToolError>(),
    };
    match tool {
        Some(ToolError::RateLimited { until, .. }) => Some(*until),
        _ => None,
    }
}

fn spread(gh: &Gh) -> SignedDuration {
    let spread = u64::try_from(gh.backoff.spread.as_millis()).unwrap_or(u64::MAX);
    let own = u64::from(std::process::id()).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 16;
    let own = own.checked_rem(spread).unwrap_or(0);
    SignedDuration::from_millis(i64::try_from(own).unwrap_or(0))
}

struct Waiting<'a> {
    checkout: Checkout<'a>,
    wait: Wait,
    state: State,
    failures: u32,
    last: Option<Looked>,
}

impl Waiting<'_> {
    fn moved(&mut self, event: Event) -> anyhow::Result<()> {
        let to = step(self.state, event)?;
        tracing::info!(
            name: "pull_request_wait.moved",
            machine = State::NAME,
            number = self.wait.number,
            from = %self.state,
            event = %event,
            to = %to,
            "pull_request_wait.moved"
        );
        self.state = to;
        Ok(())
    }

    fn latest(&mut self) -> anyhow::Result<Tried> {
        let number = match self.wait.number {
            Some(number) => number,
            None => *self
                .wait
                .number
                .insert(pull_request_of_the_branch(&self.checkout)?),
        };
        Looks {
            gh: self.checkout.gh,
            root: self.checkout.root,
            state_dir: self.checkout.state_dir,
            number,
        }
        .latest()
    }

    fn wakes(&self, looked: &Looked) -> bool {
        let is_new = |thing: &Thing| thing.first_seen_in_look > self.wait.after;
        looked.is_merged() || looked.things.iter().any(is_new)
    }

    fn failed(&mut self, error: anyhow::Error) -> anyhow::Result<(SignedDuration, String)> {
        let now = self.checkout.gh.clock.now();
        if let Some(until) = limited_until(&error) {
            self.moved(Event::Refused)?;
            let left = until.duration_since(now).max(SignedDuration::ZERO);
            return Ok((
                left + spread(self.checkout.gh),
                format!("GitHub limits the calls of this machine until {until}"),
            ));
        }
        self.moved(Event::Failed)?;
        self.failures += 1;
        let (most, pause) = match self.last {
            None => (FAILURES_BEFORE_ANY_LOOK, TRY_AGAIN_SOON),
            Some(_) => (FAILURES_IN_A_ROW, LOOK_AGAIN),
        };
        if self.failures >= most {
            self.moved(Event::GiveUp)?;
            return Err(error)
                .with_context(|| format!("the wait ended, since {most} looks in a row failed"));
        }
        Ok((pause, format!("the last look failed: {error:#}")))
    }

    fn until_it_ends(mut self) -> anyhow::Result<Waited> {
        let clock = self.checkout.gh.clock.clone();
        let began = Stopwatch::start(&*clock);
        loop {
            let mut unread = None;
            let pause = match self.latest() {
                Ok(Tried::Looked(looked)) => {
                    self.moved(Event::Looked)?;
                    self.failures = 0;
                    if self.wakes(&looked) {
                        self.moved(Event::Wake)?;
                        return Ok(Waited::new(Ended::Woken, &self.wait, Some(*looked), None));
                    }
                    let pause = LOOK_AGAIN - clock.now().duration_since(looked.at);
                    self.last = Some(*looked);
                    pause
                }
                Ok(Tried::SomeoneElseLooks) => {
                    unread = Some(String::from("another wait still looks at it"));
                    SOMEONE_ELSE_LOOKS
                }
                Ok(Tried::ShowsTheHeadBeforeAPush) => {
                    unread = Some(String::from(
                        "GitHub still shows the commit from before the last push from here",
                    ));
                    TRY_AGAIN_SOON
                }
                Err(error) => {
                    let (pause, why) = self.failed(error)?;
                    unread = Some(why);
                    pause
                }
            };
            let left = self.wait.at_most - began.elapsed(&*clock);
            if left <= SignedDuration::ZERO {
                self.moved(Event::TimeRanOut)?;
                return Ok(Waited::new(Ended::TimeOver, &self.wait, self.last, unread));
            }
            clock.sleep(pause.min(left));
        }
    }
}

pub fn waited(checkout: &Checkout<'_>, wait: Wait) -> anyhow::Result<Waited> {
    let gh = checkout.gh.impatient();
    Waiting {
        checkout: Checkout {
            gh: &gh,
            ..*checkout
        },
        wait,
        state: State::INITIAL,
        failures: 0,
        last: None,
    }
    .until_it_ends()
}
