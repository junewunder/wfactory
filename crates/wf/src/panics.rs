use std::any::Any;
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Once;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Panicked {
    pub at: String,
    pub words: String,
}

thread_local! {
    static PANICKED_AT: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn note_where_a_thread_panics() {
    static NOTED_FROM_NOW_ON: Once = Once::new();
    NOTED_FROM_NOW_ON.call_once(|| {
        let shows_it = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panicked| {
            let at = panicked.location().map(ToString::to_string);
            PANICKED_AT.with_borrow_mut(|noted| *noted = at);
            shows_it(panicked);
        }));
    });
}

pub fn caught<T>(run: impl FnOnce() -> T) -> Result<T, Panicked> {
    note_where_a_thread_panics();
    PANICKED_AT.take();
    catch_unwind(AssertUnwindSafe(run)).map_err(|panic| Panicked {
        at: PANICKED_AT
            .take()
            .unwrap_or_else(|| String::from("an unknown place")),
        words: words_of(&*panic).to_owned(),
    })
}

fn words_of(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("it gave no words")
}
