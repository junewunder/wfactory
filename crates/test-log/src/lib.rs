use std::sync::Once;

use tracing::Dispatch;
use tracing_subscriber::layer::{Layer, SubscriberExt};
use tracing_subscriber::registry::Registry;

#[expect(
    clippy::disallowed_methods,
    reason = "this is the helper the lint sends every test to"
)]
pub fn captured_by<T>(layer: impl Layer<Registry> + Send + Sync, work: impl FnOnce() -> T) -> T {
    keep_every_line();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), work)
}

pub struct Capture(Dispatch);

pub fn this_threads_capture() -> Capture {
    Capture(tracing::dispatcher::get_default(Dispatch::clone))
}

impl Capture {
    #[expect(
        clippy::disallowed_methods,
        reason = "this is the helper the lint sends every test to"
    )]
    pub fn takes<T>(&self, work_on_another_thread: impl FnOnce() -> T) -> T {
        keep_every_line();
        tracing::dispatcher::with_default(&self.0, work_on_another_thread)
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "this is the helper the lint sends every test to"
)]
pub fn keep_every_line() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let set = tracing::subscriber::set_global_default(tracing_subscriber::registry());
        assert!(
            set.is_ok(),
            "this process already has a global log subscriber, which may filter out lines a test reads: leave setting it to test_log::keep_every_line()"
        );
    });
}
