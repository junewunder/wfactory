use std::path::{Path, PathBuf};

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");

pub struct MovedStore {
    state_dir: PathBuf,
    sql: rusqlite::Connection,
    understood: i64,
}

impl MovedStore {
    pub fn of(state_dir: &Path) -> MovedStore {
        let mut sql = rusqlite::Connection::open(state_dir.join("state.db")).unwrap();
        sql.busy_handler(Some(os::retry_while_busy)).unwrap();
        let understood = sql
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        MovedStore {
            state_dir: state_dir.to_path_buf(),
            sql,
            understood,
        }
    }

    pub fn moves(&self) {
        self.sql
            .pragma_update(None, "user_version", self.understood + 1)
            .unwrap();
    }

    pub fn has_a_build_that(&self, does: &str) {
        let build = self.state_dir.join("run/0b/tool-factory");
        os::write_program(build, format!("#!/bin/sh\n{does}\n")).unwrap();
    }

    fn shell_that_sets(&self, version: i64) -> String {
        format!(
            "python3 -c 'import sqlite3, sys; sqlite3.connect(sys.argv[1], timeout=30).execute(\"PRAGMA user_version = {version}\")' '{}' || exit 1",
            self.state_dir.join("state.db").display()
        )
    }

    pub fn has_a_newer_build(&self) {
        self.has_a_build_that(&format!(
            "case \"$*\" in\n*--start-only*)\n{opens}\n'{FACTORY}' \"$@\"\nstarted=$?\n{moved}\nexit $started;;\nesac\n{opens}\nexec '{FACTORY}' \"$@\"",
            opens = self.shell_that_sets(self.understood),
            moved = self.shell_that_sets(self.understood + 1),
        ));
    }
}

impl Drop for MovedStore {
    fn drop(&mut self) {
        let _ = self
            .sql
            .pragma_update(None, "user_version", self.understood);
    }
}
