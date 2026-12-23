use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize, Serializer};

pub(crate) const DEFAULT_TEST_PATH: &str = "**/tests/**";

#[derive(Debug, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub(crate) struct TestPaths {
    patterns: Vec<String>,
    set: GlobSet,
}

impl TryFrom<Vec<String>> for TestPaths {
    type Error = globset::Error;

    fn try_from(patterns: Vec<String>) -> Result<TestPaths, globset::Error> {
        let mut set = GlobSetBuilder::new();
        for pattern in &patterns {
            set.add(GlobBuilder::new(pattern).literal_separator(true).build()?);
        }
        Ok(TestPaths {
            set: set.build()?,
            patterns,
        })
    }
}

impl Serialize for TestPaths {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.patterns.serialize(serializer)
    }
}

impl TestPaths {
    pub(crate) fn by_default() -> anyhow::Result<TestPaths> {
        Ok(TestPaths::try_from(vec![DEFAULT_TEST_PATH.to_owned()])?)
    }

    pub(crate) fn patterns(&self) -> &[String] {
        &self.patterns
    }

    pub(crate) fn matches(&self, path: &str) -> bool {
        self.set.is_match(path)
    }
}
