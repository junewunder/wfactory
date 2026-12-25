use std::cell::Cell;

thread_local! {
    static SOME_LEFT_UNREAD: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn some_left_unread() {
    SOME_LEFT_UNREAD.set(true);
}

pub(crate) fn reads_everything<T>(look: impl FnOnce() -> T) -> (T, bool) {
    SOME_LEFT_UNREAD.set(false);
    let found = look();
    (found, !SOME_LEFT_UNREAD.replace(false))
}
