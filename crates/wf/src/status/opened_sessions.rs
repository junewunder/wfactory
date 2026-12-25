use std::path::Path;

use clap::ValueEnum;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use strum::{Display, EnumString};

use crate::commands::DATABASE_FILE;
use crate::hook::App;
use crate::install::Install;
use crate::logging::log_path;
use crate::opened::WAITS_FOR_THE_STORE;

const LOOKS_BACK: SignedDuration = SignedDuration::from_hours(7 * 24);
const SHORTEST_COUNTED: SignedDuration = SignedDuration::from_mins(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Display, EnumString, Serialize)]
#[strum(serialize_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    NoServerCame,
    ServerDied,
    StateNotOpened,
    AppWithoutTools,
}

impl Reason {
    fn in_words(self) -> &'static str {
        match self {
            Reason::NoServerCame => "no tool server came",
            Reason::ServerDied => "a tool server came and ended while the session went on",
            Reason::StateNotOpened => "no build here could open the state",
            Reason::AppWithoutTools => "their app is not told of the tool server",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WithoutTools {
    pub reason: Reason,
    pub app: String,
    pub sessions: u32,
    pub fix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenedSessions {
    pub since: Timestamp,
    pub opened: u32,
    pub without_tools: u32,
    pub reasons: Vec<WithoutTools>,
    pub seen_only_by_their_server: u32,
    pub tools_not_known: u32,
    pub guards_without_state: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fixes {
    build: Option<String>,
    codex_install: Option<String>,
}

impl Fixes {
    pub fn of(install: Option<&Install>, top: Option<&Path>) -> Fixes {
        Fixes {
            build: install.map(|install| install.build_words().join(" ")),
            codex_install: install
                .zip(top)
                .filter(|(install, top)| install.gives_codex_no_server(top))
                .map(|(install, _)| format!("{} mcp --install --app codex", install.name)),
        }
    }

    fn after_the_state_was_not_opened(&self) -> String {
        let build = self.build.as_ref().map_or_else(
            || String::from("build the factory there"),
            |build| format!("run `{build}` there"),
        );
        format!(
            "Bring this checkout to the newest commit of the default branch, {build} and start a new session"
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Group {
    app: String,
    how: String,
    only_by_its_server: bool,
    sessions: u32,
}

impl Group {
    fn read(row: &[serde_json::Value]) -> Option<Group> {
        let [app, how, only_by_its_server, sessions] = row else {
            return None;
        };
        Some(Group {
            app: app.as_str()?.to_owned(),
            how: how.as_str()?.to_owned(),
            only_by_its_server: only_by_its_server.as_i64()? == 1,
            sessions: u32::try_from(sessions.as_i64()?).ok()?,
        })
    }

    fn without_tools(&self, reason: Reason, fixes: &Fixes) -> Option<WithoutTools> {
        let app = App::value_variants()
            .iter()
            .find(|app| app.to_string() == self.app)?;
        let (reason, fix) = match (app.way_back_to_its_tools(), reason) {
            (None, _) if *app != App::Codex => return None,
            (None, _) => (Reason::AppWithoutTools, {
                let install = fixes.codex_install.as_ref()?;
                format!("Run `{install}` and commit what it writes")
            }),
            (Some(_), Reason::StateNotOpened) => (reason, fixes.after_the_state_was_not_opened()),
            (Some(way_back), Reason::ServerDied) => (reason, way_back.after_a_loss.to_owned()),
            (Some(way_back), Reason::NoServerCame | Reason::AppWithoutTools) => {
                (reason, way_back.to_be_asked_for_approval.to_owned())
            }
        };
        Some(WithoutTools {
            reason,
            app: self.app.clone(),
            sessions: self.sessions,
            fix,
        })
    }
}

fn asks(since: Timestamp) -> String {
    let since_micros = since.as_microsecond();
    let since_millis = since.as_millisecond();
    let shortest = SHORTEST_COUNTED.as_millis();
    format!(
        "WITH heard AS MATERIALIZED (
  SELECT event.id AS id, event.at / 1000 AS at,
    COALESCE(json_extract(event.fields, '$.app'), json_extract(span.fields, '$.app')) AS app,
    COALESCE(json_extract(event.fields, '$.session'), json_extract(span.fields, '$.session')) AS session,
    CASE
      WHEN event.name = 'tools_watch.moved' AND json_extract(event.fields, '$.to') = 'served' THEN 'reached'
      WHEN event.name = 'tools_watch.told' AND json_extract(event.fields, '$.missing') = 'never_started' THEN 'no_server_came'
      WHEN event.name = 'tools_watch.told' THEN 'server_died'
      WHEN event.name = 'opened_session.not_recorded' AND json_extract(event.fields, '$.reached_by') = 'tools' THEN 'reached'
      WHEN event.name = 'opened_session.not_recorded' AND json_extract(event.fields, '$.state_not_opened') THEN 'state_not_opened'
    END AS says
  FROM event LEFT JOIN span ON span.id = event.span
  WHERE event.name IN ('tools_watch.moved', 'tools_watch.told', 'opened_session.not_recorded')
    AND event.at >= {since_micros}
),
last_heard AS (
  SELECT app, session, says, max(id) FROM heard
  WHERE says IN ('reached', 'no_server_came', 'server_died') GROUP BY app, session
),
not_opened AS (
  SELECT app, session, min(at) AS started_at, max(at) AS seen_at FROM heard
  WHERE says = 'state_not_opened' GROUP BY app, session
),
judged AS (
  SELECT record.app AS app, record.reached_by = 'tools' AS only_by_its_server,
    CASE
      WHEN last_heard.says = 'server_died' THEN 'server_died'
      WHEN last_heard.says = 'reached' OR record.reached_by <> 'hooks' THEN 'reached'
      WHEN last_heard.says IS NULL AND EXISTS (
        SELECT 1 FROM state.opened_session AS beside
        WHERE beside.app = record.app AND beside.pid = record.pid
          AND beside.process_started = record.process_started AND beside.reached_by <> 'hooks'
      ) THEN 'reached'
      WHEN not_opened.session IS NOT NULL THEN 'state_not_opened'
      ELSE 'no_server_came'
    END AS how
  FROM state.opened_session AS record
  LEFT JOIN last_heard ON last_heard.app = record.app AND last_heard.session = record.session
  LEFT JOIN not_opened ON not_opened.app = record.app AND not_opened.session = record.session
  WHERE record.started_at >= {since_millis}
    AND COALESCE(record.ended_at, record.seen_at) - record.started_at >= {shortest}
  UNION ALL
  SELECT app, 0, 'state_not_opened' FROM not_opened
  WHERE seen_at - started_at >= {shortest} AND NOT EXISTS (
    SELECT 1 FROM state.opened_session AS record
    WHERE record.app = not_opened.app AND record.session = not_opened.session
  )
)
SELECT app, how, only_by_its_server, count(*) FROM judged GROUP BY 1, 2, 3 ORDER BY 1, 2, 3"
    )
}

fn hooks_without_state(state_dir: &Path, since: Timestamp) -> anyhow::Result<u32> {
    let asks = format!(
        "SELECT count(DISTINCT json_array(json_extract(fields, '$.app'), json_extract(fields, '$.session')))
         FROM event
         WHERE name = 'opened_session.not_recorded' AND at >= {}
           AND json_extract(fields, '$.reached_by') = 'hooks'
           AND json_extract(fields, '$.state_not_opened')",
        since.as_microsecond()
    );
    let found = os::busy_for_at_most(WAITS_FOR_THE_STORE, || {
        logdb::Reader::open(&log_path(state_dir), None)?.query(&asks)
    })?;
    found
        .rows
        .first()
        .and_then(|row| u32::try_from(row.first()?.as_i64()?).ok())
        .ok_or_else(|| anyhow::anyhow!("a count of sessions is not one: {:?}", found.rows))
}

fn groups(state_dir: &Path, since: Timestamp) -> anyhow::Result<Vec<Group>> {
    let state = state_dir.join(DATABASE_FILE);
    let found = os::busy_for_at_most(WAITS_FOR_THE_STORE, || {
        logdb::Reader::open(&log_path(state_dir), Some(&state))?.query(&asks(since))
    })?;
    found
        .rows
        .iter()
        .map(|row| {
            Group::read(row)
                .ok_or_else(|| anyhow::anyhow!("a count of opened sessions is not one: {row:?}"))
        })
        .collect()
}

impl OpenedSessions {
    pub fn read(state_dir: &Path, now: Timestamp, fixes: &Fixes) -> anyhow::Result<OpenedSessions> {
        let since = now - LOOKS_BACK;
        Ok(OpenedSessions {
            guards_without_state: hooks_without_state(state_dir, since)?,
            ..OpenedSessions::of(&groups(state_dir, since)?, since, fixes)
        })
    }

    fn of(groups: &[Group], since: Timestamp, fixes: &Fixes) -> OpenedSessions {
        let mut summed = OpenedSessions {
            since,
            opened: 0,
            without_tools: 0,
            reasons: Vec::new(),
            seen_only_by_their_server: 0,
            tools_not_known: 0,
            guards_without_state: 0,
        };
        for group in groups {
            if let Ok(reason) = group.how.parse::<Reason>() {
                let Some(without) = group.without_tools(reason, fixes) else {
                    summed.tools_not_known += group.sessions;
                    continue;
                };
                summed.without_tools += group.sessions;
                summed.add(without);
            }
            summed.opened += group.sessions;
            if group.only_by_its_server {
                summed.seen_only_by_their_server += group.sessions;
            }
        }
        summed
            .reasons
            .sort_by_key(|without| (std::cmp::Reverse(without.sessions), without.reason));
        summed
    }

    fn add(&mut self, without: WithoutTools) {
        match self
            .reasons
            .iter_mut()
            .find(|known| known.reason == without.reason && known.app == without.app)
        {
            Some(known) => known.sessions += without.sessions,
            None => self.reasons.push(without),
        }
    }

    pub(super) fn lines(&self) -> String {
        let without_state = match self.guards_without_state {
            0 => String::new(),
            1 => String::from(
                "1 session in the last 7 days had hooks that could not open the state, so its guards that need the state let calls through.\n",
            ),
            sessions => format!(
                "{sessions} sessions in the last 7 days had hooks that could not open the state, so their guards that need the state let calls through.\n"
            ),
        };
        self.line().unwrap_or_default() + &without_state
    }

    fn line(&self) -> Option<String> {
        let commonest = self.reasons.first()?;
        let unseen = if self.seen_only_by_their_server > 0 {
            " An app without hooks shows a session only through its server, so more may have had none."
        } else {
            ""
        };
        Some(format!(
            "{} of {} sessions seen in the last 7 days had none of the harness's tools. The commonest reason, for {}: {}. {}.{unseen}\n",
            self.without_tools,
            self.opened,
            commonest.sessions,
            commonest.reason.in_words(),
            commonest.fix
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::{SignedDuration, Timestamp};
    use os::Process;
    use tracker::{Reached, ReachedBy};

    use super::{Fixes, OpenedSessions, Reason, groups};
    use crate::commands::open_store;
    use crate::logging::log_path;

    const CLAUDE: &str = "claude-code";
    const CODEX: &str = "codex";
    const LONG: SignedDuration = SignedDuration::from_mins(1);
    const SHORT: SignedDuration = SignedDuration::from_secs(59);

    struct World {
        dir: tempfile::TempDir,
        now: Timestamp,
        opened: u32,
    }

    impl World {
        fn new() -> World {
            let world = World {
                dir: tempfile::tempdir().unwrap(),
                now: crate::now(),
                opened: 0,
            };
            open_store(world.dir.path(), world.now).unwrap();
            world.logs(|| {});
            world
        }

        fn logs(&self, events: impl FnOnce()) {
            let log = log_path(self.dir.path());
            let (layer, guard) =
                logdb::open(&log, String::from("test"), |error| panic!("{error}")).unwrap();
            test_log::captured_by(layer, events);
            drop(guard);
        }

        fn opens_at(
            &mut self,
            app: &str,
            by: ReachedBy,
            started: Timestamp,
            lasts: SignedDuration,
            process: Option<Process>,
        ) -> String {
            self.opened += 1;
            let session = format!("session-{}", self.opened);
            let mut store = open_store(self.dir.path(), self.now).unwrap();
            let mut sessions = tracker::OpenedSessions::new(&mut store);
            let reached = Reached {
                app,
                session: &session,
                thread: None,
                checkout: Path::new("/repo"),
                process,
                parent: None,
                by,
            };
            sessions.hook_ran(&reached, started).unwrap();
            sessions.end(app, &session, started + lasts).unwrap();
            session
        }

        fn opens(&mut self, app: &str, by: ReachedBy) -> String {
            let an_hour_ago = self.now - SignedDuration::from_hours(1);
            self.opens_at(app, by, an_hour_ago, LONG, None)
        }

        fn told(&self, session: &str, missing: &str) {
            self.logs(|| {
                let _hook = tracing::info_span!("hook", app = CLAUDE, session).entered();
                tracing::info!(name: "tools_watch.told", missing);
            });
        }

        fn served(&self, session: &str) {
            self.logs(|| {
                let _hook = tracing::info_span!("hook", app = CLAUDE, session).entered();
                tracing::info!(name: "tools_watch.moved", to = "served");
            });
        }

        fn cannot_open_the_state(&self, session: &str, ago: SignedDuration) {
            self.logs(|| {
                tracing::info!(
                    name: "opened_session.not_recorded",
                    app = CLAUDE,
                    session,
                    reached_by = "hooks",
                    state_not_opened = true
                );
            });
            rusqlite::Connection::open(log_path(self.dir.path()))
                .unwrap()
                .execute(
                    "UPDATE event SET at = ?1 WHERE id = (SELECT max(id) FROM event)",
                    [(self.now - ago).as_microsecond()],
                )
                .unwrap();
        }

        fn read_with(&self, fixes: &Fixes) -> OpenedSessions {
            OpenedSessions::read(self.dir.path(), self.now, fixes).unwrap()
        }

        fn read(&self) -> OpenedSessions {
            self.read_with(&Fixes::default())
        }
    }

    fn reasons(read: &OpenedSessions) -> Vec<(Reason, u32)> {
        read.reasons
            .iter()
            .map(|without| (without.reason, without.sessions))
            .collect()
    }

    #[test]
    fn six_of_twenty_sessions_with_hooks_and_no_server_make_one_line_with_the_reason_and_its_fix() {
        let mut world = World::new();
        for _ in 0..14 {
            world.opens(CLAUDE, ReachedBy::Both);
        }
        let mut missed: Vec<String> = (0..6)
            .map(|_| world.opens(CLAUDE, ReachedBy::Hooks))
            .collect();
        world.told(&missed.remove(0), "never_started");
        let read = world.read();
        assert_eq!((read.without_tools, read.opened), (6, 20));
        assert_eq!(reasons(&read), [(Reason::NoServerCame, 6)]);
        let line = read.line().unwrap();
        assert!(
            line.starts_with("6 of 20 sessions seen in the last 7 days had none")
                && line.contains("for 6: no tool server came. Approve or reconnect")
                && line.lines().count() == 1,
            "{line}"
        );
    }

    #[test]
    fn when_every_session_was_reached_there_is_no_line_and_the_figures_are_still_there() {
        let mut world = World::new();
        assert_eq!(world.read().line(), None);
        for _ in 0..3 {
            world.opens(CLAUDE, ReachedBy::Both);
        }
        let read = world.read();
        assert_eq!(read.line(), None);
        let figures = serde_json::to_value(&read).unwrap();
        assert_eq!(figures["opened"], 3);
        assert_eq!(figures["without_tools"], 0);
        assert_eq!(figures["reasons"], serde_json::json!([]));
    }

    #[test]
    fn a_session_shorter_than_a_minute_or_older_than_a_week_is_in_neither_number() {
        let mut world = World::new();
        let hour_ago = world.now - SignedDuration::from_hours(1);
        let eight_days_ago = world.now - SignedDuration::from_hours(8 * 24);
        for by in [ReachedBy::Hooks, ReachedBy::Both] {
            world.opens_at(CLAUDE, by, hour_ago, SHORT, None);
            world.opens_at(CLAUDE, by, eight_days_ago, LONG, None);
        }
        world.cannot_open_the_state("brief", SignedDuration::from_mins(9));
        let read = world.read();
        assert_eq!((read.without_tools, read.opened), (0, 0));
        world.opens_at(CLAUDE, ReachedBy::Hooks, hour_ago, LONG, None);
        let read = world.read();
        assert_eq!((read.without_tools, read.opened), (1, 1));
    }

    #[test]
    fn a_server_that_died_counts_until_another_one_serves_the_session() {
        let mut world = World::new();
        let session = world.opens(CLAUDE, ReachedBy::Both);
        world.told(&session, "ended");
        assert_eq!(reasons(&world.read()), [(Reason::ServerDied, 1)]);
        world.served(&session);
        assert_eq!(world.read().without_tools, 0);
        world.told(&session, "ended_for_a_newer_build");
        assert_eq!(reasons(&world.read()), [(Reason::ServerDied, 1)]);
    }

    #[test]
    fn a_state_no_build_could_open_is_the_reason_with_or_without_a_record() {
        let mut world = World::new();
        let recorded = world.opens(CLAUDE, ReachedBy::Hooks);
        world.cannot_open_the_state(&recorded, SignedDuration::from_mins(50));
        for ago in [9, 5] {
            world.cannot_open_the_state("never on record", SignedDuration::from_mins(ago));
        }
        let reached = world.opens(CLAUDE, ReachedBy::Both);
        world.cannot_open_the_state(&reached, SignedDuration::from_mins(50));
        let read = world.read();
        assert_eq!((read.without_tools, read.opened), (2, 3));
        assert_eq!(reasons(&read), [(Reason::StateNotOpened, 2)]);
        assert_eq!(read.guards_without_state, 3);
        assert!(
            read.lines()
                .contains("\n3 sessions in the last 7 days had hooks")
        );
    }

    #[test]
    fn a_session_after_a_clear_has_the_tools_of_the_server_its_process_already_had() {
        let mut world = World::new();
        let hour_ago = world.now - SignedDuration::from_hours(1);
        let process = |pid| Some(Process { pid, started: 7 });
        world.opens_at(CLAUDE, ReachedBy::Both, hour_ago, LONG, process(1));
        world.opens_at(CLAUDE, ReachedBy::Hooks, hour_ago, LONG, process(1));
        world.opens_at(CLAUDE, ReachedBy::Hooks, hour_ago, LONG, process(2));
        let read = world.read();
        assert_eq!((read.without_tools, read.opened), (1, 3));
    }

    #[test]
    fn codex_sessions_count_as_missed_only_when_codex_is_not_told_of_the_server() {
        let mut world = World::new();
        world.opens(CODEX, ReachedBy::Hooks);
        let read = world.read();
        assert_eq!((read.opened, read.tools_not_known), (0, 1));
        assert_eq!(read.line(), None);
        let read = world.read_with(&Fixes {
            codex_install: Some(String::from("toy mcp --install --app codex")),
            ..Fixes::default()
        });
        assert_eq!((read.without_tools, read.opened), (1, 1));
        assert_eq!(reasons(&read), [(Reason::AppWithoutTools, 1)]);
        let line = read.line().unwrap();
        assert!(
            line.contains("Run `toy mcp --install --app codex`"),
            "{line}"
        );
    }

    #[test]
    fn sessions_seen_only_by_their_server_make_the_line_say_that_there_may_be_more() {
        const MORE: &str = "so more may have had none";
        let mut world = World::new();
        world.opens(CLAUDE, ReachedBy::Hooks);
        assert!(!world.read().line().unwrap().contains(MORE));
        world.opens(CLAUDE, ReachedBy::Tools);
        let line = world.read().line().unwrap();
        assert!(line.starts_with("1 of 2 ") && line.contains(MORE), "{line}");
    }

    #[test]
    fn its_one_query_answers_with_a_row_for_each_outcome_and_none_for_each_session() {
        let mut world = World::new();
        for _ in 0..20 {
            world.opens(CLAUDE, ReachedBy::Both);
            world.opens(CLAUDE, ReachedBy::Hooks);
        }
        let since = world.now - super::LOOKS_BACK;
        let rows = groups(world.dir.path(), since).unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|row| row.sessions == 20), "{rows:?}");
    }
}
