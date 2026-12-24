use std::sync::OnceLock;

const NOT_NAMED: &str = "unknown";

static OF_THIS_PROGRAM: OnceLock<Revision> = OnceLock::new();

#[must_use = "a program that does not name its revision records none in the stores it migrates"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Revision(&'static str);

impl Revision {
    #[doc(hidden)]
    pub const fn of_wf(commit: &'static str) -> Revision {
        Revision(commit)
    }

    pub fn names_this_program(self) {
        let _ = OF_THIS_PROGRAM.set(self);
    }
}

pub fn wfactory_rev() -> &'static str {
    OF_THIS_PROGRAM.get().map_or(NOT_NAMED, |named| named.0)
}
