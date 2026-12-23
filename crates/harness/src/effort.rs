use wf::{Effort, Factory};

pub const CLAUDE: &str = "WFACTORY_CLAUDE_EFFORT";
pub const CODEX: &str = "WFACTORY_CODEX_EFFORT";
pub const PINNED_FOR_CLAUDE: Effort = Effort::High;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Efforts {
    pub claude: Effort,
    pub codex: Option<Effort>,
}

impl Default for Efforts {
    fn default() -> Efforts {
        Efforts {
            claude: PINNED_FOR_CLAUDE,
            codex: None,
        }
    }
}

impl Efforts {
    pub fn from_env() -> Result<Efforts, String> {
        Efforts::read(|name| {
            std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
        })
    }

    pub fn read(var: impl Fn(&str) -> Option<String>) -> Result<Efforts, String> {
        let named = |name: &str| {
            var(name)
                .map(|value| {
                    value.parse::<Effort>().map_err(|unknown| {
                        format!("{name}: {unknown}, or unset it for this factory's own choice")
                    })
                })
                .transpose()
        };
        Ok(Efforts {
            claude: named(CLAUDE)?.unwrap_or(PINNED_FOR_CLAUDE),
            codex: named(CODEX)?,
        })
    }

    pub fn register(self, factory: Factory) -> Factory {
        let factory = factory.env(CLAUDE, self.claude.name());
        match self.codex {
            Some(effort) => factory.env(CODEX, effort.name()),
            None => factory,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_has_an_effort_even_when_none_is_set_and_a_misspelled_one_is_refused() {
        assert_eq!(Efforts::read(|_| None), Ok(Efforts::default()));
        let set = |name: &str| match name {
            CLAUDE => Some(String::from("medium")),
            CODEX => Some(String::from("xhigh")),
            _ => None,
        };
        assert_eq!(
            Efforts::read(set),
            Ok(Efforts {
                claude: Effort::Medium,
                codex: Some(Effort::Xhigh),
            })
        );
        for name in [CLAUDE, CODEX] {
            let refusal = Efforts::read(|asked| (asked == name).then(|| String::from("hihg")));
            assert!(
                refusal
                    .as_ref()
                    .is_err_and(|why| why.contains(name) && why.contains("xhigh")),
                "{refusal:?}"
            );
        }
    }
}
