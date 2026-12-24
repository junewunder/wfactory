use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use logdb::{EventRow, Filter, Reader};
use regex::{Captures, Regex};

use crate::Options;
use crate::breach::Breach;
use crate::plan::Plan;
use crate::recovery::{Recovery, Strike, last_before};

const LOG_LINES: usize = 80;
const LINE_CHARS: usize = 400;
const SAID_CHARS: usize = 2000;
const LOGGED_WITHIN: SignedDuration = SignedDuration::from_secs(1);
const RUN_DIR: &str = "<run-dir>";
const OTHER_PATH: &str = "<path>";
const PATHS: &str =
    r#"(?P<url>https?://[^\s"'\\]*)|(?P<before>^|\\[nrt]|[^\w.*>/])/+[\w.][^\s"'`,;:)\]}<\\]*"#;

pub struct Reproductions<'a> {
    pub options: &'a Options,
    pub plan: &'a Plan,
    pub recoveries: &'a [Recovery],
    pub root: &'a Path,
    pub log: &'a Path,
}

struct Placeholders {
    roots: Vec<String>,
    paths: Regex,
}

impl Placeholders {
    fn of(root: &Path) -> anyhow::Result<Placeholders> {
        let mut roots: Vec<String> = [Some(root.to_path_buf()), root.canonicalize().ok()]
            .into_iter()
            .flatten()
            .map(|root| root.display().to_string())
            .collect();
        roots.sort_by_key(|root| std::cmp::Reverse(root.len()));
        Ok(Placeholders {
            roots,
            paths: Regex::new(PATHS)?,
        })
    }

    fn one_line(&self, text: &str, chars: usize) -> String {
        let mut line = text.lines().collect::<Vec<_>>().join(" ");
        for root in &self.roots {
            line = line.replace(root, RUN_DIR);
        }
        let line = self
            .paths
            .replace_all(&line, |found: &Captures<'_>| match found.name("url") {
                Some(url) => url.as_str().to_owned(),
                None => format!("{}{OTHER_PATH}", &found["before"]),
            });
        match line.char_indices().nth(chars) {
            Some((end, _)) => format!("{}…", &line[..end]),
            None => line.into_owned(),
        }
    }
}

struct Slice<'a> {
    fault: Option<(&'a Strike, Timestamp)>,
    rows: Vec<EventRow>,
    left_out: usize,
}

