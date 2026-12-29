use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use jiff::SignedDuration;
use lane::{Clock, Stopwatch};
use os::Os;
use store::Store;
use tracker::{Cursor, Due, HandedOver, Message, MessageId, Messages, QuietHours, Replies, Tier};

pub type Sender = Arc<dyn Fn(&Message) -> Result<(), String> + Send + Sync>;

pub type ReadsQuietHours = Arc<dyn Fn() -> Option<QuietHours> + Send + Sync>;

pub type ReadsReplies = Arc<dyn Fn(Option<&str>) -> Result<Replies, String> + Send + Sync>;

pub const LOOKS_FOR_NEWS_EVERY: SignedDuration = SignedDuration::from_secs(10);
pub const READS_REPLIES_EVERY: SignedDuration = SignedDuration::from_secs(10);
pub const ANSWERS_WITHIN: SignedDuration = SignedDuration::from_secs(30);
pub const LAST_ONES_WITHIN: SignedDuration = SignedDuration::from_mins(1);
const WAITS_FOR_A_QUICK_ANSWER: Duration = Duration::from_millis(100);
const LOOKS_AT_THE_LAST_ONES_EVERY: SignedDuration = SignedDuration::from_secs(1);
const SENDS_AT_ONCE: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TheRun {
    GoesOn,
    IsEnding,
    ToldItsEnd,
}

struct OnItsWay {
    message: MessageId,
    span: tracing::Span,
    answers: Receiver<Result<(), String>>,
    since: Stopwatch,
    answer: Option<Result<(), String>>,
}

impl OnItsWay {
    fn listen(&mut self, clock: &dyn Clock) -> Option<&Result<(), String>> {
        if self.answer.is_none() {
            self.answer = answer_of("sender", &self.answers, &self.since, clock);
        }
        self.answer.as_ref()
    }
}

struct Reading {
    answers: Receiver<Result<Replies, String>>,
    since: Stopwatch,
}

struct LastRead {
    ended: Stopwatch,
    failures: u32,
}

impl LastRead {
    fn is_long_ago(&self, clock: &dyn Clock) -> bool {
        let pause = match self.failures {
            0 => READS_REPLIES_EVERY,
            failures => tracker::pause_after(failures),
        };
        self.ended.elapsed(clock) >= pause
    }
}

fn answer_of<T>(
    who: &str,
    answers: &Receiver<Result<T, String>>,
    since: &Stopwatch,
    clock: &dyn Clock,
) -> Option<Result<T, String>> {
    match answers.recv_timeout(WAITS_FOR_A_QUICK_ANSWER) {
        Ok(answer) => Some(answer),
        Err(RecvTimeoutError::Disconnected) => Some(Err(format!("the {who} panicked"))),
        Err(RecvTimeoutError::Timeout) => (since.elapsed(clock) >= ANSWERS_WITHIN).then(|| {
            Err(format!(
                "the {who} gave no answer within {ANSWERS_WITHIN:#}"
            ))
        }),
    }
}

pub struct Courier<'a> {
    store: Store,
    os: &'a dyn Os,
    clock: &'a dyn Clock,
    factory: &'a str,
    settings: crate::status::NewsSettings<'a>,
    sender: Sender,
    quiet_hours: Option<ReadsQuietHours>,
    reads_replies: Option<ReadsReplies>,
    the_run: TheRun,
    took_over: bool,
    cursor: Option<Cursor>,
    looked: Option<Stopwatch>,
    on_its_way: Option<OnItsWay>,
    reading: Option<Reading>,
    last_read: Option<LastRead>,
}

