use rusqlite::Connection;

use crate::{Error, UnitId};

pub(crate) const LANDED: &str = "result IS NOT NULL AND ((kind = 'push' AND json_extract(result, '$.push') = 'landed') OR kind = 'pull_request_landed')";

const UNANSWERED_PUSH: &str = "result IS NULL AND kind = 'push'";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandingStep {
    pub effect: i64,
    pub unit: UnitId,
    pub attempt: u32,
    pub commit: String,
    pub onto: Option<String>,
    pub pull_request: Option<u64>,
}

impl LandingStep {
    pub fn added_nothing(&self) -> bool {
        self.onto.as_ref() == Some(&self.commit)
    }
}

pub fn landings(conn: &Connection) -> Result<Vec<LandingStep>, Error> {
    steps_that(conn, LANDED)
}

pub fn unanswered_pushes(conn: &Connection) -> Result<Vec<LandingStep>, Error> {
    steps_that(conn, UNANSWERED_PUSH)
}

pub(crate) fn landed_something(unit: &str) -> String {
    let landed = format!("SELECT 1 FROM effect WHERE effect.unit = {unit} AND {LANDED}");
    format!(
        "EXISTS ({landed} AND json_extract(input, '$.commit') IS NOT json_extract(input, '$.onto'))
         OR (EXISTS ({landed})
             AND EXISTS (SELECT 1 FROM effect WHERE effect.unit = {unit} AND {UNANSWERED_PUSH}))"
    )
}

fn steps_that(conn: &Connection, are: &str) -> Result<Vec<LandingStep>, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT id, unit, attempt, json_extract(input, '$.commit') AS landed,
                    json_extract(input, '$.onto'), json_extract(input, '$.number')
             FROM effect WHERE {are} AND landed IS NOT NULL ORDER BY id"
        ))?
        .query_map([], |row| {
            Ok(LandingStep {
                effect: row.get(0)?,
                unit: UnitId(row.get(1)?),
                attempt: row.get(2)?,
                commit: row.get(3)?,
                onto: row.get(4)?,
                pull_request: row
                    .get::<_, Option<i64>>(5)?
                    .and_then(|number| u64::try_from(number).ok()),
            })
        })?
        .collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::LANDED;

    #[test]
    fn a_landing_is_told_by_the_step_that_records_a_merged_pull_request() {
        assert!(LANDED.contains(&format!("kind = '{}'", crate::PULL_REQUEST_LANDED_STEP)));
    }
}