impl Reproductions<'_> {
    pub fn write_each(&self, breaches: &[Breach], into: &Path) -> Vec<anyhow::Result<PathBuf>> {
        breaches
            .iter()
            .map(|breach| {
                let text = self.text(breach)?;
                write_new(into, self.options.seed, &text)
            })
            .collect()
    }

    fn slice(&self, unit: i64, at: Option<Timestamp>) -> anyhow::Result<Slice<'_>> {
        let fault = last_before(self.recoveries, unit, at);
        let until = at
            .map(|at| at.checked_add(LOGGED_WITHIN))
            .transpose()?
            .map(Timestamp::as_microsecond);
        let mut rows = Reader::open(self.log, None)?.events(&Filter {
            unit: Some(unit),
            since_micros: fault.map(|(_, injected)| injected.as_microsecond()),
            until_micros: until,
            limit: u32::MAX,
            ..Filter::default()
        })?;
        let left_out = rows.len().saturating_sub(LOG_LINES);
        rows.drain(..left_out);
        Ok(Slice {
            fault,
            rows,
            left_out,
        })
    }

    fn text(&self, breach: &Breach) -> anyhow::Result<String> {
        let placeholders = Placeholders::of(self.root)?;
        let mut text = format!(
            "{}\n\nA soak run of the toy factory with scripted workers, drawn from seed {}, ended with this breach. `{RUN_DIR}` stands for the directory of the run and `{OTHER_PATH}` for any other path.\n\n",
            breach.title, self.options.seed
        );
        if self.plan.entries.is_empty() {
            text.push_str("The plan held no fault.\n");
        } else {
            write!(
                text,
                "The plan, and what became of each fault:\n\n```\n{}",
                self.plan
            )?;
            for recovery in self.recoveries {
                writeln!(text, "{recovery}")?;
            }
            text.push_str("```\n");
        }
        write!(
            text,
            "\n**What broke**\n\n{}\n\n**What the log says**\n\n",
            placeholders.one_line(&breach.said, SAID_CHARS)
        )?;
        match breach.unit {
            Some(unit) => self.tell_log(&mut text, unit, breach.at, &placeholders)?,
            None => text.push_str("The breach names no unit, so no part of the log is given.\n"),
        }
        write!(
            text,
            "\n**Run it again**\n\n```\n{}\n```\n\nThe same faults strike the same units at the same steps in the same order. The processes can still interleave otherwise, so a run that ends well does not show the breach is mended.\n\n**Done when**\n\n- A test brings about the breach without a soak, and fails without the fix.\n- The command above exits zero.\n\nFollow AGENTS.md and run `cargo xtask check` at each commit.\n",
            self.options.rerun()?
        )?;
        Ok(text)
    }

    fn tell_log(
        &self,
        text: &mut String,
        unit: i64,
        at: Option<Timestamp>,
        placeholders: &Placeholders,
    ) -> anyhow::Result<()> {
        let slice = self.slice(unit, at)?;
        let from = match slice.fault {
            Some((strike, injected)) => {
                format!("fault {}, {}, at {injected}", strike.number, strike.fault)
            }
            None => String::from("the start of the run, as no fault came before the breach"),
        };
        let to = at.map_or_else(
            || String::from("the end of the run, as nothing dates the breach"),
            |at| format!("the breach at {at}"),
        );
        writeln!(text, "About unit {unit}, from {from}, to {to}:\n\n```")?;
        if slice.left_out > 0 {
            writeln!(text, "({} earlier lines left out)", slice.left_out)?;
        }
        if slice.rows.is_empty() {
            writeln!(text, "(nothing)")?;
        }
        for row in &slice.rows {
            let said = format!(
                "{} {} {} {}",
                Timestamp::from_microsecond(row.at_micros)?,
                row.level,
                row.name,
                row.fields
            );
            writeln!(text, "{}", placeholders.one_line(&said, LINE_CHARS))?;
        }
        text.push_str("```\n");
        Ok(())
    }
}

