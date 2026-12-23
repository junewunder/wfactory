mod assignment;
mod decisions;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no program reports a defect yet")
)]
mod defect;
pub mod news;
pub mod plan;
pub mod readiness;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no program asks for a reading or grades one yet")
)]
mod reading;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no program files the pieces of a split yet")
)]
mod split;
mod voice;

pub use assignment::{
    ASSOCIATION_QUERY, Assignment, LinkedIssue, PARENT_FIELDS, ParentAnswer, RAW_FIELDS,
};
pub use voice::marked;
#[cfg(test)]
pub use voice::marked_by;

#[cfg(test)]
pub mod tests;
