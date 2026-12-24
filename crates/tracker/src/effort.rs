use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub const ALL: [Effort; 5] = [
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::Xhigh,
        Effort::Max,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is no effort: use one of low, medium, high, xhigh or max")]
pub struct UnknownEffort(String);

impl std::str::FromStr for Effort {
    type Err = UnknownEffort;

    fn from_str(name: &str) -> Result<Effort, UnknownEffort> {
        Effort::ALL
            .into_iter()
            .find(|effort| effort.name() == name)
            .ok_or_else(|| UnknownEffort(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_effort_reads_back_from_its_name_and_a_refusal_lists_them_all() {
        let refusal = "hihg".parse::<Effort>().unwrap_err().to_string();
        for effort in Effort::ALL {
            assert_eq!(effort.name().parse(), Ok(effort));
            assert!(refusal.contains(effort.name()), "{refusal}");
        }
    }
}
