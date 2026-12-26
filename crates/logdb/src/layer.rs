use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Map, Number, Value};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

use crate::clock::{monotonic, wall_micros};
use crate::hides::Hides;
use crate::writer::{self, Message};
use crate::{Error, schema};

pub struct Layer {
    sender: Sender<Message>,
    next_seq: AtomicU64,
    hides: Option<Hides>,
    is_open: Arc<AtomicBool>,
}

#[must_use = "dropping the guard flushes the log and stops its writer"]
pub struct Guard {
    sender: Sender<Message>,
    writer: Option<JoinHandle<()>>,
}

impl Guard {
    pub fn wait_for_the_writer(&self, limit: Duration) {
        let (sender, written_or_failed) = mpsc::channel();
        let _ = self.sender.send(Message::Reached(sender));
        let _ = written_or_failed.recv_timeout(limit);
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.sender.send(Message::Flush);
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

#[must_use = "dropping what is held loses every row logged so far"]
pub struct Held {
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    is_open: Arc<AtomicBool>,
}

pub fn hold() -> (Layer, Held) {
    let (sender, receiver) = mpsc::channel();
    let is_open = Arc::new(AtomicBool::new(false));
    let layer = Layer {
        sender: sender.clone(),
        next_seq: AtomicU64::new(1),
        hides: None,
        is_open: Arc::clone(&is_open),
    };
    let held = Held {
        sender,
        receiver,
        is_open,
    };
    (layer, held)
}

impl Held {
    pub fn open(
        self,
        path: &Path,
        invocation: String,
        on_failure: impl Fn(Error) + Send + 'static,
    ) -> Result<Guard, Error> {
        let Held {
            sender,
            receiver,
            is_open,
        } = self;
        let conn = schema::open(path)?;
        is_open.store(true, Ordering::Release);
        let writer = std::thread::Builder::new()
            .name(String::from("logdb"))
            .spawn(move || writer::run(conn, &invocation, &receiver, on_failure))
            .map_err(Error::Spawn)?;
        Ok(Guard {
            sender,
            writer: Some(writer),
        })
    }
}

pub fn open(
    path: &Path,
    invocation: String,
    on_failure: impl Fn(Error) + Send + 'static,
) -> Result<(Layer, Guard), Error> {
    let (layer, held) = hold();
    let guard = held.open(path, invocation, on_failure)?;
    Ok((layer, guard))
}

struct Seq(u64);

struct Timing {
    busy: Duration,
    idle: Duration,
    last: Instant,
}

fn nanos(duration: Duration) -> i64 {
    i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX)
}

struct Fields<'a>(&'a mut Map<String, Value>);

impl Fields<'_> {
    fn put(&mut self, field: &Field, value: Value) {
        self.0.insert(field.name().to_owned(), value);
    }
}

impl Visit for Fields<'_> {
    fn record_f64(&mut self, field: &Field, value: f64) {
        let value =
            Number::from_f64(value).map_or_else(|| Value::String(value.to_string()), Value::Number);
        self.put(field, value);
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.put(field, Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.put(field, Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.put(field, Value::Bool(value));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.put(field, Value::String(value.to_owned()));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.put(field, Value::String(value.to_string()));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.put(field, Value::String(format!("{value:?}")));
    }
}

impl Layer {
    pub fn hiding(self, hides: Hides) -> Layer {
        Layer {
            hides: Some(hides),
            ..self
        }
    }

    fn send(&self, message: Message) {
        let _ = self.sender.send(message);
    }
}

fn seq_of<S>(ctx: &Context<'_, S>, id: &Id) -> Option<u64>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    ctx.span(id)?.extensions().get::<Seq>().map(|seq| seq.0)
}

impl<S> tracing_subscriber::Layer<S> for Layer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else {
            return;
        };
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let parent = span
            .parent()
            .and_then(|parent| parent.extensions().get::<Seq>().map(|seq| seq.0));
        let mut fields = Map::new();
        attrs.record(&mut Fields(&mut fields));
        let mut extensions = span.extensions_mut();
        extensions.insert(Seq(seq));
        extensions.insert(Timing {
            busy: Duration::ZERO,
            idle: Duration::ZERO,
            last: monotonic(),
        });
        drop(extensions);
        let metadata = attrs.metadata();
        self.send(Message::SpanOpened {
            seq,
            parent,
            name: metadata.name(),
            target: metadata.target(),
            fields,
            at: wall_micros(),
        });
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(seq) = seq_of(&ctx, id) else {
            return;
        };
        let mut fields = Map::new();
        values.record(&mut Fields(&mut fields));
        self.send(Message::SpanRecorded { seq, fields });
    }

    fn on_enter(&self, id: &Id, ctx: Context<'_, S>) {
        if let Some(span) = ctx.span(id)
            && let Some(timing) = span.extensions_mut().get_mut::<Timing>()
        {
            let now = monotonic();
            timing.idle += now.saturating_duration_since(timing.last);
            timing.last = now;
        }
    }

    fn on_exit(&self, id: &Id, ctx: Context<'_, S>) {
        if let Some(span) = ctx.span(id)
            && let Some(timing) = span.extensions_mut().get_mut::<Timing>()
        {
            let now = monotonic();
            timing.busy += now.saturating_duration_since(timing.last);
            timing.last = now;
        }
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else {
            return;
        };
        let extensions = span.extensions();
        let Some(Seq(seq)) = extensions.get::<Seq>() else {
            return;
        };
        let (busy, idle) = match extensions.get::<Timing>() {
            Some(timing) => (
                timing.busy,
                timing.idle + monotonic().saturating_duration_since(timing.last),
            ),
            None => (Duration::ZERO, Duration::ZERO),
        };
        self.send(Message::SpanClosed {
            seq: *seq,
            at: wall_micros(),
            busy_ns: nanos(busy),
            idle_ns: nanos(idle),
        });
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let metadata = event.metadata();
        let mut fields = Map::new();
        event.record(&mut Fields(&mut fields));
        let to_hide_once_open = if self.is_open.load(Ordering::Acquire) {
            if let Some(hides) = self.hides {
                hides.hide_in(&mut fields);
            }
            None
        } else {
            self.hides
        };
        let name = match fields.shift_remove("message") {
            Some(Value::String(message)) => message,
            Some(other) => other.to_string(),
            None => metadata.name().to_owned(),
        };
        let span = ctx
            .event_span(event)
            .and_then(|span| span.extensions().get::<Seq>().map(|seq| seq.0));
        self.send(Message::Event {
            at: wall_micros(),
            level: metadata.level().as_str(),
            target: metadata.target(),
            name,
            span,
            fields,
            to_hide_once_open,
        });
    }
}
