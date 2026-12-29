use std::fmt::Display;

use serde::{Deserialize, Serialize};

use crate::promised::JOB_PREFIX;

pub const MAX_NAME_LEN: usize = 200;
const DIGITS_OF_A_STORE: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct JobName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a job name: use 1 to 200 of a-z, 0-9 and -, starting with a letter or digit")]
pub struct BadName(pub String);

impl JobName {
    pub fn of_another_factory() -> JobName {
        JobName(String::from("another-factorys-job"))
    }

    pub fn new(name: impl Into<String>) -> Result<JobName, BadName> {
        let name = name.into();
        let allowed = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        let fits = !name.is_empty() && name.len() <= MAX_NAME_LEN;
        let first_ok = name.as_bytes().first().is_some_and(allowed);
        let rest_ok = name.bytes().all(|byte| allowed(&byte) || byte == b'-');
        if fits && first_ok && rest_ok {
            Ok(JobName(name))
        } else {
            Err(BadName(name))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_as_a_store_names_its_jobs(&self) -> bool {
        self.0
            .strip_prefix(JOB_PREFIX)
            .and_then(|rest| rest.split_once('-'))
            .is_some_and(|(store, id)| {
                store.len() == DIGITS_OF_A_STORE
                    && store.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && !id.is_empty()
                    && id.bytes().all(|byte| byte.is_ascii_digit())
            })
    }

    pub fn systemd_unit(&self) -> String {
        format!("{}.service", self.0)
    }
}

impl TryFrom<String> for JobName {
    type Error = BadName;

    fn try_from(name: String) -> Result<JobName, BadName> {
        JobName::new(name)
    }
}

impl From<JobName> for String {
    fn from(name: JobName) -> String {
        name.0
    }
}

impl Display for JobName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::JobName;

    #[test]
    fn a_name_is_lowercase_letters_digits_and_dashes() {
        for good in ["wf-0a1b2c3d-12", "a", "9-x"] {
            assert!(JobName::new(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "-leading-dash",
            "Upper",
            "under_score",
            "dot.service",
            "sp ace",
            "star*",
        ] {
            assert!(JobName::new(bad).is_err(), "{bad}");
        }
        assert!(JobName::new("x".repeat(201)).is_err());
        assert_eq!(
            JobName::new("Bad").unwrap_err().to_string(),
            "\"Bad\" is not a job name: use 1 to 200 of a-z, 0-9 and -, starting with a letter or digit"
        );
    }

    #[test]
    fn a_job_is_its_service_unit() {
        assert_eq!(JobName::new("wf-1").unwrap().systemd_unit(), "wf-1.service");
    }
}
