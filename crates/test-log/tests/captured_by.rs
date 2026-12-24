#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use tracing_subscriber::layer::{Context, Layer};

#[derive(Clone, Default)]
struct Names(Arc<Mutex<Vec<&'static str>>>);

impl<S: tracing::Subscriber> Layer<S> for Names {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        self.0.lock().unwrap().push(event.metadata().name());
    }
}

fn logs_the_line() {
    tracing::info!(name: "the.line", "the.line");
}

#[test]
fn a_line_another_thread_reached_first_with_no_subscriber_is_still_captured() {
    let names = Names::default();
    test_log::captured_by(names.clone(), || {
        std::thread::spawn(logs_the_line).join().unwrap();
        logs_the_line();
    });
    assert_eq!(*names.0.lock().unwrap(), ["the.line"]);
}
