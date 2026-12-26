use std::path::Path;

use clap::FromArgMatches;
use serde::Serialize;
use store::Store;

use super::Factory;
use crate::cli::FactoryCli;
use crate::commands::DATABASE_FILE;
use crate::output::Render;

#[derive(Debug, Serialize)]
pub(super) struct StandsIn {
    pub(super) says: String,
}

impl Render for StandsIn {
    fn human(&self) -> String {
        self.says.clone()
    }
}

impl Factory {
    pub(super) fn wfs_own_command_in(&self, words: &[String]) -> anyhow::Result<FactoryCli> {
        let matches = self.read_words(words)?;
        if self.is_its_own_command(&matches) {
            anyhow::bail!(
                "{} is the factory's own command, and wf cannot tell whether it only reads",
                lane::shell_join(words)
            );
        }
        Ok(FactoryCli::from_arg_matches(&matches)?)
    }

    pub(super) fn stands_in(&self, checkout: &Path, words: &[String]) -> anyhow::Result<StandsIn> {
        let said = lane::shell_join(words);
        let cli = self.wfs_own_command_in(words)?;
        if !cli.command.may_run_from_an_older_build() {
            anyhow::bail!("{said} runs only from a build of the checkout as it is");
        }
        let state_dir = crate::logging::state_dir(cli.global.state_dir.as_deref())?;
        let database = state_dir.join(DATABASE_FILE);
        if database.try_exists()? {
            Store::open_to_read(&database)?;
        }
        Ok(StandsIn {
            says: format!(
                "{}: the factory in {} does not compile, so this command runs from an older build, {}, built from wfactory commit {}",
                self.name,
                checkout.display(),
                os::executable()?.display(),
                store::wfactory_rev()
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Factory;

    fn answers(state_dir: &Path, words: &[&str]) -> Result<String, String> {
        let factory = Factory::new("f").command(clap::Command::new("landings"), |_, _| Ok(()));
        let state_dir = state_dir.to_str().unwrap();
        let words: Vec<String> = [&["--state-dir", state_dir], words]
            .concat()
            .into_iter()
            .map(String::from)
            .collect();
        factory
            .stands_in(Path::new("/checkout"), &words)
            .map(|stands_in| stands_in.says)
            .map_err(|refused| format!("{refused:#}"))
    }

    #[test]
    fn an_older_build_stands_in_for_down_and_what_only_reads_and_for_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        for words in [
            &["down"][..],
            &["down", "--now"],
            &["status", "--json"],
            &["news", "--wait", "30m"],
            &["job", "list"],
            &["log", "--limit", "3"],
            &["tracker", "show", "1"],
            &["tracker", "question", "list"],
            &["at", "list"],
            &["settings", "list"],
            &["schedule", "list"],
            &["update", "--check"],
        ] {
            let says = answers(&state_dir, words).unwrap();
            assert!(says.contains("/checkout does not compile"), "{says}");
            assert!(!says.contains('\n'), "{says}");
        }
        for words in [
            &["up"][..],
            &["up", "--dry-run"],
            &["at", "02:00", "--", "down"],
            &["at", "cancel", "1"],
            &["at", "run", "1"],
            &["settings", "clear"],
            &["schedule", "run", "x"],
            &["update"],
            &["job", "run", "--", "status"],
            &["tracker", "drop", "1"],
            &["tracker", "edit", "1", "--title", "x"],
            &["trees", "prepare"],
            &["remote-branches"],
            &["remote-branches", "--yes"],
            &["changes", "--after", "3"],
            &["unused"],
            &["landings"],
            &["no-such-command"],
            &["status", "--no-such-option"],
            &["--help"],
            &["--version"],
            &[],
        ] {
            assert!(answers(&state_dir, words).is_err(), "{words:?}");
        }
        assert!(!state_dir.exists(), "asking makes no state");
    }

    #[test]
    fn a_build_whose_schema_is_not_the_stores_does_not_stand_in() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join(crate::commands::DATABASE_FILE);
        drop(crate::commands::open_store(dir.path(), crate::now()).unwrap());
        assert!(answers(dir.path(), &["status"]).is_ok());
        for schema in [store::SCHEMA_VERSION - 1, store::SCHEMA_VERSION + 1] {
            let conn = rusqlite::Connection::open(&database).unwrap();
            conn.pragma_update(None, "user_version", schema).unwrap();
            drop(conn);
            assert!(answers(dir.path(), &["status"]).is_err(), "{schema}");
            let conn = rusqlite::Connection::open(&database).unwrap();
            let left: i64 = conn
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .unwrap();
            assert_eq!(left, schema, "asking moves no store");
        }
    }
}