impl<'a> Courier<'a> {
    pub fn new(
        store: Store,
        (os, clock): (&'a dyn Os, &'a dyn Clock),
        factory: &'a str,
        settings: impl Into<crate::status::NewsSettings<'a>>,
        sender: Sender,
    ) -> Courier<'a> {
        Courier {
            store,
            os,
            clock,
            factory,
            settings: settings.into(),
            sender,
            quiet_hours: None,
            reads_replies: None,
            the_run: TheRun::GoesOn,
            took_over: false,
            cursor: None,
            looked: None,
            on_its_way: None,
            reading: None,
            last_read: None,
        }
    }

    pub fn quiet_in(mut self, quiet_hours: Option<ReadsQuietHours>) -> Courier<'a> {
        self.quiet_hours = quiet_hours;
        self
    }

    pub fn reading_replies_with(mut self, reads: Option<ReadsReplies>) -> Courier<'a> {
        self.reads_replies = reads;
        self
    }

    pub fn carry(&mut self) {
        self.try_to(|courier| {
            let due = courier
                .looked
                .is_none_or(|looked| looked.elapsed(courier.clock) >= LOOKS_FOR_NEWS_EVERY);
            if due {
                courier.look()?;
            }
            Ok(())
        });
        self.try_to(Courier::send);
        self.read_replies();
    }

    fn read_replies(&mut self) {
        let Some(reads) = self.reads_replies.clone() else {
            return;
        };
        let due = self
            .last_read
            .as_ref()
            .is_none_or(|last| last.is_long_ago(self.clock));
        if self.reading.is_none() && !due {
            return;
        }
        let Some(taken) = self.replies_heard(&reads) else {
            return;
        };
        self.reading = None;
        let failures = match taken {
            Ok(()) => 0,
            Err(why) => {
                tracing::warn!(name: "replies.failed", why = %format!("{why:#}"), "replies.failed: replies to messages were not read, and are read again later from the same place");
                let before = self.last_read.as_ref().map_or(0, |last| last.failures);
                before.saturating_add(1)
            }
        };
        self.last_read = Some(LastRead {
            ended: Stopwatch::start(self.clock),
            failures,
        });
    }

    fn replies_heard(&mut self, reads: &ReadsReplies) -> Option<anyhow::Result<()>> {
        let reading = match &self.reading {
            Some(reading) => reading,
            None => match self.start_reading(reads) {
                Ok(reading) => self.reading.insert(reading),
                Err(why) => return Some(Err(why)),
            },
        };
        let replies = answer_of(
            "reader of replies",
            &reading.answers,
            &reading.since,
            self.clock,
        )?;
        Some(replies.map_err(anyhow::Error::msg).and_then(|replies| {
            let now = self.clock.now();
            Ok(tracker::take_replies(&mut self.store, &replies, now)?)
        }))
    }

    fn start_reading(&self, reads: &ReadsReplies) -> anyhow::Result<Reading> {
        let after = tracker::replies_read_up_to(self.store.sql()?)?;
        let reads = Arc::clone(reads);
        let (answered, answers) = channel();
        std::thread::Builder::new()
            .name(String::from("replies"))
            .spawn(move || {
                let _ = answered.send(reads(after.as_deref()));
            })?;
        Ok(Reading {
            answers,
            since: Stopwatch::start(self.clock),
        })
    }

    pub fn carry_the_last_ones(&mut self) {
        self.the_run = TheRun::IsEnding;
        self.carry_until_all_are_taken();
        self.the_run = TheRun::GoesOn;
    }

    fn carry_until_all_are_taken(&mut self) {
        let watch = Stopwatch::start(self.clock);
        loop {
            let everything_is_news = watch.elapsed(self.clock) > tracker::SETTLED_AFTER;
            if everything_is_news {
                self.the_run = TheRun::ToldItsEnd;
            }
            self.looked = None;
            self.carry();
            let all_taken = Messages::new(&mut self.store).all_taken().unwrap_or(false);
            if everything_is_news && self.looked.is_some() && all_taken {
                return;
            }
            if watch.elapsed(self.clock) >= LAST_ONES_WITHIN {
                tracing::warn!(name: "messages.left", "messages.left: the keeper ends with messages for the operator that the sender did not take; the next run's keeper tries them again");
                return;
            }
            self.clock.sleep(LOOKS_AT_THE_LAST_ONES_EVERY);
        }
    }

    pub fn hear_the_one_on_its_way(&mut self) {
        let watch = Stopwatch::start(self.clock);
        while self.on_its_way.is_some() && watch.elapsed(self.clock) <= ANSWERS_WITHIN {
            self.hear();
            if self.on_its_way.is_some() {
                self.clock.sleep(LOOKS_AT_THE_LAST_ONES_EVERY);
            }
        }
    }

    fn try_to(&mut self, step: impl FnOnce(&mut Self) -> anyhow::Result<()>) {
        if let Err(why) = step(self) {
            warn_of(&why);
        }
    }

    fn look(&mut self) -> anyhow::Result<()> {
        let now = self.clock.now();
        let mut messages = Messages::new(&mut self.store);
        let after = match self.cursor {
            Some(cursor) => cursor,
            None => match messages.cursor()? {
                Some(cursor) => cursor,
                None => messages.first_cursor(now)?,
            },
        };
        super::settle_planned_or_warn(self.os, &mut self.store, now);
        let news = crate::status::read_news_for_wakes(&self.store, after, now, self.settings)?;
        let wakes: Vec<_> = news
            .items
            .into_iter()
            .filter(|tiered| tiered.tier == Tier::Wake)
            .map(|tiered| tiered.item)
            .collect();
        if !wakes.is_empty() {
            Messages::new(&mut self.store).record(&wakes, news.cursor, now)?;
        }
        self.cursor = Some(news.cursor);
        self.looked = Some(Stopwatch::start(self.clock));
        Ok(())
    }

    fn send(&mut self) -> anyhow::Result<()> {
        if !self.took_over {
            Messages::new(&mut self.store).take_over(self.clock.now())?;
            self.took_over = true;
        }
        let due = self.hold_or_gather()?;
        for _ in 0..SENDS_AT_ONCE {
            if !self.hear() {
                return Ok(());
            }
            let now = self.clock.now();
            let next = Messages::new(&mut self.store).send_next(self.factory, due, now)?;
            let Some(next) = next else {
                return Ok(());
            };
            self.hand_over(next);
        }
        self.hear();
        Ok(())
    }

    fn hold_or_gather(&mut self) -> anyhow::Result<Due> {
        let mut messages = Messages::new(&mut self.store);
        if messages.all_taken()? {
            return Ok(Due::All);
        }
        let now = self.clock.now();
        let quiet = self
            .quiet_hours
            .as_ref()
            .filter(|_| self.the_run != TheRun::ToldItsEnd)
            .and_then(|read| read())
            .filter(|quiet| quiet.are_on(now, &self.clock.zone()));
        if let Some(quiet) = quiet {
            messages.hold(&quiet, self.the_run == TheRun::IsEnding, now)?;
            return Ok(Due::AllButWhatWasHeld);
        }
        messages.gather_held(now)?;
        Ok(Due::All)
    }

    fn hand_over(&mut self, HandedOver { id, tries, message }: HandedOver) {
        let span = tracing::info_span!("message", id = id.0, kind = %message.kind, "try" = tries);
        let around_the_sender = span.clone();
        let (answered, answers) = channel();
        let sender = Arc::clone(&self.sender);
        let started = std::thread::Builder::new()
            .name(String::from("sender"))
            .spawn(move || {
                let answer = around_the_sender.in_scope(|| sender(&message));
                let _ = answered.send(answer);
            });
        self.on_its_way = Some(OnItsWay {
            message: id,
            span,
            answers,
            since: Stopwatch::start(self.clock),
            answer: started
                .err()
                .map(|why| Err(format!("the sender could not be started: {why}"))),
        });
    }

    fn hear(&mut self) -> bool {
        let Some(on_its_way) = &mut self.on_its_way else {
            return true;
        };
        let (message, span) = (on_its_way.message, on_its_way.span.clone());
        let Some(answer) = on_its_way.listen(self.clock) else {
            return false;
        };
        let now = self.clock.now();
        let _entered = span.enter();
        if let Err(why) = Messages::new(&mut self.store).answered(message, answer, now) {
            warn_of(&why.into());
            return false;
        }
        self.on_its_way = None;
        true
    }
}

fn warn_of(why: &anyhow::Error) {
    tracing::warn!(name: "messages.failed", why = %why, "messages.failed");
}

#[cfg(test)]
mod tests;
