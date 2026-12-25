#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod apart;
mod plans;
mod session;
mod step;
mod watch;
mod world;

pub use lane::{Finding, Submitted};
pub use machines::unit::State as UnitState;
pub use plans::Answer;
pub use session::Session;
pub use test_github::FakeGh;
pub use tracker::{NewUnit, UnitId};
pub use world::World;

pub fn rehearse(factory: impl FnOnce() -> wf::Factory, play: impl FnOnce(&mut World)) {
    rehearse_with(&[], factory, play);
}

pub fn rehearse_with(
    env: &[(&str, &str)],
    factory: impl FnOnce() -> wf::Factory,
    play: impl FnOnce(&mut World),
) {
    apart::apart(env, |folder| play(&mut World::new(folder, factory())));
}