fn write_new(into: &Path, seed: u64, text: &str) -> anyhow::Result<PathBuf> {
    let mut number = 1;
    loop {
        let path = into.join(format!("soak-seed-{seed}-{number}.md"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(text.as_bytes())
                    .with_context(|| format!("cannot write {}", path.display()))?;
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => number += 1,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot write {}", path.display()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use rusqlite::{Connection, params};
    use tracing_subscriber::layer::SubscriberExt;
    use tracker::Tracker;

    use super::*;
    use crate::plan::Number;
    use crate::promises;
    use crate::recovery::Stood;

    const TTL: SignedDuration = SignedDuration::from_secs(60);
    const LOGGED: i64 = 10_000;
    const BREACH: i64 = 9000;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn keep_every_callsite_interesting() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry());
        });
    }

    struct Fixture {
        run: tempfile::TempDir,
        log: PathBuf,
        into: tempfile::TempDir,
        options: Options,
        plan: Plan,
        recoveries: Vec<Recovery>,
    }

    impl Fixture {
        fn unbroken(struck: &[Strike]) -> Fixture {
            keep_every_callsite_interesting();
            let run = tempfile::tempdir().unwrap();
            let log = run.path().join(promises::LOG);
            let (layer, guard) = logdb::open(&log, String::from("fixture"), |error| {
                panic!("the log writer failed: {error}")
            })
            .unwrap();
            let state = run.path().join("state.db");
            tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
                let mut store = store::Store::open(&state, uuid::Uuid::from_u128(1)).unwrap();
                let mut tracker = Tracker::new(&mut store);
                let unit = tracker.add("Write a", "", "unit", at(0)).unwrap();
                tracker.claim("lane-1", TTL, at(1)).unwrap().unwrap();
                tracker.renew(unit, 1, TTL, at(BREACH)).unwrap();
            });
            drop(guard);
            let options = Options::parse_from([
                "soak",
                "--seed=7",
                "--function=clamp",
                "--faults=stalled-worker",
            ]);
            let store = Connection::open(&state).unwrap();
            let fixture = Fixture {
                log,
                into: tempfile::tempdir().unwrap(),
                plan: options.plan().unwrap(),
                options,
                recoveries: struck
                    .iter()
                    .map(|strike| {
                        Recovery::measure(strike.clone(), &store, None, |_| false).unwrap()
                    })
                    .collect(),
                run,
            };
            fixture.date_and_fill_the_log();
            fixture
        }

        fn claimed_twice(struck: &[Strike]) -> Fixture {
            let fixture = Fixture::unbroken(struck);
            for (database, sql) in [
                (
                    fixture.run.path().join("state.db"),
                    "UPDATE transition SET from_state = 'queued', event = 'claim', actor = 'lane-3' WHERE event = 'renew'",
                ),
                (
                    fixture.log.clone(),
                    "UPDATE event SET fields = json_set(fields, '$.from', 'queued', '$.event', 'claim', '$.actor', 'lane-3')
                     WHERE id = (SELECT id FROM transition WHERE event = 'renew')",
                ),
            ] {
                let changed = Connection::open(database).unwrap().execute(sql, []);
                assert_eq!(changed.unwrap(), 1, "{sql}");
            }
            fixture
        }

        fn date_and_fill_the_log(&self) {
            let log = Connection::open(&self.log).unwrap();
            log.execute(
                "UPDATE event SET at = ?1 WHERE id = (SELECT id FROM transition WHERE event = 'renew')",
                [at(BREACH).as_microsecond() + 2000],
            )
            .unwrap();
            let told = format!(
                "cannot read {}/world\n/home/somebody/x",
                self.run.path().display()
            );
            log.execute(
                "WITH RECURSIVE row(n) AS (SELECT 0 UNION ALL SELECT n + 1 FROM row WHERE n + 1 < ?1)
                 INSERT INTO event (at, level, target, name, invocation, fields)
                 SELECT ?2 + n * 1000000, 'INFO', 'fixture', 'filler', 'fixture',
                        json_object('unit', 1 + n % 2, 'second', n, 'told', ?3) FROM row",
                params![LOGGED, at(0).as_microsecond(), told],
            )
            .unwrap();
        }

        fn written(&self) -> Vec<String> {
            let breaches = promises::breaches(self.run.path()).unwrap();
            Reproductions {
                options: &self.options,
                plan: &self.plan,
                recoveries: &self.recoveries,
                root: self.run.path(),
                log: &self.log,
            }
            .write_each(&breaches, self.into.path())
            .into_iter()
            .map(|path| std::fs::read_to_string(path.unwrap()).unwrap())
            .collect()
        }

        fn only_file(&self) -> String {
            let mut written = self.written();
            assert_eq!(written.len(), 1, "{written:?}");
            written.remove(0)
        }
    }

    fn struck(entry: usize, unit: i64, second: i64) -> Strike {
        Strike {
            number: Number::alone(entry),
            fault: "stalled-worker",
            removed: None,
            rewound: None,
            unit,
            bound: None,
            stood: Some(Stood {
                injected: at(second),
                undone: Some(at(second + 1)),
            }),
            pair_over: None,
        }
    }

    fn log_lines(file: &str) -> Vec<&str> {
        file.lines()
            .filter(|line| line.contains(" INFO ") || line.contains(" DEBUG "))
            .collect()
    }

    fn placed(root: &str, text: &str) -> String {
        Placeholders::of(Path::new(root))
            .unwrap()
            .one_line(text, LINE_CHARS)
    }

    #[test]
    fn a_breach_gives_a_file_with_its_sentence_its_seed_and_a_command_that_draws_its_plan() {
        let fixture = Fixture::claimed_twice(&[struck(1, 1, 5000)]);
        let file = fixture.only_file();
        assert_eq!(
            file.lines().next(),
            Some("A unit is claimed while another holder still has it")
        );
        assert!(file.contains("drawn from seed 7,"), "{file}");
        assert!(file.contains(&fixture.plan.to_string()), "{file}");
        assert!(
            file.contains("Write a (unit 1) was claimed by lane-3"),
            "{file}"
        );
        assert!(file.contains("**Done when**"), "{file}");
        let rerun = file
            .lines()
            .find_map(|line| line.strip_prefix("cargo xtask "))
            .unwrap();
        let again = Options::try_parse_from(rerun.split(' ')).unwrap();
        assert_eq!(again.plan().unwrap().to_string(), fixture.plan.to_string());
    }

    #[test]
    fn a_log_of_ten_thousand_rows_gives_a_short_slice_about_the_unit_that_ends_at_the_breach() {
        let file = Fixture::claimed_twice(&[struck(1, 1, 5000)]).only_file();
        assert!(file.lines().count() < 200, "{file}");
        let lines = log_lines(&file);
        assert_eq!(lines.len(), LOG_LINES);
        assert!(
            lines.iter().all(|line| line.contains(r#""unit":1"#)
                || line.contains(r#""id":1"#) && line.contains(r#""machine":"unit""#)),
            "{file}"
        );
        assert!(lines.last().unwrap().contains("lane-3"), "{file}");
        assert!(file.contains("earlier lines left out"), "{file}");
    }

    #[test]
    fn the_slice_begins_at_the_last_fault_before_the_breach_that_struck_its_unit() {
        let file = Fixture::claimed_twice(&[
            struck(1, 1, BREACH - 20),
            struck(2, 1, BREACH - 10),
            struck(3, 2, BREACH - 4),
            struck(4, 1, BREACH + 10),
        ])
        .only_file();
        assert!(file.contains("from fault 2, stalled-worker, at "), "{file}");
        let lines = log_lines(&file);
        assert!(lines[0].contains(r#""second":8990"#), "{file}");
        assert_eq!(lines.len(), 7, "{file}");
        assert!(!file.contains("left out"), "{file}");
    }

    #[test]
    fn no_directory_of_the_machine_is_in_the_file() {
        let fixture = Fixture::claimed_twice(&[struck(1, 1, 5000)]);
        let file = fixture.only_file();
        let run = fixture.run.path().to_str().unwrap();
        assert!(!file.contains(run), "{file}");
        assert!(!file.contains("somebody"), "{file}");
        assert!(file.contains("cannot read <run-dir>/world"), "{file}");
    }

    #[test]
    fn paths_are_placeholders_however_they_are_quoted_and_urls_and_relative_paths_stay() {
        for (text, expected) in [
            ("at /tmp/run/a.py: no", "at <run-dir>/a.py: no"),
            (r#"{"exe":"/home/x/toy"}"#, r#"{"exe":"<path>"}"#),
            (r#""no\n/home/x/toy\" of""#, r#""no\n<path>\" of""#),
            ("PATH=/usr/bin:/home/x/bin", "PATH=<path>:<path>"),
            ("file:///home/x", "file:<path>"),
            ("see https://example.com/a/b", "see https://example.com/a/b"),
            ("src/toy/clamp.py ./a ../b", "src/toy/clamp.py ./a ../b"),
        ] {
            assert_eq!(placed("/tmp/run", text), expected);
        }
    }

    #[test]
    fn a_long_line_is_cut_after_its_paths_are_replaced() {
        let line = placed("/tmp/run", &format!("{} /tmp/run/a", "é".repeat(395)));
        assert_eq!(line.chars().count(), LINE_CHARS + 1);
        assert!(line.ends_with(" <run…"), "{line}");
    }

    #[test]
    fn a_run_with_no_breach_writes_no_file() {
        let fixture = Fixture::unbroken(&[struck(1, 1, 5000)]);
        assert_eq!(fixture.written(), Vec::<String>::new());
        assert_eq!(std::fs::read_dir(fixture.into.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_second_run_from_the_same_seed_keeps_the_files_of_the_first() {
        let fixture = Fixture::claimed_twice(&[]);
        assert_eq!(fixture.only_file(), fixture.only_file());
        let mut names: Vec<_> = std::fs::read_dir(fixture.into.path())
            .unwrap()
            .map(|file| file.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["soak-seed-7-1.md", "soak-seed-7-2.md"]);
    }
}
