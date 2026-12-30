use std::path::Path;
use std::time::Duration;

use os::System;
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use uuid::Uuid;

use crate::{Error, OPEN_RETRIED_FOR};

const OPEN_RETRY: Duration = Duration::from_millis(20);

pub const VERSION: i64 = version_after(MIGRATIONS);

pub const SCHEMA_REV_KEY: &str = "schema_wfactory_rev";

pub const STORE_ID_KEY: &str = "store_id";

pub const BRANCH_TAG_KEY: &str = "branch_tag";

pub const BRANCH_TAG_BYTES: i64 = 3;

pub const SESSIONS_FROM_KEY: &str = "sessions_from";

const VERSION_1: &str = "
CREATE TABLE meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT;
CREATE TABLE task (
  id INTEGER PRIMARY KEY,
  title TEXT NOT NULL CHECK (length(title) > 0),
  body TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL DEFAULT 'task' CHECK (length(kind) > 0),
  state TEXT NOT NULL,
  attempt INTEGER NOT NULL DEFAULT 0,
  holder TEXT,
  lease_until INTEGER,
  created_at INTEGER NOT NULL,
  CHECK ((state = 'claimed') = (holder IS NOT NULL)),
  CHECK ((state = 'claimed') = (lease_until IS NOT NULL))
) STRICT;
CREATE TABLE transition (
  id INTEGER PRIMARY KEY,
  machine TEXT NOT NULL,
  subject INTEGER NOT NULL,
  at INTEGER NOT NULL,
  from_state TEXT NOT NULL,
  event TEXT NOT NULL,
  to_state TEXT NOT NULL,
  actor TEXT NOT NULL,
  note TEXT NOT NULL DEFAULT '',
  detail TEXT NOT NULL DEFAULT '{}'
) STRICT;
CREATE INDEX transition_subject ON transition(machine, subject, id);
CREATE TABLE job (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  tag TEXT UNIQUE,
  state TEXT NOT NULL,
  spec TEXT NOT NULL,
  launched_at INTEGER NOT NULL,
  ended_at INTEGER,
  ending TEXT
) STRICT;
CREATE TABLE effect (
  id INTEGER PRIMARY KEY,
  task INTEGER NOT NULL REFERENCES task(id),
  attempt INTEGER NOT NULL,
  seq INTEGER NOT NULL,
  kind TEXT NOT NULL,
  input TEXT NOT NULL,
  result TEXT,
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  UNIQUE (task, attempt, seq)
) STRICT;
CREATE TABLE submission (
  effect INTEGER PRIMARY KEY REFERENCES effect(id),
  outcome TEXT NOT NULL,
  report TEXT NOT NULL,
  at INTEGER NOT NULL
) STRICT;
PRAGMA user_version = 1;
";

const VERSION_2: &str = "
CREATE TABLE candidate (
  id INTEGER PRIMARY KEY,
  task INTEGER NOT NULL REFERENCES task(id),
  attempt INTEGER NOT NULL,
  commit_sha TEXT NOT NULL,
  base TEXT NOT NULL,
  handed_at INTEGER NOT NULL,
  checked TEXT NOT NULL,
  checks TEXT NOT NULL,
  refusal TEXT,
  landed TEXT,
  put_backs INTEGER NOT NULL DEFAULT 0,
  steps_from INTEGER,
  UNIQUE (task, attempt),
  CHECK (refusal IS NULL OR landed IS NULL)
) STRICT;
ALTER TABLE task ADD COLUMN refusals INTEGER NOT NULL DEFAULT 0;
ALTER TABLE task ADD COLUMN candidate INTEGER REFERENCES candidate(id)
  CHECK ((state IN ('ready_to_land', 'landing', 'recalling')) = (candidate IS NOT NULL));
PRAGMA user_version = 2;
";

const VERSION_3: &str = "
CREATE TRIGGER effect_starts_in_flight BEFORE INSERT ON effect
WHEN NEW.result IS NOT NULL OR NEW.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a step row is written in flight, before its work starts: insert it with no result and no ended_at, and write both when it ends');
END;
CREATE TRIGGER effect_ends_once BEFORE UPDATE OF result, ended_at ON effect
WHEN OLD.result IS NOT NULL OR OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a finished step keeps its result: a replay returns the recorded result instead of ending the step again');
END;
CREATE TRIGGER effect_ends_with_its_result BEFORE UPDATE OF result, ended_at ON effect
WHEN (NEW.result IS NULL) != (NEW.ended_at IS NULL)
BEGIN
  SELECT RAISE(ABORT, 'a step ends with its result: write result and ended_at in one update');
END;
PRAGMA user_version = 3;
";

const VERSION_4: &str = "
CREATE TABLE gate (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE CHECK (length(name) > 0 AND name NOT GLOB '*[^a-z0-9-]*'),
  title TEXT NOT NULL CHECK (length(title) > 0),
  created_at INTEGER NOT NULL,
  passed_at INTEGER,
  passed_note TEXT CHECK (passed_note IS NULL OR length(passed_note) > 0),
  CHECK ((passed_at IS NULL) = (passed_note IS NULL))
) STRICT;
CREATE TRIGGER gate_starts_closed BEFORE INSERT ON gate
WHEN NEW.passed_at IS NOT NULL OR NEW.passed_note IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a gate is added closed: insert it with no passed_at and no passed_note, and pass it later');
END;
CREATE TRIGGER gate_passes_once BEFORE UPDATE OF passed_at, passed_note ON gate
WHEN OLD.passed_at IS NOT NULL OR OLD.passed_note IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a passed gate stays passed with its note: a gate is passed once and never closed again');
END;
CREATE TRIGGER gate_keeps_its_name BEFORE UPDATE OF name ON gate
BEGIN
  SELECT RAISE(ABORT, 'a gate keeps its name: tasks name it in their needs');
END;
CREATE TABLE need (
  id INTEGER PRIMARY KEY,
  task INTEGER NOT NULL REFERENCES task(id),
  on_task INTEGER REFERENCES task(id),
  on_gate INTEGER REFERENCES gate(id),
  CHECK ((on_task IS NULL) != (on_gate IS NULL)),
  CHECK (on_task IS NULL OR on_task != task),
  UNIQUE (task, on_task),
  UNIQUE (task, on_gate)
) STRICT;
CREATE INDEX need_on_task ON need(on_task);
CREATE INDEX need_on_gate ON need(on_gate);
CREATE VIEW unmet_need AS
  SELECT need.id, need.task, need.on_task, need.on_gate FROM need
  LEFT JOIN task AS needed ON needed.id = need.on_task
  LEFT JOIN gate ON gate.id = need.on_gate
  WHERE (need.on_task IS NOT NULL AND needed.state != 'done')
     OR (need.on_gate IS NOT NULL AND gate.passed_at IS NULL);
PRAGMA user_version = 4;
";

const VERSION_5: &str = "
ALTER TABLE task ADD COLUMN starts_from TEXT
  CHECK (starts_from IS NULL OR (length(starts_from) IN (40, 64) AND starts_from NOT GLOB '*[^0-9a-f]*'));
CREATE TRIGGER task_keeps_where_it_starts BEFORE UPDATE OF starts_from ON task
BEGIN
  SELECT RAISE(ABORT, 'a task keeps the commit it starts from: add a new task to start from another');
END;
PRAGMA user_version = 5;
";

const VERSION_6: &str = "
ALTER TABLE task ADD COLUMN payload TEXT NOT NULL DEFAULT 'null' CHECK (json_valid(payload));
ALTER TABLE task ADD COLUMN key TEXT CHECK (key IS NULL OR length(key) > 0);
ALTER TABLE task ADD COLUMN priority INTEGER NOT NULL DEFAULT 0;
CREATE INDEX task_key ON task(key) WHERE key IS NOT NULL;
CREATE TRIGGER task_keeps_its_payload BEFORE UPDATE OF payload ON task
BEGIN
  SELECT RAISE(ABORT, 'a task keeps the payload it was added with: add a new task to carry another');
END;
CREATE TRIGGER task_keeps_its_key BEFORE UPDATE OF key ON task
BEGIN
  SELECT RAISE(ABORT, 'a task keeps the key it was added with: ensure a new task under another key');
END;
CREATE TABLE label (
  task INTEGER NOT NULL REFERENCES task(id),
  name TEXT NOT NULL CHECK (length(name) > 0 AND name NOT GLOB '*[^a-z0-9-]*' AND name NOT GLOB '-*'),
  PRIMARY KEY (task, name)
) STRICT, WITHOUT ROWID;
CREATE INDEX label_name ON label(name, task);
PRAGMA user_version = 6;
";

const VERSION_7: &str = "
CREATE TABLE question (
  id INTEGER PRIMARY KEY,
  name TEXT UNIQUE CHECK (name IS NULL OR (name GLOB '*[a-z]*' AND name NOT GLOB '*[^a-z0-9-]*' AND name NOT GLOB '-*')),
  title TEXT NOT NULL CHECK (length(title) > 0),
  detail TEXT NOT NULL DEFAULT '',
  options TEXT NOT NULL DEFAULT '[]'
    CHECK (json_valid(options) AND json_type(options) = 'array' AND json_array_length(options) != 1),
  default_option TEXT,
  asked_by_task INTEGER REFERENCES task(id),
  asked_by_attempt INTEGER,
  created_at INTEGER NOT NULL,
  resolved_at INTEGER,
  resolution TEXT CHECK (resolution IS NULL OR resolution IN ('answered', 'withdrawn')),
  chosen TEXT,
  note TEXT CHECK (note IS NULL OR length(note) > 0),
  CHECK ((asked_by_task IS NULL) = (asked_by_attempt IS NULL)),
  CHECK ((resolved_at IS NULL) = (resolution IS NULL)),
  CHECK ((resolved_at IS NULL) = (note IS NULL)),
  CHECK (chosen IS NULL OR resolution = 'answered'),
  CHECK (default_option IS NULL OR json_array_length(options) > 0)
) STRICT;
INSERT INTO question (id, name, title, created_at, resolved_at, resolution, note)
  SELECT id, CASE WHEN name GLOB '*[a-z]*' AND name NOT GLOB '-*' THEN name END, title, created_at, passed_at, CASE WHEN passed_at IS NULL THEN NULL ELSE 'answered' END, passed_note
  FROM gate;
CREATE TRIGGER question_starts_open BEFORE INSERT ON question
WHEN NEW.resolved_at IS NOT NULL OR NEW.resolution IS NOT NULL OR NEW.chosen IS NOT NULL OR NEW.note IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a question is added open: insert it with no resolution, and answer or withdraw it later');
END;
CREATE TRIGGER question_defaults_to_an_option_it_offers BEFORE INSERT ON question
WHEN NEW.default_option IS NOT NULL
  AND NEW.default_option NOT IN (SELECT json_extract(value, '$.key') FROM json_each(NEW.options))
BEGIN
  SELECT RAISE(ABORT, 'a question''s default is the key of one of its options');
END;
CREATE TRIGGER question_resolves_once BEFORE UPDATE OF resolved_at, resolution, chosen, note ON question
WHEN OLD.resolved_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a resolved question keeps its answer: a question is answered or withdrawn once and never changed after');
END;
CREATE TRIGGER question_is_answered_with_an_option_it_offers BEFORE UPDATE OF resolution, chosen ON question
WHEN NEW.resolution = 'answered' AND (
  (json_array_length(NEW.options) = 0 AND NEW.chosen IS NOT NULL)
  OR (json_array_length(NEW.options) > 0 AND (NEW.chosen IS NULL
      OR NEW.chosen NOT IN (SELECT json_extract(value, '$.key') FROM json_each(NEW.options))))
)
BEGIN
  SELECT RAISE(ABORT, 'a question with options is answered with the key of one of them, and one without options with none');
END;
CREATE TRIGGER question_keeps_what_it_asks BEFORE UPDATE OF id, name, title, detail, options, default_option, asked_by_task, asked_by_attempt, created_at ON question
BEGIN
  SELECT RAISE(ABORT, 'a question keeps what it asks: tasks name it in their needs and its answer is read against it; add a new question to ask another');
END;
CREATE TABLE need_on_question (
  id INTEGER PRIMARY KEY,
  task INTEGER NOT NULL REFERENCES task(id),
  on_task INTEGER REFERENCES task(id),
  on_question INTEGER REFERENCES question(id),
  CHECK ((on_task IS NULL) != (on_question IS NULL)),
  CHECK (on_task IS NULL OR on_task != task),
  UNIQUE (task, on_task),
  UNIQUE (task, on_question)
) STRICT;
INSERT INTO need_on_question (id, task, on_task, on_question) SELECT id, task, on_task, on_gate FROM need;
DROP VIEW unmet_need;
DROP TABLE need;
DROP TABLE gate;
ALTER TABLE need_on_question RENAME TO need;
CREATE INDEX need_on_task ON need(on_task);
CREATE INDEX need_on_question ON need(on_question);
CREATE VIEW unmet_need AS
  SELECT need.id, need.task, need.on_task, need.on_question FROM need
  LEFT JOIN task AS needed ON needed.id = need.on_task
  LEFT JOIN question ON question.id = need.on_question
  WHERE (need.on_task IS NOT NULL AND needed.state != 'done')
     OR (need.on_question IS NOT NULL AND question.resolved_at IS NULL);
PRAGMA user_version = 7;
";

const VERSION_8: &str = "
CREATE TABLE schedule (
  name TEXT PRIMARY KEY CHECK (length(name) > 0 AND name NOT GLOB '*[^a-z0-9-]*' AND name NOT GLOB '-*'),
  run INTEGER NOT NULL CHECK (run > 0),
  holder TEXT NOT NULL CHECK (length(holder) > 0),
  started_at INTEGER NOT NULL,
  ended_run INTEGER CHECK (ended_run IS NULL OR (ended_run > 0 AND ended_run <= run)),
  ended_at INTEGER,
  error TEXT,
  CHECK ((ended_run IS NULL) = (ended_at IS NULL)),
  CHECK (error IS NULL OR ended_at IS NOT NULL)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER schedule_run_only_rises BEFORE UPDATE OF run ON schedule
WHEN NEW.run <= OLD.run
BEGIN
  SELECT RAISE(ABORT, 'a scheduled function is taken under a higher run number each time');
END;
PRAGMA user_version = 8;
";

const VERSION_9: &str = "
CREATE TABLE run (
  id INTEGER PRIMARY KEY,
  started_at INTEGER NOT NULL,
  upped_at INTEGER NOT NULL,
  lanes INTEGER NOT NULL CHECK (lanes >= 0),
  only_labels TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(only_labels) AND json_type(only_labels) = 'array'),
  until INTEGER,
  grace_ms INTEGER NOT NULL CHECK (grace_ms >= 0),
  ended_at INTEGER,
  CHECK (ended_at IS NULL OR ended_at >= started_at),
  CHECK (upped_at >= started_at)
) STRICT;
CREATE UNIQUE INDEX run_one_open ON run((ended_at IS NULL)) WHERE ended_at IS NULL;
CREATE TRIGGER run_closes_once BEFORE UPDATE ON run
WHEN OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a closed run is never changed: start another with up');
END;
CREATE TABLE lane_left_down (
  run INTEGER NOT NULL REFERENCES run(id),
  lane INTEGER NOT NULL CHECK (lane >= 0),
  why TEXT NOT NULL CHECK (length(why) > 0),
  at INTEGER NOT NULL,
  PRIMARY KEY (run, lane)
) STRICT, WITHOUT ROWID;
CREATE TABLE attempt_not_counted (
  task INTEGER NOT NULL REFERENCES task(id),
  attempt INTEGER NOT NULL CHECK (attempt > 0),
  why TEXT NOT NULL CHECK (length(why) > 0),
  at INTEGER NOT NULL,
  PRIMARY KEY (task, attempt)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 9;
";

const VERSION_10: &str = "
CREATE VIEW check_run AS
  SELECT
    COALESCE(json_extract(result, '$.check'), json_extract(input, '$.name')) AS check_name,
    json_extract(input, '$.commit') AS commit_id,
    json_extract(result, '$.tree') AS tree_id,
    json_extract(result, '$.verdict') AS verdict,
    task,
    attempt,
    ended_at,
    id AS effect
  FROM effect
  WHERE kind = 'check' AND result IS NOT NULL;
PRAGMA user_version = 10;
";

const VERSION_11: &str = "
ALTER TABLE candidate ADD COLUMN broken_base TEXT CHECK (broken_base IS NULL OR length(broken_base) > 0);
PRAGMA user_version = 11;
";

const VERSION_12: &str = "
DROP VIEW unmet_need;
DROP VIEW check_run;
DROP INDEX need_on_task;
DROP INDEX task_key;
DROP TRIGGER task_keeps_where_it_starts;
DROP TRIGGER task_keeps_its_payload;
DROP TRIGGER task_keeps_its_key;
DROP TRIGGER question_keeps_what_it_asks;
ALTER TABLE task RENAME TO unit;
ALTER TABLE effect RENAME COLUMN task TO unit;
ALTER TABLE candidate RENAME COLUMN task TO unit;
ALTER TABLE need RENAME COLUMN task TO unit;
ALTER TABLE need RENAME COLUMN on_task TO on_unit;
ALTER TABLE label RENAME COLUMN task TO unit;
ALTER TABLE question RENAME COLUMN asked_by_task TO asked_by_unit;
ALTER TABLE attempt_not_counted RENAME COLUMN task TO unit;
UPDATE unit SET kind = 'unit' WHERE kind = 'task';
UPDATE transition SET machine = 'unit' WHERE machine = 'task';
CREATE INDEX need_on_unit ON need(on_unit);
CREATE INDEX unit_key ON unit(key) WHERE key IS NOT NULL;
CREATE TRIGGER unit_keeps_where_it_starts BEFORE UPDATE OF starts_from ON unit
BEGIN
  SELECT RAISE(ABORT, 'a unit keeps the commit it starts from: add a new unit to start from another');
END;
CREATE TRIGGER unit_keeps_its_payload BEFORE UPDATE OF payload ON unit
BEGIN
  SELECT RAISE(ABORT, 'a unit keeps the payload it was added with: add a new unit to carry another');
END;
CREATE TRIGGER unit_keeps_its_key BEFORE UPDATE OF key ON unit
BEGIN
  SELECT RAISE(ABORT, 'a unit keeps the key it was added with: ensure a new unit under another key');
END;
CREATE TRIGGER question_keeps_what_it_asks BEFORE UPDATE OF id, name, title, detail, options, default_option, asked_by_unit, asked_by_attempt, created_at ON question
BEGIN
  SELECT RAISE(ABORT, 'a question keeps what it asks: units name it in their needs and its answer is read against it; add a new question to ask another');
END;
CREATE VIEW unmet_need AS
  SELECT need.id, need.unit, need.on_unit, need.on_question FROM need
  LEFT JOIN unit AS needed ON needed.id = need.on_unit
  LEFT JOIN question ON question.id = need.on_question
  WHERE (need.on_unit IS NOT NULL AND needed.state != 'done')
     OR (need.on_question IS NOT NULL AND question.resolved_at IS NULL);
CREATE VIEW check_run AS
  SELECT
    COALESCE(json_extract(result, '$.check'), json_extract(input, '$.name')) AS check_name,
    json_extract(input, '$.commit') AS commit_id,
    json_extract(result, '$.tree') AS tree_id,
    json_extract(result, '$.verdict') AS verdict,
    unit,
    attempt,
    ended_at,
    id AS effect
  FROM effect
  WHERE kind = 'check' AND result IS NOT NULL;
PRAGMA user_version = 12;
";

const VERSION_13: &str = "
CREATE VIEW child AS
  SELECT
    unit AS parent,
    json_extract(result, '$.unit') AS unit,
    json_extract(input, '$.key') AS key,
    attempt,
    ended_at AS filed_at,
    id AS effect
  FROM effect
  WHERE kind = 'add_unit' AND result IS NOT NULL AND json_extract(result, '$.filed') = 1;
PRAGMA user_version = 13;
";

const VERSION_14: &str = "
CREATE TABLE probe (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL CHECK (length(name) > 0 AND name NOT GLOB '*[^a-z0-9-]*' AND name NOT GLOB '-*'),
  arg TEXT NOT NULL CHECK (length(arg) > 0),
  checked_at INTEGER,
  error TEXT CHECK (error IS NULL OR length(error) > 0),
  met_at INTEGER,
  detail TEXT,
  UNIQUE (name, arg),
  CHECK ((met_at IS NULL) = (detail IS NULL)),
  CHECK (error IS NULL OR (checked_at IS NOT NULL AND met_at IS NULL)),
  CHECK (met_at IS NULL OR checked_at = met_at)
) STRICT;
CREATE TRIGGER probe_stays_met BEFORE UPDATE ON probe
WHEN OLD.met_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a met probe stays met: a wait on it resolves once, so it is never run or changed again');
END;
CREATE TRIGGER probe_keeps_what_it_asks BEFORE UPDATE OF id, name, arg ON probe
BEGIN
  SELECT RAISE(ABORT, 'a probe keeps its name and argument: needs and waits name it by them');
END;
CREATE TABLE need_on_anything (
  id INTEGER PRIMARY KEY,
  unit INTEGER NOT NULL REFERENCES unit(id),
  on_unit INTEGER REFERENCES unit(id),
  on_question INTEGER REFERENCES question(id),
  on_probe INTEGER REFERENCES probe(id),
  after INTEGER,
  CHECK ((on_unit IS NOT NULL) + (on_question IS NOT NULL) + (on_probe IS NOT NULL) + (after IS NOT NULL) = 1),
  CHECK (on_unit IS NULL OR on_unit != unit),
  UNIQUE (unit, on_unit),
  UNIQUE (unit, on_question),
  UNIQUE (unit, on_probe),
  UNIQUE (unit, after)
) STRICT;
INSERT INTO need_on_anything (id, unit, on_unit, on_question) SELECT id, unit, on_unit, on_question FROM need;
DROP VIEW unmet_need;
DROP TABLE need;
ALTER TABLE need_on_anything RENAME TO need;
CREATE INDEX need_on_unit ON need(on_unit);
CREATE INDEX need_on_question ON need(on_question);
CREATE INDEX need_on_probe ON need(on_probe);
CREATE VIEW unmet_need AS
  SELECT need.id, need.unit, need.on_unit, need.on_question, need.on_probe FROM need
  LEFT JOIN unit AS needed ON needed.id = need.on_unit
  LEFT JOIN question ON question.id = need.on_question
  LEFT JOIN probe ON probe.id = need.on_probe
  WHERE (need.on_unit IS NOT NULL AND needed.state != 'done')
     OR (need.on_question IS NOT NULL AND question.resolved_at IS NULL)
     OR (need.on_probe IS NOT NULL AND probe.met_at IS NULL);
PRAGMA user_version = 14;
";

const VERSION_15: &str = "
CREATE TABLE asked (
  effect INTEGER NOT NULL REFERENCES effect(id),
  question INTEGER NOT NULL REFERENCES question(id),
  PRIMARY KEY (effect, question)
) STRICT;
CREATE TRIGGER asked_stays_asked BEFORE UPDATE ON asked
BEGIN
  SELECT RAISE(ABORT, 'a session that asked a question stays its asker: the session''s needs are read from these rows');
END;
CREATE TRIGGER asked_is_kept BEFORE DELETE ON asked
BEGIN
  SELECT RAISE(ABORT, 'a session that asked a question stays its asker: the session''s needs are read from these rows');
END;
PRAGMA user_version = 15;
";

const VERSION_16: &str = "
ALTER TABLE submission ADD COLUMN job INTEGER REFERENCES job(id)
  CHECK ((outcome = 'waits') = (job IS NOT NULL));
PRAGMA user_version = 16;
";

const VERSION_17: &str = "
ALTER TABLE run ADD COLUMN lane_kinds TEXT NOT NULL DEFAULT '[]'
  CHECK (json_valid(lane_kinds) AND json_type(lane_kinds) = 'array');
PRAGMA user_version = 17;
";

const VERSION_18: &str = "
CREATE TABLE fence (
  unit INTEGER PRIMARY KEY REFERENCES unit(id),
  repo TEXT NOT NULL CHECK (length(repo) > 0),
  issue INTEGER NOT NULL CHECK (issue > 0),
  claim TEXT NOT NULL CHECK (length(claim) = 40 OR length(claim) = 64),
  pull_request INTEGER CHECK (pull_request > 0),
  url TEXT,
  at INTEGER NOT NULL,
  CHECK ((pull_request IS NULL) = (url IS NULL))
) STRICT;
CREATE TRIGGER fence_keeps_its_claim BEFORE UPDATE OF claim, repo, issue ON fence
BEGIN
  SELECT RAISE(ABORT, 'a fence keeps the claim commit it was pushed with: the branch is held by the history that commit is in');
END;
PRAGMA user_version = 18;
";

const VERSION_19: &str = "
CREATE TABLE branch (
  unit INTEGER PRIMARY KEY REFERENCES unit(id),
  name TEXT NOT NULL CHECK (name GLOB 'wf/?*')
) STRICT;
CREATE INDEX branch_by_name ON branch(name);
CREATE TRIGGER branch_keeps_its_name BEFORE UPDATE ON branch
BEGIN
  SELECT RAISE(ABORT, 'a unit keeps the branch name it was added with: every work tree and the remote know it by that name');
END;
INSERT INTO branch (unit, name) SELECT id, 'wf/unit-' || id FROM unit;
PRAGMA user_version = 19;
";

const VERSION_20: &str = "
ALTER TABLE submission ADD COLUMN acted_on TEXT CHECK (acted_on IN ('grace_stop', 'result'));
CREATE TRIGGER submission_once_acted_on_stays BEFORE UPDATE OF outcome, report, job ON submission
  WHEN OLD.acted_on IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'the lane has acted on this submission: a second submit is refused before it reaches this row');
END;
PRAGMA user_version = 20;
";

const VERSION_21: &str = "
DROP TRIGGER fence_keeps_its_claim;
CREATE TRIGGER fence_keeps_its_issue BEFORE UPDATE OF repo, issue ON fence
BEGIN
  SELECT RAISE(ABORT, 'a fence keeps the issue it was taken for: take the other issue as a unit of its own');
END;
CREATE TRIGGER fence_keeps_its_claim BEFORE UPDATE OF claim ON fence
WHEN OLD.pull_request IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a fence with a pull request keeps the claim commit it was pushed with: the branch is held by the history that commit is in, and only a takeover before the draft opens dates the claim again');
END;
PRAGMA user_version = 21;
";

const VERSION_22: &str = "
CREATE TABLE lane_wait (
  id INTEGER PRIMARY KEY,
  holder TEXT NOT NULL CHECK (length(holder) > 0),
  waits_on TEXT NOT NULL CHECK (waits_on IN ('room', 'usage')),
  unit INTEGER REFERENCES unit(id),
  attempt INTEGER CHECK (attempt > 0),
  memory INTEGER CHECK (memory > 0),
  slots TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(slots) AND json_type(slots) = 'array'),
  until INTEGER,
  why TEXT NOT NULL CHECK (length(why) > 0),
  started_at INTEGER NOT NULL,
  ended_at INTEGER CHECK (ended_at IS NULL OR ended_at >= started_at),
  CHECK ((waits_on = 'room') = (unit IS NOT NULL AND attempt IS NOT NULL)),
  CHECK ((waits_on = 'usage') = (until IS NOT NULL)),
  CHECK (waits_on = 'room' OR (memory IS NULL AND slots = '[]'))
) STRICT;
CREATE UNIQUE INDEX lane_wait_one_open ON lane_wait(holder, waits_on) WHERE ended_at IS NULL;
CREATE INDEX lane_wait_by_start ON lane_wait(started_at);
CREATE TRIGGER lane_wait_ends_once BEFORE UPDATE ON lane_wait
WHEN OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'an ended wait is never changed: a lane that waits again opens a new row');
END;
CREATE TRIGGER lane_wait_keeps_what_it_waits_for BEFORE UPDATE OF holder, waits_on, unit, attempt, until, started_at ON lane_wait
BEGIN
  SELECT RAISE(ABORT, 'a wait keeps who waits, on what, and since when: end it and open a new row for a different wait');
END;
CREATE TRIGGER lane_wait_usage_keeps_its_why BEFORE UPDATE OF why ON lane_wait
WHEN OLD.waits_on = 'usage'
BEGIN
  SELECT RAISE(ABORT, 'news tells a usage pause from its row as written: end it and open a new row for a different pause');
END;
PRAGMA user_version = 22;
";

const VERSION_23: &str = "
DROP VIEW check_run;
CREATE VIEW check_run AS
  SELECT
    COALESCE(json_extract(result, '$.check'), json_extract(input, '$.name')) AS check_name,
    json_extract(input, '$.commit') AS commit_id,
    json_extract(result, '$.tree') AS tree_id,
    json_extract(result, '$.verdict') AS verdict,
    unit,
    attempt,
    ended_at,
    id AS effect,
    json_extract(result, '$.key') AS key,
    json_extract(result, '$.reused_from') AS reused_from
  FROM effect
  WHERE kind = 'check' AND result IS NOT NULL;
PRAGMA user_version = 23;
";

const VERSION_24: &str = "
ALTER TABLE effect ADD COLUMN build TEXT
  CHECK (build IS NULL OR (length(build) = 64 AND build NOT GLOB '*[^0-9a-f]*'));
CREATE TRIGGER effect_keeps_its_build BEFORE UPDATE OF build ON effect
BEGIN
  SELECT RAISE(ABORT, 'a step keeps the build that began it: a later build replays it against that build, and a row is never rewritten');
END;
ALTER TABLE attempt_not_counted ADD COLUMN build TEXT
  CHECK (build IS NULL OR (length(build) = 64 AND build NOT GLOB '*[^0-9a-f]*'));
CREATE TRIGGER attempt_not_counted_keeps_its_build BEFORE UPDATE OF build ON attempt_not_counted
BEGIN
  SELECT RAISE(ABORT, 'an attempt handed back for another build''s journal keeps the build that handed it back: the next hand-back reads it to tell a mixed fleet');
END;
PRAGMA user_version = 24;
";

const VERSION_25: &str = "
ALTER TABLE candidate ADD COLUMN scope TEXT CHECK (scope IS NULL OR length(scope) > 0);
CREATE TRIGGER candidate_keeps_its_scope BEFORE UPDATE OF scope ON candidate
BEGIN
  SELECT RAISE(ABORT, 'a candidate keeps the scope it was checked under: hand off a new candidate to check it under another');
END;
PRAGMA user_version = 25;
";

const VERSION_26: &str = "
CREATE TABLE branch_turn (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  branch TEXT NOT NULL CHECK (length(branch) > 0),
  lander TEXT CHECK (lander IS NULL OR length(lander) > 0),
  alone INTEGER NOT NULL CHECK (alone IN (0, 1)),
  unit INTEGER NOT NULL REFERENCES unit(id),
  candidate INTEGER NOT NULL REFERENCES candidate(id),
  asked_at INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX branch_turn_one_per_lander ON branch_turn(branch, coalesce(lander, ''));
CREATE TRIGGER branch_turn_is_for_its_units_candidate BEFORE INSERT ON branch_turn
WHEN NOT EXISTS (SELECT 1 FROM candidate WHERE id = NEW.candidate AND unit = NEW.unit)
BEGIN
  SELECT RAISE(ABORT, 'a turn on the branch is asked for a candidate of the unit it names: pass the candidate the lander took with the unit');
END;
CREATE TRIGGER branch_turn_keeps_its_place BEFORE UPDATE ON branch_turn
BEGIN
  SELECT RAISE(ABORT, 'a turn on the branch keeps its place and what it is for: give it back and ask for a new one');
END;
CREATE TABLE scope_seat (
  scope TEXT PRIMARY KEY CHECK (length(scope) > 0 AND scope != 'shared'),
  seat INTEGER NOT NULL UNIQUE CHECK (seat >= 1000000)
) STRICT;
CREATE TRIGGER scope_seat_is_kept BEFORE UPDATE ON scope_seat
BEGIN
  SELECT RAISE(ABORT, 'a scope keeps the seat it was given, so the runs and news of its lander stay its own: name a new scope for a new seat');
END;
CREATE TRIGGER scope_seat_is_never_given_back BEFORE DELETE ON scope_seat
BEGIN
  SELECT RAISE(ABORT, 'the seat of a scope is never given back, so the lander of no other scope is ever told by it');
END;
PRAGMA user_version = 26;
";

const VERSION_27: &str = "
ALTER TABLE run ADD COLUMN build TEXT
  CHECK (build IS NULL OR (length(build) = 64 AND build NOT GLOB '*[^0-9a-f]*'));
ALTER TABLE run ADD COLUMN build_at INTEGER
  CHECK ((build IS NULL) = (build_at IS NULL) AND (build_at IS NULL OR build_at >= started_at));
PRAGMA user_version = 27;
";

const VERSION_28: &str = "
CREATE TABLE build_entry (
  id INTEGER PRIMARY KEY,
  key TEXT NOT NULL UNIQUE CHECK (length(key) = 64),
  state TEXT NOT NULL CHECK (state IN ('absent', 'building', 'published')),
  builder INTEGER REFERENCES effect(id),
  used_at INTEGER,
  CHECK ((state = 'absent') = (builder IS NULL)),
  CHECK ((state = 'published') = (used_at IS NOT NULL))
) STRICT;
CREATE INDEX build_entry_by_use ON build_entry(state, used_at);
CREATE INDEX build_entry_by_builder ON build_entry(builder) WHERE builder IS NOT NULL;
CREATE TRIGGER build_entry_keeps_its_key BEFORE UPDATE OF key ON build_entry
BEGIN
  SELECT RAISE(ABORT, 'a build entry keeps its key: a different key is a different entry');
END;
PRAGMA user_version = 28;
";

const VERSION_29: &str = "
CREATE TABLE lane_wait_with_builds (
  id INTEGER PRIMARY KEY,
  holder TEXT NOT NULL CHECK (length(holder) > 0),
  waits_on TEXT NOT NULL CHECK (waits_on IN ('room', 'usage', 'build')),
  unit INTEGER REFERENCES unit(id),
  attempt INTEGER CHECK (attempt > 0),
  memory INTEGER CHECK (memory > 0),
  slots TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(slots) AND json_type(slots) = 'array'),
  until INTEGER,
  why TEXT NOT NULL CHECK (length(why) > 0),
  started_at INTEGER NOT NULL,
  ended_at INTEGER CHECK (ended_at IS NULL OR ended_at >= started_at),
  CHECK ((waits_on IN ('room', 'build')) = (unit IS NOT NULL AND attempt IS NOT NULL)),
  CHECK ((waits_on = 'usage') = (until IS NOT NULL)),
  CHECK (waits_on = 'room' OR (memory IS NULL AND slots = '[]'))
) STRICT;
INSERT INTO lane_wait_with_builds SELECT * FROM lane_wait;
DROP TABLE lane_wait;
ALTER TABLE lane_wait_with_builds RENAME TO lane_wait;
CREATE UNIQUE INDEX lane_wait_one_open ON lane_wait(holder, waits_on) WHERE ended_at IS NULL;
CREATE INDEX lane_wait_by_start ON lane_wait(started_at);
CREATE TRIGGER lane_wait_ends_once BEFORE UPDATE ON lane_wait
WHEN OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'an ended wait is never changed: a lane that waits again opens a new row');
END;
CREATE TRIGGER lane_wait_keeps_what_it_waits_for BEFORE UPDATE OF holder, waits_on, unit, attempt, until, started_at ON lane_wait
BEGIN
  SELECT RAISE(ABORT, 'a wait keeps who waits, on what, and since when: end it and open a new row for a different wait');
END;
CREATE TRIGGER lane_wait_usage_keeps_its_why BEFORE UPDATE OF why ON lane_wait
WHEN OLD.waits_on = 'usage'
BEGIN
  SELECT RAISE(ABORT, 'news tells a usage pause from its row as written: end it and open a new row for a different pause');
END;
PRAGMA user_version = 29;
";

const VERSION_30: &str = "
ALTER TABLE job ADD COLUMN seen TEXT;
CREATE TABLE job_memory (
  job INTEGER NOT NULL REFERENCES job(id),
  minute INTEGER NOT NULL,
  most INTEGER NOT NULL CHECK (most >= 0),
  PRIMARY KEY (job, minute)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 30;
";

const VERSION_31: &str = "
ALTER TABLE probe ADD COLUMN why TEXT CHECK (why IS NULL OR (met_at IS NULL AND error IS NULL AND length(why) > 0));
PRAGMA user_version = 31;
";

const VERSION_32: &str = "
CREATE TABLE build_entry_written_by_a_step_or_a_process (
  id INTEGER PRIMARY KEY,
  key TEXT NOT NULL UNIQUE CHECK (length(key) = 64),
  state TEXT NOT NULL CHECK (state IN ('absent', 'building', 'published')),
  builder INTEGER REFERENCES effect(id),
  used_at INTEGER,
  writer TEXT CHECK (writer IS NULL OR (json_valid(writer) AND json_type(writer) = 'object')),
  name TEXT CHECK (name IS NULL OR length(name) > 0),
  inputs TEXT CHECK (inputs IS NULL OR (json_valid(inputs) AND json_type(inputs) = 'object')),
  CHECK ((state = 'absent') = (builder IS NULL AND writer IS NULL)),
  CHECK (builder IS NULL OR writer IS NULL),
  CHECK ((state = 'published') = (used_at IS NOT NULL)),
  CHECK ((name IS NULL) = (inputs IS NULL))
) STRICT;
INSERT INTO build_entry_written_by_a_step_or_a_process (id, key, state, builder, used_at)
  SELECT id, key, state, builder, used_at FROM build_entry;
DROP TABLE build_entry;
ALTER TABLE build_entry_written_by_a_step_or_a_process RENAME TO build_entry;
CREATE INDEX build_entry_by_use ON build_entry(state, used_at);
CREATE INDEX build_entry_by_builder ON build_entry(builder) WHERE builder IS NOT NULL;
CREATE INDEX build_entry_by_name ON build_entry(name, id) WHERE name IS NOT NULL;
CREATE TRIGGER build_entry_keeps_its_key BEFORE UPDATE OF key ON build_entry
BEGIN
  SELECT RAISE(ABORT, 'a build entry keeps its key: a different key is a different entry');
END;
CREATE TRIGGER build_entry_keeps_its_inputs BEFORE UPDATE OF name, inputs ON build_entry
WHEN OLD.inputs IS NOT NULL AND (NEW.name IS NOT OLD.name OR NEW.inputs IS NOT OLD.inputs)
BEGIN
  SELECT RAISE(ABORT, 'an entry keeps the name and inputs its key was made from: different inputs make a different key');
END;
PRAGMA user_version = 32;
";

const VERSION_33: &str = "
DROP TRIGGER build_entry_keeps_its_key;
DROP TRIGGER build_entry_keeps_its_inputs;
DROP INDEX build_entry_by_use;
DROP INDEX build_entry_by_builder;
DROP INDEX build_entry_by_name;
ALTER TABLE build_entry RENAME TO cache_entry;
CREATE INDEX cache_entry_by_use ON cache_entry(state, used_at);
CREATE INDEX cache_entry_by_builder ON cache_entry(builder) WHERE builder IS NOT NULL;
CREATE INDEX cache_entry_by_name ON cache_entry(name, id) WHERE name IS NOT NULL;
CREATE TRIGGER cache_entry_keeps_its_key BEFORE UPDATE OF key ON cache_entry
BEGIN
  SELECT RAISE(ABORT, 'a cache entry keeps its key: a different key is a different entry');
END;
CREATE TRIGGER cache_entry_keeps_its_inputs BEFORE UPDATE OF name, inputs ON cache_entry
WHEN OLD.inputs IS NOT NULL AND (NEW.name IS NOT OLD.name OR NEW.inputs IS NOT OLD.inputs)
BEGIN
  SELECT RAISE(ABORT, 'an entry keeps the name and inputs its key was made from: different inputs make a different key');
END;
PRAGMA user_version = 33;
";

const VERSION_34: &str = "
CREATE TABLE session_check_tree (
  job INTEGER PRIMARY KEY REFERENCES job(id),
  unit INTEGER NOT NULL REFERENCES unit(id),
  check_name TEXT NOT NULL CHECK (length(check_name) > 0),
  command TEXT NOT NULL CHECK (json_valid(command) AND json_type(command) = 'array'),
  time_limit_ms INTEGER NOT NULL CHECK (time_limit_ms > 0),
  memory_max INTEGER CHECK (memory_max IS NULL OR memory_max > 0),
  started_on TEXT NOT NULL CHECK (length(started_on) >= 40),
  passed_on TEXT CHECK (passed_on IS NULL OR passed_on = started_on)
) STRICT;
CREATE INDEX session_check_tree_passed ON session_check_tree(unit, passed_on) WHERE passed_on IS NOT NULL;
CREATE TRIGGER session_check_tree_keeps_its_run BEFORE UPDATE OF job, unit, check_name, command, time_limit_ms, memory_max, started_on ON session_check_tree
BEGIN
  SELECT RAISE(ABORT, 'a session check run keeps the tree it started on: a new run is a new row');
END;
CREATE TRIGGER session_check_tree_passes_once BEFORE UPDATE OF passed_on ON session_check_tree
WHEN OLD.passed_on IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a session check run passes once: its pass is never rewritten');
END;
DROP VIEW check_run;
CREATE VIEW check_run AS
  SELECT
    COALESCE(json_extract(result, '$.check'), json_extract(input, '$.name')) AS check_name,
    json_extract(input, '$.commit') AS commit_id,
    json_extract(result, '$.tree') AS tree_id,
    json_extract(result, '$.verdict') AS verdict,
    unit,
    attempt,
    ended_at,
    id AS effect,
    json_extract(result, '$.key') AS key,
    json_extract(result, '$.reused_from') AS reused_from,
    json_extract(result, '$.reused_session_run') AS reused_session_run
  FROM effect
  WHERE kind = 'check' AND result IS NOT NULL;
PRAGMA user_version = 34;
";

const VERSION_35: &str = "
CREATE TABLE draft_close (
  unit INTEGER PRIMARY KEY REFERENCES fence(unit),
  claim TEXT NOT NULL CHECK (length(claim) IN (40, 64)),
  pull_request INTEGER NOT NULL CHECK (pull_request > 0),
  url TEXT NOT NULL,
  note TEXT NOT NULL,
  retry_after INTEGER NOT NULL
) STRICT;
PRAGMA user_version = 35;
";

pub fn schema_with(migration: &str) -> Result<i64, Error> {
    Ok(version_after(up_to(migration)?))
}

fn up_to(last: &str) -> Result<&'static [Migration], Error> {
    let at = MIGRATIONS
        .iter()
        .position(|migration| migration.name == last)
        .ok_or_else(|| {
            rusqlite::Error::InvalidParameterName(format!(
                "{last}: name an entry of MIGRATIONS in crates/store/src/schema.rs"
            ))
        })?;
    Ok(&MIGRATIONS[..=at])
}

#[cfg(any(test, feature = "older-stores"))]
pub fn newest_migration_but_one() -> &'static str {
    MIGRATIONS[MIGRATIONS.len() - 2].name
}

#[cfg(any(test, feature = "older-stores"))]
pub fn create_as_of(path: &Path, id: Uuid, last: &str) -> Result<(), Error> {
    let mut conn = writer(path, OpenFlags::default(), System::HERE)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    apply_after(&tx, 0, up_to(last)?, id)?;
    tx.commit()?;
    Ok(())
}

#[cfg(any(test, feature = "older-stores"))]
pub fn rewrite_as_of(path: &Path, last: &str) -> Result<(), Error> {
    let migrations = up_to(last)?;
    let copies = path.with_extension(format!("before-{last}-{}", Uuid::now_v7()));
    let mut conn = writer(path, OpenFlags::default(), System::HERE)?;
    conn.pragma_update(None, "foreign_keys", false)?;
    conn.execute("VACUUM INTO ?1", [copies.to_string_lossy()])?;
    conn.execute("ATTACH ?1 AS newer", [copies.to_string_lossy()])?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let read = |sql: &str| -> Result<Vec<String>, rusqlite::Error> {
        tx.prepare(sql)?.query_map([], |row| row.get(0))?.collect()
    };
    for drop in read(
        "SELECT 'DROP ' || type || ' main.' || name FROM main.sqlite_schema
         WHERE type IN ('view', 'trigger', 'table') AND name NOT LIKE 'sqlite_%'
         ORDER BY type = 'table', type = 'view'",
    )? {
        tx.execute_batch(&drop)?;
    }
    apply_after(&tx, 0, migrations, Uuid::nil())?;
    let triggers = read("SELECT sql FROM main.sqlite_schema WHERE type = 'trigger'")?;
    for drop in
        read("SELECT 'DROP TRIGGER main.' || name FROM main.sqlite_schema WHERE type = 'trigger'")?
    {
        tx.execute_batch(&drop)?;
    }
    for copy in read(
        "SELECT 'INSERT OR REPLACE INTO main.' || name || ' (' || columns || ') SELECT ' || columns || ' FROM newer.' || name
         FROM (
           SELECT older.name, (
             SELECT group_concat(name, ', ') FROM pragma_table_info(older.name, 'main')
             WHERE name IN (SELECT name FROM pragma_table_info(older.name, 'newer'))
           ) AS columns
           FROM main.sqlite_schema AS older
           JOIN newer.sqlite_schema AS kept ON kept.type = 'table' AND kept.name = older.name
           WHERE older.type = 'table' AND older.name NOT LIKE 'sqlite_%'
         )",
    )? {
        tx.execute_batch(&copy)?;
    }
    for trigger in triggers {
        tx.execute_batch(&trigger)?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(any(test, feature = "older-stores"))]
struct NewStore {
    bytes: Vec<u8>,
    ids_at: Vec<usize>,
    branch_tags_at: Vec<usize>,
}

#[cfg(any(test, feature = "older-stores"))]
impl NewStore {
    fn migrated_at(path: &Path) -> Result<NewStore, Error> {
        let (conn, ..) = open(path, Uuid::nil(), OpenRun::KeepsItsSchema)?;
        let branch_tag: String = conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [BRANCH_TAG_KEY],
            |row| row.get(0),
        )?;
        conn.close().map_err(|(_, error)| error)?;
        let bytes = std::fs::read(path).map_err(|source| Error::Io {
            what: "read a new store beside",
            path: path.to_path_buf(),
            source,
        })?;
        let values_of = |key: &str, value: &str| -> Vec<usize> {
            let row = format!("{key}{value}").into_bytes();
            bytes
                .windows(row.len())
                .enumerate()
                .filter_map(|(at, window)| (window == row).then_some(at + key.len()))
                .collect()
        };
        Ok(NewStore {
            ids_at: values_of(STORE_ID_KEY, &Uuid::nil().to_string()),
            branch_tags_at: values_of(BRANCH_TAG_KEY, &branch_tag),
            bytes,
        })
    }

    fn with_an_id_and_a_tag_of_its_own(&self, id: Uuid) -> Vec<u8> {
        let mut bytes = self.bytes.clone();
        let mut write = |places: &[usize], value: &str| {
            for at in places {
                bytes[*at..at + value.len()].copy_from_slice(value.as_bytes());
            }
        };
        write(&self.ids_at, &id.to_string());
        let random = Uuid::now_v7().simple().to_string();
        let digits = usize::try_from(BRANCH_TAG_BYTES).unwrap_or_default() * 2;
        write(&self.branch_tags_at, &random[random.len() - digits..]);
        bytes
    }
}

#[cfg(any(test, feature = "older-stores"))]
pub fn copy_a_new_store_to(path: &Path, id: Uuid) -> Result<(), Error> {
    static MIGRATED_ONCE: std::sync::OnceLock<NewStore> = std::sync::OnceLock::new();
    static MIGRATES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let failed = |what: &'static str| {
        move |source: std::io::Error| Error::Io {
            what,
            path: path.to_path_buf(),
            source,
        }
    };
    if path.exists() {
        return Ok(());
    }
    let beside = path.with_extension(format!("new-{}", Uuid::now_v7()));
    let new = match MIGRATED_ONCE.get() {
        Some(new) => new,
        None => {
            let _alone = MIGRATES.lock().unwrap_or_else(|held| held.into_inner());
            match MIGRATED_ONCE.get() {
                Some(new) => new,
                None => {
                    let new = NewStore::migrated_at(&beside)?;
                    MIGRATED_ONCE.get_or_init(|| new)
                }
            }
        }
    };
    std::fs::write(&beside, new.with_an_id_and_a_tag_of_its_own(id))
        .map_err(failed("write a new store beside"))?;
    let linked = std::fs::hard_link(&beside, path);
    std::fs::remove_file(&beside).map_err(failed("remove the copy beside"))?;
    match linked {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
            Err(failed("put a new store at")(error))
        }
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenRun {
    KeepsItsSchema,
    IsMoved,
}

pub type BeforeTheMove<'a> = &'a mut dyn FnMut(&Transaction<'_>, i64) -> Result<(), Error>;

pub fn open(
    path: &Path,
    id_if_new: Uuid,
    open_run: OpenRun,
) -> Result<(Connection, Uuid, bool), Error> {
    open_after(path, id_if_new, open_run, &mut |_, _| Ok(()))
}

pub fn open_after(
    path: &Path,
    id_if_new: Uuid,
    open_run: OpenRun,
    before: BeforeTheMove<'_>,
) -> Result<(Connection, Uuid, bool), Error> {
    let tries = OPEN_RETRIED_FOR.as_millis() / OPEN_RETRY.as_millis();
    let mut tried = 0;
    loop {
        match open_once(path, id_if_new, open_run, before, System::HERE) {
            Err(Error::Sqlite(error))
                if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && tried < tries
                    && !os::has_waited_long_enough() =>
            {
                tried += 1;
                os::wait_while_busy(OPEN_RETRY);
            }
            opened => return opened,
        }
    }
}

pub const RUNNING_BUILD: &str = "CREATE TEMP TABLE running_build (told TEXT NOT NULL)";

fn writer(path: &Path, flags: OpenFlags, system: System) -> Result<Connection, Error> {
    let mut conn = Connection::open_with_flags(path, flags)?;
    conn.busy_handler(Some(os::retry_while_busy))?;
    if system == System::MacOs {
        conn.pragma_update(None, "fullfsync", true)?;
    }
    Ok(conn)
}

pub fn open_to_write(path: &Path) -> Result<Connection, Error> {
    writer(path, OpenFlags::SQLITE_OPEN_READ_WRITE, System::HERE)
}

fn open_once(
    path: &Path,
    id_if_new: Uuid,
    open_run: OpenRun,
    before: BeforeTheMove<'_>,
    system: System,
) -> Result<(Connection, Uuid, bool), Error> {
    let mut conn = writer(path, OpenFlags::default(), system)?;
    set_up(&mut conn, id_if_new, open_run, before).map(|(id, migrated)| (conn, id, migrated))
}

pub fn open_with_no_shared_index(path: &Path) -> Result<(Connection, Uuid, bool), Error> {
    let mut conn = writer(path, OpenFlags::default(), System::HERE)?;
    conn.pragma_update_and_check(None, "locking_mode", "EXCLUSIVE", |_| Ok(()))?;
    set_up(
        &mut conn,
        Uuid::nil(),
        OpenRun::KeepsItsSchema,
        &mut |_, _| Ok(()),
    )
    .map(|(id, migrated)| (conn, id, migrated))
}

pub fn too_new(conn: &Connection, found: i64, supported: i64) -> Error {
    let recorded = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [SCHEMA_REV_KEY],
            |row| row.get::<_, String>(0),
        )
        .unwrap_or_default();
    let revision = recorded
        .strip_prefix(&format!("{found}:"))
        .unwrap_or_default();
    Error::SchemaTooNew {
        found,
        supported,
        install: crate::install_wf(revision),
    }
}

fn set_up(
    conn: &mut Connection,
    id_if_new: Uuid,
    open_run: OpenRun,
    before: BeforeTheMove<'_>,
) -> Result<(Uuid, bool), Error> {
    crate::keep_statements_prepared(conn)?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    let (id, migrated) = migrate_after(conn, id_if_new, MIGRATIONS, open_run, before)?;
    conn.execute_batch(RUNNING_BUILD)?;
    Ok((id, migrated))
}

const VERSION_36: &str = "
ALTER TABLE effect ADD COLUMN session_start TEXT CHECK (session_start IS NULL OR json_valid(session_start));
PRAGMA user_version = 36;
";

const VERSION_37: &str = "
ALTER TABLE run ADD COLUMN build_schema INTEGER CHECK (build_schema IS NULL OR build_schema > 0);
PRAGMA user_version = 37;
";

const VERSION_38: &str = "
DROP TRIGGER branch_keeps_its_name;
CREATE TRIGGER branch_keeps_its_name_once_claimed BEFORE UPDATE ON branch
  WHEN NEW.unit != OLD.unit
    OR EXISTS (SELECT 1 FROM unit WHERE id = OLD.unit AND (attempt > 0 OR state != 'queued'))
    OR EXISTS (SELECT 1 FROM fence WHERE unit = OLD.unit)
BEGIN
  SELECT RAISE(ABORT, 'a unit keeps the branch name it was claimed under: every work tree and the remote know it by that name, so only a queued unit never claimed is named again');
END;
PRAGMA user_version = 38;
";

type Step = fn(&Transaction<'_>, Uuid) -> Result<(), Error>;

#[derive(Clone, Copy)]
struct Migration {
    name: &'static str,
    sql: &'static str,
    then: Option<Step>,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        name: "first_tables",
        sql: VERSION_1,
        then: Some(keep_the_store_id),
    },
    Migration {
        name: "candidate",
        sql: VERSION_2,
        then: None,
    },
    Migration {
        name: "effect_ends_once",
        sql: VERSION_3,
        then: None,
    },
    Migration {
        name: "gates_and_needs",
        sql: VERSION_4,
        then: None,
    },
    Migration {
        name: "where_a_unit_starts",
        sql: VERSION_5,
        then: None,
    },
    Migration {
        name: "payload_key_priority_and_labels",
        sql: VERSION_6,
        then: None,
    },
    Migration {
        name: "questions_replace_gates",
        sql: VERSION_7,
        then: None,
    },
    Migration {
        name: "schedule",
        sql: VERSION_8,
        then: None,
    },
    Migration {
        name: "runs",
        sql: VERSION_9,
        then: None,
    },
    Migration {
        name: "check_run_view",
        sql: VERSION_10,
        then: None,
    },
    Migration {
        name: "candidate_broken_base",
        sql: VERSION_11,
        then: None,
    },
    Migration {
        name: "tasks_become_units",
        sql: VERSION_12,
        then: Some(give_the_unit_kind_its_new_default),
    },
    Migration {
        name: "child_view",
        sql: VERSION_13,
        then: None,
    },
    Migration {
        name: "needs_on_probes_and_times",
        sql: VERSION_14,
        then: None,
    },
    Migration {
        name: "asked",
        sql: VERSION_15,
        then: None,
    },
    Migration {
        name: "submission_job",
        sql: VERSION_16,
        then: None,
    },
    Migration {
        name: "run_lane_kinds",
        sql: VERSION_17,
        then: None,
    },
    Migration {
        name: "fence",
        sql: VERSION_18,
        then: None,
    },
    Migration {
        name: "branch_names",
        sql: VERSION_19,
        then: Some(give_the_store_its_branch_tag),
    },
    Migration {
        name: "submission_acted_on",
        sql: VERSION_20,
        then: None,
    },
    Migration {
        name: "fence_claim_kept_once_it_has_a_pull_request",
        sql: VERSION_21,
        then: None,
    },
    Migration {
        name: "lane_wait",
        sql: VERSION_22,
        then: None,
    },
    Migration {
        name: "check_run_key_and_reuse",
        sql: VERSION_23,
        then: None,
    },
    Migration {
        name: "step_build",
        sql: VERSION_24,
        then: None,
    },
    Migration {
        name: "candidate_scope",
        sql: VERSION_25,
        then: None,
    },
    Migration {
        name: "branch_turns_and_scope_seats",
        sql: VERSION_26,
        then: None,
    },
    Migration {
        name: "run_build",
        sql: VERSION_27,
        then: None,
    },
    Migration {
        name: "build_entry",
        sql: VERSION_28,
        then: None,
    },
    Migration {
        name: "lane_wait_for_a_build",
        sql: VERSION_29,
        then: None,
    },
    Migration {
        name: "job_memory",
        sql: VERSION_30,
        then: None,
    },
    Migration {
        name: "probe_why",
        sql: VERSION_31,
        then: None,
    },
    Migration {
        name: "build_entry_writer_and_inputs",
        sql: VERSION_32,
        then: None,
    },
    Migration {
        name: "cache_entry",
        sql: VERSION_33,
        then: None,
    },
    Migration {
        name: "session_check_tree",
        sql: VERSION_34,
        then: None,
    },
    Migration {
        name: "draft_close",
        sql: VERSION_35,
        then: None,
    },
    Migration {
        name: "effect_session_start",
        sql: VERSION_36,
        then: None,
    },
    Migration {
        name: "run_build_schema",
        sql: VERSION_37,
        then: None,
    },
    Migration {
        name: "branch_renamed_until_claimed",
        sql: VERSION_38,
        then: None,
    },
    Migration {
        name: "run_stack_lander",
        sql: "ALTER TABLE run ADD COLUMN stack_lander INTEGER NOT NULL DEFAULT 0 CHECK (stack_lander IN (0, 1));",
        then: None,
    },
    Migration {
        name: "flaky_test",
        sql: "
CREATE TABLE flaky_output_read (
  job INTEGER PRIMARY KEY REFERENCES job(id),
  unit INTEGER REFERENCES unit(id),
  at INTEGER NOT NULL
) STRICT;
CREATE TABLE flaky_test (
  job INTEGER NOT NULL REFERENCES flaky_output_read(job),
  test TEXT NOT NULL CHECK (length(test) > 0),
  PRIMARY KEY (job, test)
) STRICT;
",
        then: None,
    },
    Migration {
        name: "session_check_call",
        sql: "
CREATE TABLE session_check_call (
  id INTEGER PRIMARY KEY,
  effect INTEGER NOT NULL REFERENCES effect(id),
  started_at INTEGER NOT NULL,
  until INTEGER NOT NULL CHECK (until >= started_at)
) STRICT;
CREATE INDEX session_check_call_of_session ON session_check_call(effect);
CREATE TRIGGER session_check_call_keeps_its_start BEFORE UPDATE OF effect, started_at ON session_check_call
BEGIN
  SELECT RAISE(ABORT, 'a call for a check keeps its session and its start: only until moves, once the call has answered');
END;
",
        then: None,
    },
    Migration {
        name: "made_like",
        sql: "
CREATE TABLE made_like (
  unit INTEGER PRIMARY KEY REFERENCES unit(id),
  earlier INTEGER NOT NULL REFERENCES unit(id) CHECK (earlier != unit)
) STRICT;
CREATE INDEX made_like_earlier ON made_like(earlier);
",
        then: None,
    },
    Migration {
        name: "undoes",
        sql: "
CREATE TABLE undoes (
  unit INTEGER PRIMARY KEY REFERENCES unit(id),
  undone INTEGER NOT NULL REFERENCES unit(id) CHECK (undone != unit)
) STRICT;
CREATE INDEX undoes_undone ON undoes(undone);
",
        then: None,
    },
    Migration {
        name: "run_environment",
        sql: "
ALTER TABLE run ADD COLUMN environment TEXT
  CHECK (environment IS NULL OR (length(environment) = 64 AND environment NOT GLOB '*[^0-9a-f]*'));
ALTER TABLE run ADD COLUMN environment_at INTEGER
  CHECK ((environment IS NULL) = (environment_at IS NULL) AND (environment_at IS NULL OR environment_at >= started_at));
",
        then: None,
    },
    Migration {
        name: "opened_session",
        sql: "
CREATE TABLE opened_session (
  id INTEGER PRIMARY KEY,
  app TEXT NOT NULL CHECK (length(app) > 0),
  session TEXT NOT NULL CHECK (length(session) > 0),
  thread TEXT CHECK (thread IS NULL OR length(thread) > 0),
  checkout TEXT NOT NULL CHECK (length(checkout) > 0),
  state TEXT NOT NULL,
  reached_by TEXT NOT NULL CHECK (reached_by IN ('hooks', 'tools', 'both')),
  started_at INTEGER NOT NULL,
  seen_at INTEGER NOT NULL,
  ended_at INTEGER CHECK ((ended_at IS NOT NULL) = (state = 'ended')),
  pid INTEGER,
  process_started INTEGER CHECK ((process_started IS NULL) = (pid IS NULL)),
  UNIQUE (app, session)
) STRICT;
CREATE INDEX opened_session_open ON opened_session(pid) WHERE state = 'open';
CREATE TRIGGER opened_session_keeps_who_it_is BEFORE UPDATE OF id, app, session, started_at ON opened_session
BEGIN
  SELECT RAISE(ABORT, 'an opened session keeps its app, its id there and its start: a session with another id is a new row');
END;
",
        then: None,
    },
    Migration {
        name: "owner_check_run",
        sql: "
CREATE TABLE owner_check_run (
  job INTEGER PRIMARY KEY REFERENCES job(id),
  session TEXT NOT NULL CHECK (length(session) > 0),
  check_name TEXT NOT NULL CHECK (length(check_name) > 0),
  command TEXT NOT NULL CHECK (json_valid(command) AND json_type(command) = 'array'),
  time_limit_ms INTEGER NOT NULL CHECK (time_limit_ms > 0),
  memory_max INTEGER CHECK (memory_max IS NULL OR memory_max > 0),
  started_on TEXT CHECK (started_on IS NULL OR length(started_on) >= 40),
  verdict TEXT CHECK (verdict IS NULL OR verdict IN ('pass', 'fail', 'no_verdict')),
  ended_on TEXT CHECK (ended_on IS NULL OR (verdict IS NOT NULL AND length(ended_on) >= 40))
) STRICT;
CREATE INDEX owner_check_run_on_files ON owner_check_run(started_on, check_name) WHERE started_on IS NOT NULL;
CREATE TRIGGER owner_check_run_keeps_its_start BEFORE UPDATE OF job, session, check_name, command, time_limit_ms, memory_max, started_on ON owner_check_run
BEGIN
  SELECT RAISE(ABORT, 'a check run keeps what it was started as: a new run is a new row');
END;
CREATE TRIGGER owner_check_run_ends_once BEFORE UPDATE OF verdict, ended_on ON owner_check_run
WHEN OLD.verdict IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a check run ends once: its verdict and the files it ended on are never rewritten');
END;
",
        then: None,
    },
    Migration {
        name: "job_memory_held",
        sql: "ALTER TABLE job_memory ADD COLUMN held INTEGER CHECK (held IS NULL OR held >= 0);",
        then: None,
    },
    Migration {
        name: "job_folder_wait",
        sql: "
CREATE TABLE job_folder_wait (
  id INTEGER PRIMARY KEY,
  job INTEGER NOT NULL REFERENCES job(id),
  folder TEXT NOT NULL CHECK (length(folder) > 0),
  held_by TEXT NOT NULL CHECK (length(held_by) > 0),
  holder INTEGER REFERENCES job(id) CHECK (holder IS NULL OR holder != job),
  started_at INTEGER NOT NULL,
  ended_at INTEGER CHECK (ended_at IS NULL OR ended_at >= started_at)
) STRICT;
CREATE INDEX job_folder_wait_of_job ON job_folder_wait(job);
CREATE UNIQUE INDEX job_folder_wait_one_open ON job_folder_wait(job) WHERE ended_at IS NULL;
CREATE TRIGGER job_folder_wait_ends_once BEFORE UPDATE ON job_folder_wait
  WHEN OLD.ended_at IS NOT NULL OR NEW.job != OLD.job OR NEW.started_at != OLD.started_at
BEGIN
  SELECT RAISE(ABORT, 'a wait for a build folder keeps its job and its start, and ends once: a job that waits again gets a new row');
END;
",
        then: None,
    },
    Migration {
        name: "first_look",
        sql: "
CREATE TABLE first_look (
  id INTEGER PRIMARY KEY,
  opened_session INTEGER NOT NULL REFERENCES opened_session(id),
  work_tree TEXT NOT NULL CHECK (length(work_tree) > 0),
  head TEXT CHECK (head IS NULL OR length(head) > 0),
  looked_at INTEGER NOT NULL,
  may_miss_some INTEGER NOT NULL CHECK (may_miss_some IN (0, 1)),
  UNIQUE (opened_session, work_tree)
) STRICT;
CREATE TABLE found_changed (
  first_look INTEGER NOT NULL REFERENCES first_look(id),
  path BLOB NOT NULL CHECK (length(path) > 0),
  staged INTEGER NOT NULL CHECK (staged IN (0, 1)),
  untracked INTEGER NOT NULL CHECK (untracked IN (0, 1)),
  deleted INTEGER NOT NULL CHECK (deleted IN (0, 1)),
  blob TEXT CHECK (blob IS NULL OR (length(blob) > 0 AND deleted = 0)),
  PRIMARY KEY (first_look, path)
) STRICT, WITHOUT ROWID;
CREATE TRIGGER first_look_is_kept BEFORE UPDATE ON first_look
BEGIN
  SELECT RAISE(ABORT, 'a first look is written once: what a session finds later may be its own work');
END;
CREATE TRIGGER found_changed_is_kept BEFORE UPDATE ON found_changed
BEGIN
  SELECT RAISE(ABORT, 'a first look is written once: what a session finds later may be its own work');
END;
",
        then: None,
    },
    Migration {
        name: "submission_findings",
        sql: "ALTER TABLE submission ADD COLUMN findings TEXT CHECK (findings IS NULL OR (outcome = 'fix' AND json_valid(findings) AND json_type(findings) = 'array'));",
        then: None,
    },
    Migration {
        name: "probe_answer",
        sql: "
CREATE TABLE probe_answer (
  id INTEGER PRIMARY KEY,
  probe INTEGER NOT NULL REFERENCES probe(id),
  at INTEGER NOT NULL,
  why TEXT CHECK (why IS NULL OR length(why) > 0)
) STRICT;
CREATE INDEX probe_answer_of_probe ON probe_answer(probe);
CREATE TRIGGER probe_answer_is_kept BEFORE UPDATE ON probe_answer
BEGIN
  SELECT RAISE(ABORT, 'a probe answer is written once: an answer that differs from the last is a new row');
END;
",
        then: None,
    },
    Migration {
        name: "a_called_off_unit_keeps_its_holder",
        sql: "",
        then: Some(let_a_called_off_unit_keep_its_holder),
    },
    Migration {
        name: "operator_message",
        sql: "
CREATE TABLE operator_message (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL CHECK (length(kind) > 0),
  line TEXT NOT NULL CHECK (length(line) > 0),
  options TEXT NOT NULL CHECK (json_valid(options) AND json_type(options) = 'array'),
  state TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  tries INTEGER NOT NULL DEFAULT 0 CHECK (tries >= 0),
  try_at INTEGER NOT NULL,
  failed_since INTEGER,
  failed_at INTEGER CHECK ((failed_at IS NULL) = (failed_since IS NULL)),
  last_why TEXT CHECK ((last_why IS NULL) = (failed_since IS NULL))
) STRICT;
CREATE INDEX operator_message_not_taken ON operator_message(id) WHERE state != 'taken';
CREATE TRIGGER operator_message_is_kept BEFORE UPDATE OF kind, line, options, created_at ON operator_message
BEGIN
  SELECT RAISE(ABORT, 'a message for the operator keeps what it says: a try that comes again says the same');
END;
",
        then: None,
    },
    Migration {
        name: "run_hours",
        sql: "ALTER TABLE run ADD COLUMN hours TEXT CHECK (hours IS NULL OR hours GLOB '[0-2][0-9]:[0-5][0-9]-[0-2][0-9]:[0-5][0-9]');",
        then: None,
    },
    Migration {
        name: "run_queue_cap",
        sql: "ALTER TABLE run ADD COLUMN queue_cap INTEGER CHECK (queue_cap IS NULL OR queue_cap BETWEEN 1 AND 4294967295);",
        then: None,
    },
    Migration {
        name: "session_used",
        sql: "
CREATE TABLE session_used (
  effect INTEGER PRIMARY KEY REFERENCES effect(id),
  input_tokens INTEGER CHECK (input_tokens IS NULL OR input_tokens >= 0),
  cached_input_tokens INTEGER CHECK (cached_input_tokens IS NULL OR cached_input_tokens >= 0),
  output_tokens INTEGER CHECK (output_tokens IS NULL OR output_tokens >= 0),
  tokens_are_partial INTEGER NOT NULL CHECK (tokens_are_partial IN (0, 1)),
  ran_ms INTEGER NOT NULL CHECK (ran_ms >= 0)
) STRICT;
CREATE TRIGGER session_used_is_kept BEFORE UPDATE ON session_used
BEGIN
  SELECT RAISE(ABORT, 'what a session used is written once, in the transaction that ends its step');
END;
",
        then: None,
    },
    Migration {
        name: "run_moving_to",
        sql: "
ALTER TABLE run ADD COLUMN moving_to TEXT
  CHECK (moving_to IS NULL OR (length(moving_to) = 64 AND moving_to NOT GLOB '*[^0-9a-f]*'));
ALTER TABLE run ADD COLUMN moving_since INTEGER
  CHECK ((moving_to IS NULL) = (moving_since IS NULL) AND (moving_since IS NULL OR moving_since >= started_at));
",
        then: None,
    },
    Migration {
        name: "question_takes_its_default",
        sql: "
ALTER TABLE question ADD COLUMN default_after_ms INTEGER
  CHECK (default_after_ms IS NULL OR (default_after_ms > 0 AND default_option IS NOT NULL));
ALTER TABLE question ADD COLUMN waited_ms INTEGER NOT NULL DEFAULT 0 CHECK (waited_ms >= 0);
CREATE TRIGGER question_waits_no_shorter_than_it_said BEFORE UPDATE OF default_after_ms ON question
WHEN OLD.resolved_at IS NOT NULL
  OR (NEW.default_after_ms IS NOT NULL AND (OLD.default_after_ms IS NULL OR NEW.default_after_ms < OLD.default_after_ms))
BEGIN
  SELECT RAISE(ABORT, 'the time after which an open question takes its default is made longer or taken off, never set later or made shorter');
END;
CREATE TRIGGER question_takes_its_default_once_its_time_is_over BEFORE UPDATE OF resolution, chosen ON question
WHEN NEW.resolution = 'defaulted' AND (
  NEW.default_after_ms IS NULL OR NEW.waited_ms < NEW.default_after_ms OR NEW.chosen IS NOT NEW.default_option
)
BEGIN
  SELECT RAISE(ABORT, 'a question takes only its own default, and only once it waited the time its asker set');
END;
",
        then: Some(let_a_question_take_its_default),
    },
    Migration {
        name: "operator_message_about",
        sql: "
ALTER TABLE operator_message ADD COLUMN about TEXT CHECK (about IS NULL OR json_valid(about));
CREATE TRIGGER operator_message_is_about_the_same BEFORE UPDATE OF about ON operator_message
BEGIN
  SELECT RAISE(ABORT, 'a message for the operator keeps what it is about: whether that was settled is read from the store');
END;
",
        then: None,
    },
    Migration {
        name: "run_until_empty",
        sql: "
ALTER TABLE run ADD COLUMN until_empty INTEGER NOT NULL DEFAULT 0 CHECK (until_empty IN (0, 1));
ALTER TABLE run ADD COLUMN out_of_work_at INTEGER CHECK (out_of_work_at IS NULL OR out_of_work_at IS until);
CREATE TABLE empty_look (
  run INTEGER NOT NULL REFERENCES run(id),
  seat INTEGER NOT NULL,
  at INTEGER NOT NULL,
  claimable TEXT NOT NULL,
  PRIMARY KEY (run, seat)
) STRICT;
ALTER TABLE probe ADD COLUMN goes_on INTEGER NOT NULL DEFAULT 0 CHECK (goes_on IN (0, 1));
",
        then: None,
    },
    Migration {
        name: "probe_answer_nothing_reported",
        sql: "ALTER TABLE probe_answer ADD COLUMN nothing_reported INTEGER NOT NULL DEFAULT 0 CHECK (nothing_reported IN (0, 1));",
        then: None,
    },
    Migration {
        name: "run_finish",
        sql: "
ALTER TABLE run ADD COLUMN finishing_since INTEGER;
ALTER TABLE run ADD COLUMN finish_by INTEGER CHECK (finish_by IS NULL OR finishing_since IS NOT NULL);
ALTER TABLE run ADD COLUMN finished_at INTEGER CHECK (finished_at IS NULL OR (finishing_since IS NOT NULL AND finished_at IS until));
",
        then: None,
    },
    Migration {
        name: "a_unit_requeued_at_work_keeps_its_holder",
        sql: "",
        then: Some(let_a_unit_requeued_at_work_keep_its_holder),
    },
    Migration {
        name: "branch_over_budget",
        sql: "
CREATE TABLE budget_output_read (
  job INTEGER PRIMARY KEY REFERENCES job(id),
  at INTEGER NOT NULL
) STRICT;
CREATE TABLE branch_over_budget (
  job INTEGER NOT NULL REFERENCES budget_output_read(job),
  file TEXT NOT NULL CHECK (length(file) > 0),
  says TEXT NOT NULL,
  PRIMARY KEY (job, file)
) STRICT;
",
        then: None,
    },
    Migration {
        name: "last_look",
        sql: "
CREATE TABLE last_look (
  id INTEGER PRIMARY KEY,
  work_tree TEXT NOT NULL UNIQUE CHECK (length(work_tree) > 0),
  opened_session INTEGER NOT NULL REFERENCES opened_session(id),
  head TEXT CHECK (head IS NULL OR length(head) > 0),
  looked_at INTEGER NOT NULL
) STRICT;
CREATE TABLE left_changed (
  last_look INTEGER NOT NULL REFERENCES last_look(id),
  path BLOB NOT NULL CHECK (length(path) > 0),
  staged INTEGER NOT NULL CHECK (staged IN (0, 1)),
  untracked INTEGER NOT NULL CHECK (untracked IN (0, 1)),
  deleted INTEGER NOT NULL CHECK (deleted IN (0, 1)),
  blob TEXT CHECK (blob IS NULL OR (length(blob) > 0 AND deleted = 0)),
  its INTEGER CHECK (its IS NULL OR its IN (0, 1)),
  PRIMARY KEY (last_look, path)
) STRICT, WITHOUT ROWID;
CREATE TABLE left_job (
  last_look INTEGER NOT NULL REFERENCES last_look(id),
  job INTEGER NOT NULL REFERENCES job(id),
  PRIMARY KEY (last_look, job)
) STRICT, WITHOUT ROWID;
",
        then: None,
    },
    Migration {
        name: "opened_session_parent",
        sql: "ALTER TABLE opened_session ADD COLUMN parent TEXT CHECK (parent IS NULL OR (length(parent) > 0 AND parent != session));",
        then: None,
    },
    Migration {
        name: "probe_needs_a_person",
        sql: "ALTER TABLE probe ADD COLUMN needs_a_person INTEGER NOT NULL DEFAULT 0 CHECK (needs_a_person = 0 OR (needs_a_person = 1 AND goes_on = 0 AND met_at IS NULL));",
        then: None,
    },
    Migration {
        name: "asked_review",
        sql: "
CREATE TABLE asked_review (
  id INTEGER PRIMARY KEY,
  session TEXT NOT NULL CHECK (length(session) > 0),
  change_is_for TEXT NOT NULL CHECK (length(change_is_for) > 0),
  files TEXT NOT NULL CHECK (length(files) >= 40),
  commit_read TEXT NOT NULL CHECK (length(commit_read) >= 40),
  diffed_from TEXT NOT NULL CHECK (length(diffed_from) >= 40),
  copy TEXT NOT NULL UNIQUE CHECK (length(copy) > 0),
  started_at INTEGER NOT NULL,
  job INTEGER UNIQUE REFERENCES job(id),
  state TEXT NOT NULL CHECK (state IN ('reading', 'handed_in', 'counted', 'no_verdict')),
  verdict TEXT CHECK (verdict IS NULL OR verdict IN ('pass', 'fix')),
  said TEXT,
  handed_in_at INTEGER,
  why TEXT CHECK (why IS NULL OR length(why) > 0),
  ended_at INTEGER,
  told_at INTEGER,
  CHECK ((verdict IS NOT NULL) = (state IN ('handed_in', 'counted'))),
  CHECK ((verdict IS NULL) = (said IS NULL) AND (verdict IS NULL) = (handed_in_at IS NULL)),
  CHECK ((why IS NOT NULL) = (state = 'no_verdict')),
  CHECK ((ended_at IS NOT NULL) = (state IN ('counted', 'no_verdict'))),
  CHECK (told_at IS NULL OR ended_at IS NOT NULL)
) STRICT;
CREATE UNIQUE INDEX asked_review_one_at_a_time ON asked_review(session) WHERE ended_at IS NULL;
CREATE TRIGGER asked_review_keeps_its_start BEFORE UPDATE OF id, session, change_is_for, files, commit_read, diffed_from, copy, started_at ON asked_review
BEGIN
  SELECT RAISE(ABORT, 'a review keeps the files it was started on: a new review is a new row');
END;
CREATE TRIGGER asked_review_has_one_reviewer BEFORE UPDATE OF job ON asked_review
WHEN OLD.job IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a review has one reviewer: a new reviewer is a new row');
END;
CREATE TRIGGER asked_review_ends_once BEFORE UPDATE OF state, verdict, said, handed_in_at, why, ended_at ON asked_review
WHEN OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a review ends once: its verdict is never rewritten');
END;
",
        then: None,
    },
    Migration {
        name: "session_check_failed_on",
        sql: "
ALTER TABLE session_check_tree ADD COLUMN failed_on TEXT
  CHECK (failed_on IS NULL OR (failed_on = started_on AND passed_on IS NULL));
CREATE TRIGGER session_check_tree_fails_once BEFORE UPDATE OF failed_on ON session_check_tree
WHEN OLD.failed_on IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a session check run fails once: its failure is never rewritten');
END;
",
        then: None,
    },
    Migration {
        name: "check_wait",
        sql: "
CREATE TABLE check_wait (
  id INTEGER PRIMARY KEY,
  job INTEGER NOT NULL REFERENCES job(id),
  server TEXT NOT NULL CHECK (length(server) > 0),
  holder TEXT CHECK (holder IS NULL OR length(holder) > 0),
  checkout TEXT NOT NULL CHECK (length(checkout) > 0),
  pid INTEGER,
  process_started INTEGER CHECK ((process_started IS NULL) = (pid IS NULL)),
  began_at INTEGER NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('waiting', 'told', 'left')),
  ended_at INTEGER CHECK ((ended_at IS NULL) = (state = 'waiting'))
) STRICT;
CREATE UNIQUE INDEX check_wait_once_at_a_time ON check_wait(job, server, checkout) WHERE state = 'waiting';
CREATE INDEX check_wait_of_server ON check_wait(server);
CREATE INDEX check_wait_of_holder ON check_wait(holder) WHERE holder IS NOT NULL;
CREATE TRIGGER check_wait_keeps_who_waits BEFORE UPDATE OF id, job, server, holder, checkout, pid, process_started, began_at ON check_wait
BEGIN
  SELECT RAISE(ABORT, 'a wait for a check keeps who waits and for which run: another wait is a new row');
END;
CREATE TRIGGER check_wait_ends_once BEFORE UPDATE OF state, ended_at ON check_wait
WHEN OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a wait for a check ends once: to wait again is a new row');
END;
",
        then: None,
    },
    Migration {
        name: "review_finding",
        sql: "
ALTER TABLE asked_review ADD COLUMN work_tree TEXT CHECK (work_tree IS NULL OR length(work_tree) > 0);
ALTER TABLE asked_review ADD COLUMN branch TEXT CHECK ((branch IS NULL) = (work_tree IS NULL) AND (branch IS NULL OR length(branch) > 0));
ALTER TABLE asked_review ADD COLUMN given TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(given));
ALTER TABLE asked_review ADD COLUMN handed TEXT CHECK (handed IS NULL OR (json_valid(handed) AND verdict IS NOT NULL));
CREATE INDEX asked_review_by_place ON asked_review(work_tree, branch);
DROP TRIGGER asked_review_keeps_its_start;
CREATE TRIGGER asked_review_keeps_its_start BEFORE UPDATE OF id, session, change_is_for, files, commit_read, diffed_from, copy, started_at, work_tree, branch, given ON asked_review
BEGIN
  SELECT RAISE(ABORT, 'a review keeps the files it was started on: a new review is a new row');
END;
DROP TRIGGER asked_review_ends_once;
CREATE TRIGGER asked_review_ends_once BEFORE UPDATE OF state, verdict, said, handed_in_at, why, ended_at, handed ON asked_review
WHEN OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a review ends once: its verdict is never rewritten');
END;
CREATE TABLE review_finding (
  id INTEGER PRIMARY KEY,
  review INTEGER NOT NULL REFERENCES asked_review(id),
  file TEXT NOT NULL CHECK (length(file) > 0),
  finding TEXT NOT NULL CHECK (length(finding) > 0),
  state TEXT NOT NULL CHECK (state IN ('open', 'claimed_fixed', 'disputed', 'settled')),
  claimed TEXT CHECK (claimed IS NULL OR claimed IN ('fixed', 'disputed')),
  claim TEXT CHECK (claim IS NULL OR length(claim) > 0),
  claimed_at INTEGER,
  by_review INTEGER REFERENCES asked_review(id),
  answer TEXT CHECK (answer IS NULL OR length(answer) > 0),
  answered_at INTEGER,
  CHECK ((claimed IS NULL) = (claim IS NULL) AND (claimed IS NULL) = (claimed_at IS NULL)),
  CHECK ((answer IS NULL) = (answered_at IS NULL)),
  CHECK (by_review IS NULL OR answer IS NOT NULL),
  CHECK (state NOT IN ('claimed_fixed', 'disputed') OR claimed IS NOT NULL),
  CHECK (state != 'settled' OR answer IS NOT NULL)
) STRICT;
CREATE INDEX review_finding_by_review ON review_finding(review);
CREATE TRIGGER review_finding_starts_open BEFORE INSERT ON review_finding
WHEN NEW.state != 'open' OR NEW.claimed IS NOT NULL OR NEW.answer IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a finding starts open: it is claimed and answered later');
END;
CREATE TRIGGER review_finding_keeps_its_words BEFORE UPDATE OF id, review, file, finding ON review_finding
BEGIN
  SELECT RAISE(ABORT, 'a finding keeps its number and its words: what a later review finds is a new row');
END;
CREATE TRIGGER review_finding_is_settled_once BEFORE UPDATE ON review_finding
WHEN OLD.state = 'settled'
BEGIN
  SELECT RAISE(ABORT, 'a settled finding stays settled: what a later review finds is a new row');
END;
",
        then: None,
    },
    Migration {
        name: "claim_request",
        sql: "
CREATE TABLE claim_request (
  id INTEGER PRIMARY KEY,
  key TEXT NOT NULL CHECK (length(key) > 0),
  pull_request INTEGER NOT NULL CHECK (pull_request > 0),
  holder TEXT CHECK (holder IS NULL OR length(holder) > 0),
  tip TEXT NOT NULL CHECK (length(tip) IN (40, 64)),
  last_sign_at INTEGER NOT NULL,
  token TEXT NOT NULL UNIQUE CHECK (length(token) > 0),
  state TEXT NOT NULL CHECK (state IN ('asking', 'asked', 'answered', 'let_go', 'taken')),
  began_at INTEGER NOT NULL,
  asked_at INTEGER,
  ended_at INTEGER,
  CHECK (state NOT IN ('asked', 'taken') OR asked_at IS NOT NULL),
  CHECK ((ended_at IS NOT NULL) = (state IN ('answered', 'let_go', 'taken')))
) STRICT;
CREATE UNIQUE INDEX claim_request_one_at_a_time ON claim_request(key) WHERE ended_at IS NULL;
CREATE TRIGGER claim_request_keeps_what_it_saw BEFORE UPDATE OF id, key, pull_request, holder, tip, last_sign_at, token, began_at ON claim_request
BEGIN
  SELECT RAISE(ABORT, 'a request keeps what it saw of the claim: asking again is a new row');
END;
CREATE TRIGGER claim_request_ends_once BEFORE UPDATE OF state, asked_at, ended_at ON claim_request
WHEN OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a request ends once: asking again is a new row');
END;
CREATE TABLE claim_confirmation (
  unit INTEGER PRIMARY KEY REFERENCES fence(unit),
  due_at INTEGER NOT NULL
) STRICT;
",
        then: None,
    },
    Migration {
        name: "owner_check_package_files",
        sql: "
ALTER TABLE owner_check_run ADD COLUMN package_files TEXT
  CHECK (package_files IS NULL OR (started_on IS NOT NULL AND length(package_files) >= 40));
CREATE INDEX owner_check_run_on_package_files ON owner_check_run(package_files, check_name) WHERE package_files IS NOT NULL;
CREATE TRIGGER owner_check_run_keeps_its_package_files BEFORE UPDATE OF package_files ON owner_check_run
BEGIN
  SELECT RAISE(ABORT, 'a check run keeps the files of its package it was started on: a new run is a new row');
END;
",
        then: None,
    },
    Migration {
        name: "dev_server_port",
        sql: "
CREATE TABLE dev_server_port (
  port INTEGER PRIMARY KEY CHECK (port BETWEEN 1 AND 65535),
  checkout TEXT NOT NULL CHECK (length(checkout) > 0),
  server TEXT NOT NULL CHECK (length(server) > 0),
  env TEXT NOT NULL CHECK (length(env) > 0),
  given_at INTEGER NOT NULL,
  UNIQUE (checkout, server, env)
) STRICT;
",
        then: None,
    },
    Migration {
        name: "issue_named_in_session",
        sql: "
CREATE TABLE issue_named_in_session (
  opened_session INTEGER NOT NULL REFERENCES opened_session(id),
  issue INTEGER NOT NULL CHECK (issue > 0),
  first_named_at INTEGER NOT NULL,
  PRIMARY KEY (opened_session, issue)
) STRICT, WITHOUT ROWID;
CREATE INDEX issue_named_in_session_by_issue ON issue_named_in_session(issue);
CREATE TABLE told_of_session (
  opened_session INTEGER NOT NULL,
  issue INTEGER NOT NULL,
  other INTEGER NOT NULL CHECK (other != opened_session),
  told_at INTEGER NOT NULL,
  PRIMARY KEY (opened_session, issue, other),
  FOREIGN KEY (opened_session, issue) REFERENCES issue_named_in_session(opened_session, issue),
  FOREIGN KEY (other, issue) REFERENCES issue_named_in_session(opened_session, issue)
) STRICT, WITHOUT ROWID;
",
        then: None,
    },
    Migration {
        name: "person_command",
        sql: "
CREATE TABLE person_command (
  id INTEGER PRIMARY KEY,
  session TEXT NOT NULL CHECK (length(session) > 0),
  reason TEXT NOT NULL CHECK (length(reason) > 0),
  command TEXT NOT NULL CHECK (length(command) > 0),
  dir TEXT NOT NULL CHECK (length(dir) > 0),
  state TEXT NOT NULL CHECK (state IN ('asked', 'running', 'ended', 'declined', 'withdrawn', 'expired')),
  asked_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  pid INTEGER,
  process_started INTEGER CHECK ((process_started IS NULL) = (pid IS NULL)),
  began_at INTEGER CHECK ((began_at IS NOT NULL) = (state IN ('running', 'ended'))),
  exit_code INTEGER,
  why TEXT,
  ended_at INTEGER CHECK ((ended_at IS NULL) = (state IN ('asked', 'running'))),
  CHECK (pid IS NULL OR began_at IS NOT NULL),
  CHECK ((state = 'ended') = ((exit_code IS NULL) <> (why IS NULL)))
) STRICT;
CREATE INDEX person_command_open ON person_command(session) WHERE ended_at IS NULL;
CREATE TRIGGER person_command_keeps_what_was_asked BEFORE UPDATE OF id, session, reason, command, dir, asked_at, expires_at ON person_command
BEGIN
  SELECT RAISE(ABORT, 'a request keeps what the person is shown: asking for something else is a new row');
END;
CREATE TRIGGER person_command_runs_once BEFORE UPDATE OF state, began_at ON person_command
WHEN OLD.began_at IS NOT NULL AND (NEW.began_at IS NOT OLD.began_at OR NEW.state <> 'ended')
BEGIN
  SELECT RAISE(ABORT, 'a request runs once: to run the command again is a new row');
END;
CREATE TRIGGER person_command_ends_once BEFORE UPDATE ON person_command
WHEN OLD.ended_at IS NOT NULL
BEGIN
  SELECT RAISE(ABORT, 'a request ends once: how it ended is never rewritten');
END;
",
        then: None,
    },
    Migration {
        name: "brought",
        sql: "
CREATE TABLE brought (
  unit INTEGER NOT NULL REFERENCES unit(id),
  attempt INTEGER NOT NULL CHECK (attempt > 0),
  head TEXT NOT NULL CHECK (length(head) >= 40),
  base TEXT NOT NULL CHECK (length(base) >= 40),
  at INTEGER NOT NULL,
  PRIMARY KEY (unit, attempt)
) STRICT, WITHOUT ROWID;
",
        then: None,
    },
    Migration {
        name: "run_mine",
        sql: "ALTER TABLE run ADD COLUMN mine INTEGER NOT NULL DEFAULT 0 CHECK (mine IN (0, 1));",
        then: None,
    },
    Migration {
        name: "waits_for_people",
        sql: "
ALTER TABLE probe ADD COLUMN answered_at INTEGER;
ALTER TABLE probe ADD COLUMN people TEXT CHECK (people IS NULL OR (json_valid(people) AND json_type(people) = 'array'));
ALTER TABLE probe ADD COLUMN you INTEGER CHECK (you IN (0, 1));
ALTER TABLE probe ADD COLUMN requested_since TEXT CHECK (requested_since IS NULL OR json_valid(requested_since));
ALTER TABLE question ADD COLUMN recipient TEXT;
ALTER TABLE question ADD COLUMN asked_you INTEGER CHECK (asked_you IN (0, 1));
ALTER TABLE question ADD COLUMN posted_at INTEGER;
ALTER TABLE question ADD COLUMN kept_local_at INTEGER;
UPDATE question SET kept_local_at = created_at WHERE resolved_at IS NULL;
",
        then: None,
    },
];

const fn version_after(migrations: &[Migration]) -> i64 {
    migrations.len() as i64
}

impl Migration {
    fn apply(&self, tx: &Transaction<'_>, id_if_new: Uuid) -> Result<(), Error> {
        tx.execute_batch(self.sql)?;
        self.then.map_or(Ok(()), |step| step(tx, id_if_new))
    }
}

fn apply_after(
    tx: &Transaction<'_>,
    found: i64,
    migrations: &[Migration],
    id_if_new: Uuid,
) -> Result<Vec<&'static str>, Error> {
    let mut applied = Vec::new();
    for (version, migration) in (1..).zip(migrations) {
        if version > found {
            migration.apply(tx, id_if_new)?;
            tx.pragma_update(None, "user_version", version)?;
            applied.push(migration.name);
        }
    }
    Ok(applied)
}

fn keep_the_store_id(tx: &Transaction<'_>, id_if_new: Uuid) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)",
        params![STORE_ID_KEY, id_if_new.to_string()],
    )?;
    Ok(())
}

fn give_the_store_its_branch_tag(tx: &Transaction<'_>, _: Uuid) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO meta (key, value) VALUES (?1, lower(hex(randomblob(?2))))",
        params![BRANCH_TAG_KEY, BRANCH_TAG_BYTES],
    )?;
    Ok(())
}

fn give_the_unit_kind_its_new_default(tx: &Transaction<'_>, _: Uuid) -> Result<(), Error> {
    rewrite_a_table(
        tx,
        "unit",
        "kind TEXT NOT NULL DEFAULT 'task'",
        "kind TEXT NOT NULL DEFAULT 'unit'",
    )
}

fn let_a_called_off_unit_keep_its_holder(tx: &Transaction<'_>, _: Uuid) -> Result<(), Error> {
    rewrite_a_table(
        tx,
        "unit",
        "(state = 'claimed')",
        "(state IN ('claimed', 'parking', 'dropping'))",
    )
}

fn let_a_unit_requeued_at_work_keep_its_holder(tx: &Transaction<'_>, _: Uuid) -> Result<(), Error> {
    rewrite_a_table(
        tx,
        "unit",
        "(state IN ('claimed', 'parking', 'dropping'))",
        "(state IN ('claimed', 'parking', 'dropping', 'requeueing'))",
    )
}

fn let_a_question_take_its_default(tx: &Transaction<'_>, _: Uuid) -> Result<(), Error> {
    rewrite_a_table(
        tx,
        "question",
        "resolution IN ('answered', 'withdrawn')",
        "resolution IN ('answered', 'withdrawn', 'defaulted')",
    )?;
    rewrite_a_table(
        tx,
        "question",
        "(chosen IS NULL OR resolution = 'answered')",
        "(chosen IS NULL OR resolution IN ('answered', 'defaulted'))",
    )
}

fn rewrite_a_table(tx: &Transaction<'_>, table: &str, from: &str, to: &str) -> Result<(), Error> {
    let schema_version: i64 = tx.pragma_query_value(None, "schema_version", |row| row.get(0))?;
    tx.pragma_update(None, "writable_schema", true)?;
    tx.execute(
        "UPDATE sqlite_schema SET sql = replace(sql, ?1, ?2) WHERE type = 'table' AND name = ?3",
        params![from, to, table],
    )?;
    tx.pragma_update(None, "schema_version", schema_version + 1)?;
    tx.pragma_update(None, "writable_schema", false)?;
    Ok(())
}

pub struct StandingRun {
    pub id: i64,
    pub build: Option<String>,
    pub moves: bool,
    pub understands: Understands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Understands {
    AtLeastTheStores,
    Schema(i64),
    OnlyAnOlderSchema,
}

pub fn standing_run(conn: &Connection) -> Result<Option<StandingRun>, Error> {
    let has = |column: &str| {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('run') WHERE name = ?1)",
            [column],
            |row| row.get::<_, bool>(0),
        )
    };
    if !has("ended_at")? {
        return Ok(None);
    }
    let build = if has("build")? { "build" } else { "NULL" };
    let moves = if has("moving_to")? {
        "moving_to IS NOT NULL"
    } else {
        "0"
    };
    let records_schemas = has("build_schema")?;
    let schema = if records_schemas {
        "build_schema"
    } else {
        "NULL"
    };
    Ok(conn
        .query_row(
            &format!("SELECT id, {build}, {schema}, {moves} FROM run WHERE ended_at IS NULL"),
            [],
            |row| {
                let schema: Option<i64> = row.get(2)?;
                Ok(StandingRun {
                    id: row.get(0)?,
                    build: row.get(1)?,
                    moves: row.get(3)?,
                    understands: match schema {
                        Some(schema) => Understands::Schema(schema),
                        None if records_schemas => Understands::OnlyAnOlderSchema,
                        None => Understands::AtLeastTheStores,
                    },
                })
            },
        )
        .optional()?)
}

fn refuse_to_strand_the_open_run(
    tx: &Transaction<'_>,
    found: i64,
    supported: i64,
) -> Result<(), Error> {
    let Some(StandingRun { id: run, build, .. }) = standing_run(tx)? else {
        return Ok(());
    };
    let is_this_build = build
        .as_deref()
        .is_some_and(|hex| os::Build::running().is_ok_and(|running| running.hex() == hex));
    if is_this_build {
        return Ok(());
    }
    Err(Error::RunOnAnotherBuild {
        run,
        build: build.map(|hex| os::Build::parse(&hex).map_or(hex, |build| build.to_string())),
        found,
        supported,
    })
}

pub fn stored_id(conn: &Connection) -> Result<Uuid, Error> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![STORE_ID_KEY],
            |row| row.get(0),
        )
        .optional()?;
    match stored {
        None => Err(Error::NoStoreId),
        Some(text) => Uuid::parse_str(&text).map_err(|_| Error::Corrupt {
            table: "meta",
            id: 0,
            column: "value",
            value: text,
        }),
    }
}

#[cfg(test)]
fn migrate(
    conn: &mut Connection,
    id_if_new: Uuid,
    migrations: &[Migration],
    open_run: OpenRun,
) -> Result<(Uuid, bool), Error> {
    migrate_after(conn, id_if_new, migrations, open_run, &mut |_, _| Ok(()))
}

fn migrate_after(
    conn: &mut Connection,
    id_if_new: Uuid,
    migrations: &[Migration],
    open_run: OpenRun,
    before: BeforeTheMove<'_>,
) -> Result<(Uuid, bool), Error> {
    let supported = version_after(migrations);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if found < 0 {
        return Err(Error::MovingBack);
    }
    if found > supported {
        return Err(too_new(&tx, found, supported));
    }
    if found < supported && open_run == OpenRun::KeepsItsSchema {
        refuse_to_strand_the_open_run(&tx, found, supported)?;
    }
    before(&tx, found)?;
    let applied = apply_after(&tx, found, migrations, id_if_new)?;
    if !applied.is_empty() {
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![
                SCHEMA_REV_KEY,
                format!("{supported}:{}", crate::wfactory_rev())
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![
                crate::mover::MOVER_KEY,
                crate::mover::this_program_moving_to(supported)
            ],
        )?;
    }
    let id = stored_id(&tx)?;
    tx.commit()?;
    let migrated = found > 0 && !applied.is_empty();
    if migrated {
        tracing::info!(name: "store.migrated", from = found, to = supported, applied = applied.join(", "), revision = crate::wfactory_rev(), "store.migrated");
    }
    Ok((id, migrated))
}

#[cfg(test)]
mod tests {
    use os::System;
    use rusqlite::{Connection, params};
    use uuid::Uuid;

    use super::{
        MIGRATIONS, Migration, OpenRun, VERSION, create_as_of, migrate, rewrite_as_of,
        version_after,
    };

    const LANDED_WITH_A_NUMBER: usize = 38;

    fn open(path: &std::path::Path, id: Uuid) -> Result<(Connection, Uuid), crate::Error> {
        super::open(path, id, OpenRun::IsMoved).map(|(conn, id, _)| (conn, id))
    }

    fn file_as_of(path: &std::path::Path, last: &str) -> Connection {
        create_as_of(path, Uuid::from_u128(7), last).unwrap();
        Connection::open(path).unwrap()
    }

    fn user_version(conn: &Connection) -> i64 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn fullfsync(conn: &Connection) -> bool {
        conn.pragma_query_value(None, "fullfsync", |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn fullfsync_is_on_for_every_store_writer_on_macos_only() {
        for (system, expected) in [(System::MacOs, true), (System::Linux, false)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("state.db");
            let older = dir.path().join("older.db");
            let id = Uuid::from_u128(7);
            create_as_of(&older, id, super::newest_migration_but_one()).unwrap();
            for (file, stage, was) in [
                (&path, "new", 0),
                (&path, "reopened", VERSION),
                (&older, "migrated", VERSION - 1),
            ] {
                let (conn, _, migrated) = super::open_once(
                    file,
                    id,
                    OpenRun::KeepsItsSchema,
                    &mut |tx, found| {
                        assert_eq!(found, was);
                        assert_eq!(
                            fullfsync(tx),
                            expected,
                            "{system:?} {stage}: configure fullfsync before migrations"
                        );
                        Ok(())
                    },
                    system,
                )
                .unwrap();
                assert_eq!(migrated, file == &older);
                assert_eq!(
                    fullfsync(&conn),
                    expected,
                    "{system:?} {stage}: set fullfsync on every macOS store connection"
                );
            }
        }
    }

    #[test]
    fn fullfsync_also_applies_to_checkpoints_and_opens_without_a_shared_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let expected = System::HERE == System::MacOs;
        let (conn, _) = open(&path, Uuid::from_u128(7)).unwrap();
        assert_eq!(fullfsync(&conn), expected);
        drop(conn);
        assert_eq!(fullfsync(&super::open_to_write(&path).unwrap()), expected);
        let (conn, ..) = super::open_with_no_shared_index(&path).unwrap();
        assert_eq!(fullfsync(&conn), expected);
    }

    fn schema(conn: &Connection) -> Vec<(String, String, String, Option<String>)> {
        conn.prepare("SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY type, name")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn misnumbered(migrations: &[Migration]) -> Vec<String> {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

        let mut conn = Connection::open_in_memory().unwrap();
        let (record, writes) = std::sync::mpsc::channel();
        conn.authorizer(Some(move |ctx: AuthContext<'_>| {
            if let AuthAction::Pragma {
                pragma_name,
                pragma_value: Some(value),
            } = ctx.action
                && pragma_name.eq_ignore_ascii_case("user_version")
            {
                record.send(value.to_owned()).unwrap();
            }
            Authorization::Allow
        }))
        .unwrap();
        let tx = conn.transaction().unwrap();
        let mut found = Vec::new();
        for (version, migration) in (1..).zip(migrations) {
            writes.try_iter().for_each(drop);
            migration.apply(&tx, Uuid::nil()).unwrap();
            let set = user_version(&tx);
            let name = migration.name;
            if version > LANDED_WITH_A_NUMBER as i64 {
                for set in writes.try_iter() {
                    found.push(format!("the migration {name} sets user_version to {set}: take that out of its entry. The runner numbers an entry by its place in MIGRATIONS, and another branch's entry may land before it"));
                }
                tx.pragma_update(None, "user_version", version).unwrap();
            } else if set != version {
                found.push(format!("the migration {name} is at place {version} of MIGRATIONS and sets user_version to {set}: the first {LANDED_WITH_A_NUMBER} entries keep their SQL and places, so add a new entry at the end of the list"));
            }
        }
        found
    }

    fn landed_and(added: &[Migration]) -> Vec<Migration> {
        [&MIGRATIONS[..LANDED_WITH_A_NUMBER], added].concat()
    }

    const GADGET: Migration = Migration {
        name: "gadget",
        sql: "CREATE TABLE gadget (id INTEGER PRIMARY KEY) STRICT;",
        then: None,
    };

    const GADGET_SIZE: Migration = Migration {
        name: "gadget_size",
        sql: "ALTER TABLE gadget ADD COLUMN size INTEGER;",
        then: None,
    };

    #[test]
    fn only_the_landed_migrations_set_their_own_number() {
        assert_eq!(misnumbered(MIGRATIONS), Vec::<String>::new());
    }

    #[test]
    fn a_new_migration_that_sets_user_version_is_refused_with_the_fix() {
        let numbered = Migration {
            sql: "CREATE TABLE gadget (id INTEGER PRIMARY KEY) STRICT; pragma USER_VERSION=39;",
            ..GADGET
        };
        let numbered_in_rust = Migration {
            then: Some(|tx, _| Ok(tx.pragma_update(None, "user_version", 40)?)),
            ..GADGET_SIZE
        };
        let found = misnumbered(&landed_and(&[numbered, numbered_in_rust]));
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[0].starts_with(
                "the migration gadget sets user_version to 39: take that out of its entry"
            ),
            "{found:?}"
        );
        assert!(
            found[1].starts_with("the migration gadget_size sets user_version to 40"),
            "{found:?}"
        );
        assert!(misnumbered(&landed_and(&[GADGET, GADGET_SIZE])).is_empty());
    }

    #[test]
    fn setting_user_version_to_minus_one_does_not_hide_a_write() {
        let resets = Migration {
            sql: "PRAGMA main.user_version = 39; PRAGMA user_version = -1;",
            ..GADGET
        };
        let found = misnumbered(&landed_and(&[resets]));
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("sets user_version to 39"));
        assert!(found[1].contains("sets user_version to -1"));
    }

    #[test]
    fn a_migration_put_among_the_landed_ones_is_refused_with_the_fix() {
        let mut migrations = MIGRATIONS[..LANDED_WITH_A_NUMBER].to_vec();
        migrations.insert(37, GADGET);
        let found = misnumbered(&migrations);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[0].contains("add a new entry at the end of the list"),
            "{found:?}"
        );
    }

    #[test]
    fn a_newer_build_leaves_a_store_whose_run_is_open_on_another_build_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::from_u128(1);
        let other = os::Build::of(b"other");
        let newer = [MIGRATIONS, &[GADGET]].concat();
        let opened_run = |name: &str, last: &str, build: Option<&str>| {
            let path = dir.path().join(format!("{name}.db"));
            create_as_of(&path, id, last).unwrap();
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "INSERT INTO run (id, started_at, upped_at, lanes, grace_ms) VALUES (7, 0, 0, 1, 0)",
                [],
            )
            .unwrap();
            if let Some(build) = build {
                conn.execute("UPDATE run SET build = ?1, build_at = 0", [build])
                    .unwrap();
            }
            conn
        };
        let latest = MIGRATIONS.last().unwrap().name;

        let mut conn = opened_run("other", latest, Some(other.hex()));
        let refused = migrate(&mut conn, id, &newer, OpenRun::KeepsItsSchema).unwrap_err();
        let said = refused.to_string();
        for part in [
            format!("run 7 is open on wf build {other}"),
            format!("is at schema version {VERSION}"),
            format!("understands schema {}", VERSION + 1),
            String::from("run up from this wf build"),
            String::from("WF_STATE_DIR"),
        ] {
            assert!(said.contains(&part), "{part}: {said}");
        }
        assert_eq!(user_version(&conn), VERSION);
        assert!(
            !migrate(&mut conn, id, MIGRATIONS, OpenRun::KeepsItsSchema)
                .unwrap()
                .1,
            "the run's own build still opens the store"
        );
        assert!(
            migrate(&mut conn, id, &newer, OpenRun::IsMoved).unwrap().1,
            "up migrates"
        );

        let mut conn = opened_run("closed", latest, Some(other.hex()));
        conn.execute("UPDATE run SET ended_at = 1", []).unwrap();
        assert!(
            migrate(&mut conn, id, &newer, OpenRun::KeepsItsSchema)
                .unwrap()
                .1
        );

        let running = os::Build::running().unwrap();
        let mut conn = opened_run("own", latest, Some(running.hex()));
        assert!(
            migrate(&mut conn, id, &newer, OpenRun::KeepsItsSchema)
                .unwrap()
                .1
        );

        for (name, last) in [("unnamed", latest), ("before_builds", "runs")] {
            let mut conn = opened_run(name, last, None);
            let found = user_version(&conn);
            let said = migrate(&mut conn, id, &newer, OpenRun::KeepsItsSchema)
                .unwrap_err()
                .to_string();
            assert!(said.contains("a wf build it does not name"), "{said}");
            assert_eq!(user_version(&conn), found);
        }
    }

    #[test]
    fn every_migration_has_a_name_of_its_own() {
        let names: std::collections::BTreeSet<&str> =
            MIGRATIONS.iter().map(|migration| migration.name).collect();
        assert_eq!(
            names.len(),
            MIGRATIONS.len(),
            "two entries of MIGRATIONS share a name: tests build an older file by it, so rename the newer one"
        );
    }

    #[test]
    fn a_file_as_of_any_landed_migration_gets_the_schema_of_a_new_file_and_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let (new, _) = open(&dir.path().join("new.db"), Uuid::from_u128(8)).unwrap();
        let expected = schema(&new);
        for (version, migration) in (1..).zip(&MIGRATIONS[..LANDED_WITH_A_NUMBER]) {
            let last = migration.name;
            let path = dir.path().join(format!("{last}.db"));
            let old = file_as_of(&path, last);
            assert_eq!(user_version(&old), version, "{last}");
            let unit = if version < 12 { "task" } else { "unit" };
            old.execute_batch(&format!(
                "INSERT INTO {unit} (title, state, created_at) VALUES ('kept', 'queued', 3);
                 INSERT INTO effect ({unit}, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'session', '[4]', 0);
                 INSERT INTO submission (effect, outcome, report, at) VALUES (1, 'done', 'reported', 0);
                 INSERT INTO job (name, state, spec, launched_at) VALUES ('job-1', 'running', '{{}}', 0);
                 INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor) VALUES ('{unit}', 1, 0, 'queued', 'claim', 'claimed', 'lane');"
            ))
            .unwrap();
            drop(old);
            let (conn, id) = open(&path, Uuid::from_u128(8)).unwrap();
            assert_eq!(id, Uuid::from_u128(7), "{last}");
            assert_eq!(user_version(&conn), VERSION, "{last}");
            assert_eq!(schema(&conn), expected, "{last}");
            let kept: Vec<String> = conn
                .prepare(
                    "SELECT title || ' ' || kind || ' ' || created_at FROM unit
                     UNION ALL SELECT unit || ' ' || kind || ' ' || input FROM effect
                     UNION ALL SELECT effect || ' ' || outcome || ' ' || report FROM submission
                     UNION ALL SELECT name || ' ' || state FROM job
                     UNION ALL SELECT machine || ' ' || subject || ' ' || to_state FROM transition",
                )
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(
                kept,
                [
                    "kept unit 3",
                    "1 session [4]",
                    "1 done reported",
                    "job-1 running",
                    "unit 1 claimed"
                ],
                "{last}"
            );
        }
    }

    #[test]
    fn a_copied_new_store_is_a_migrated_one_with_an_id_and_a_branch_tag_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut tags = std::collections::BTreeSet::new();
        let (migrated, _) = open(&dir.path().join("migrated.db"), Uuid::from_u128(9)).unwrap();
        let rows = |conn: &Connection| -> i64 {
            conn.query_row("SELECT count(*) FROM meta", [], |row| row.get(0))
                .unwrap()
        };
        for n in 1..=3 {
            let path = dir.path().join(format!("{n}.db"));
            super::copy_a_new_store_to(&path, Uuid::from_u128(n)).unwrap();
            super::copy_a_new_store_to(&path, Uuid::from_u128(8)).unwrap();
            let (copied, id) = open(&path, Uuid::from_u128(7)).unwrap();
            assert_eq!(id, Uuid::from_u128(n), "a store that is there stays");
            assert_eq!(schema(&copied), schema(&migrated));
            assert_eq!(user_version(&copied), user_version(&migrated));
            assert_eq!(rows(&copied), rows(&migrated));
            let tag: String = copied
                .query_row(
                    "SELECT value FROM meta WHERE key = ?1",
                    [super::BRANCH_TAG_KEY],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(tag.len(), 6, "{tag}");
            tags.insert(tag);
        }
        assert_eq!(tags.len(), 3, "{tags:?}");
        let mut left = std::fs::read_dir(dir.path()).unwrap().flatten();
        assert!(
            left.all(|file| !file.file_name().to_string_lossy().contains(".new-")),
            "no copy stays beside the store"
        );
    }

    #[test]
    fn an_entry_added_to_the_list_is_the_next_version_and_two_apply_in_list_order() {
        let dir = tempfile::tempdir().unwrap();
        let one = landed_and(&[GADGET]);
        let two = landed_and(&[GADGET, GADGET_SIZE]);
        assert_eq!((version_after(&one), version_after(&two)), (39, 40));
        let id = Uuid::from_u128(8);
        let columns = |conn: &Connection| -> Option<String> {
            conn.query_row(
                "SELECT group_concat(name) FROM pragma_table_info('gadget')",
                [],
                |row| row.get(0),
            )
            .unwrap()
        };
        let landed = "branch_renamed_until_claimed";
        let mut conn = file_as_of(&dir.path().join("one.db"), landed);
        assert_eq!((user_version(&conn), columns(&conn)), (38, None));
        assert!(
            migrate(&mut conn, id, &one, OpenRun::KeepsItsSchema)
                .unwrap()
                .1
        );
        assert_eq!(
            (user_version(&conn), columns(&conn).as_deref()),
            (39, Some("id"))
        );
        assert!(
            migrate(&mut conn, id, &two, OpenRun::KeepsItsSchema)
                .unwrap()
                .1
        );
        assert_eq!(
            (user_version(&conn), columns(&conn).as_deref()),
            (40, Some("id,size"))
        );
        assert!(
            !migrate(&mut conn, id, &two, OpenRun::KeepsItsSchema)
                .unwrap()
                .1
        );
        let mut conn = file_as_of(&dir.path().join("two.db"), landed);
        assert!(
            migrate(&mut conn, id, &two, OpenRun::KeepsItsSchema)
                .unwrap()
                .1
        );
        assert_eq!(
            (user_version(&conn), columns(&conn).as_deref()),
            (40, Some("id,size"))
        );
    }

    #[test]
    fn a_store_that_ran_the_first_of_two_migrations_takes_the_second_when_a_merge_brings_it() {
        const LAMP: Migration = Migration {
            name: "lamp",
            sql: "CREATE TABLE lamp (id INTEGER PRIMARY KEY) STRICT;",
            then: None,
        };
        let id = Uuid::from_u128(8);
        let latest = MIGRATIONS.last().unwrap().name;
        for (lands_first, lands_second) in [(GADGET, LAMP), (LAMP, GADGET)] {
            let dir = tempfile::tempdir().unwrap();
            let mut one = file_as_of(&dir.path().join("one.db"), latest);
            let mut neither = file_as_of(&dir.path().join("neither.db"), latest);
            let alone = [MIGRATIONS, &[lands_first]].concat();
            let merged = [MIGRATIONS, &[lands_first, lands_second]].concat();
            migrate(&mut one, id, &alone, OpenRun::KeepsItsSchema).unwrap();
            for conn in [&mut one, &mut neither] {
                assert!(
                    migrate(conn, id, &merged, OpenRun::KeepsItsSchema)
                        .unwrap()
                        .1
                );
                assert_eq!(user_version(conn), VERSION + 2);
            }
            assert_eq!(schema(&one), schema(&neither));
            for table in ["gadget", "lamp"] {
                assert!(schema(&one).iter().any(|(_, name, _, _)| name == table));
            }
        }
    }

    #[test]
    fn a_file_rewritten_as_of_an_older_migration_has_its_schema_and_keeps_the_rows_it_can_hold() {
        let (dir, conn) = fresh();
        conn.execute_batch(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'session', '{}', 0);
             UPDATE effect SET result = '1', ended_at = 2, session_start = '{}';",
        )
        .unwrap();
        drop(conn);
        let path = dir.path().join("state.db");
        rewrite_as_of(&path, "step_build").unwrap();
        let rewritten = Connection::open(&path).unwrap();
        let older = file_as_of(&dir.path().join("older.db"), "step_build");
        let without_sqlites_own = |conn: &Connection| {
            let mut found = schema(conn);
            found.retain(|(_, name, _, _)| name != "sqlite_sequence");
            found
        };
        assert_eq!(user_version(&rewritten), 24);
        assert_eq!(without_sqlites_own(&rewritten), schema(&older));
        drop(rewritten);
        let (conn, id) = open(&path, Uuid::from_u128(9)).unwrap();
        assert_eq!(id, Uuid::from_u128(8));
        let kept: (i64, String, Option<String>) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM unit), result, session_start FROM effect",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(kept, (2, String::from("1"), None));
        let unknown = create_as_of(&dir.path().join("x.db"), id, "no_such").unwrap_err();
        assert!(
            unknown
                .to_string()
                .contains("no_such: name an entry of MIGRATIONS"),
            "{unknown}"
        );
    }

    #[test]
    fn a_file_at_version_1_gains_the_candidate_table_and_keeps_its_units() {
        let rev = "0123456789abcdef0123456789abcdef01234567";
        crate::Revision::of_wf(rev).names_this_program();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "first_tables");
        old.execute(
            "INSERT INTO task (title, state, attempt, holder, lease_until, created_at) VALUES ('held', 'claimed', 2, 'lane', 9, 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, id) = open(&path, Uuid::from_u128(8)).unwrap();
        let recorded = |db: &Connection| {
            db.query_row(
                "SELECT value FROM meta WHERE key = ?1",
                [super::SCHEMA_REV_KEY],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
        };
        assert_eq!(recorded(&conn), format!("{VERSION}:{rev}"));
        conn.execute(
            "UPDATE meta SET value = 'keep' WHERE key = ?1",
            [super::SCHEMA_REV_KEY],
        )
        .unwrap();
        let (reopened, _) = open(&path, id).unwrap();
        assert_eq!(recorded(&reopened), "keep");
        assert_eq!(id, Uuid::from_u128(7));
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let kept: (String, i64, i64, Option<i64>) = conn
            .query_row(
                "SELECT state, attempt, refusals, candidate FROM unit WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(kept, (String::from("claimed"), 2, 0, None));
        let candidates: i64 = conn
            .query_row("SELECT count(*) FROM candidate", [], |row| row.get(0))
            .unwrap();
        assert_eq!(candidates, 0);
    }

    #[test]
    fn a_file_at_version_2_gains_the_rule_that_a_step_ends_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "candidate");
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('t', 'queued', 0)",
            [],
        )
        .unwrap();
        old.execute(
            "INSERT INTO effect (task, attempt, seq, kind, input, result, started_at, ended_at) VALUES (1, 1, 0, 'x', '{}', '1', 0, 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        assert!(
            conn.execute("UPDATE effect SET result = '2', ended_at = 1", [])
                .is_err()
        );
    }

    fn fresh() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let (conn, _) = open(&dir.path().join("state.db"), Uuid::from_u128(8)).unwrap();
        conn.execute(
            "INSERT INTO unit (title, state, created_at) VALUES ('a', 'queued', 0), ('b', 'queued', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO question (name, title, created_at) VALUES ('api-review', 'The API is reviewed', 0)",
            [],
        )
        .unwrap();
        (dir, conn)
    }

    fn refused(conn: &Connection, sql: &str) -> String {
        conn.execute(sql, [])
            .map(|changed| format!("changed {changed} rows"))
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn what_a_session_asked_is_kept_as_asked() {
        let (_dir, conn) = fresh();
        conn.execute_batch(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'session', '{}', 0);
             INSERT INTO asked (effect, question) VALUES (1, 1);",
        )
        .unwrap();
        let kept = "a session that asked a question stays its asker";
        assert!(refused(&conn, "UPDATE asked SET question = 2").contains(kept));
        assert!(refused(&conn, "DELETE FROM asked").contains(kept));
        assert!(
            refused(&conn, "INSERT INTO asked (effect, question) VALUES (1, 1)").contains("UNIQUE")
        );
        assert!(
            refused(&conn, "INSERT INTO asked (effect, question) VALUES (1, 9)")
                .contains("FOREIGN KEY")
        );
    }

    #[test]
    fn a_question_is_resolved_once_with_its_note_and_never_changed_again() {
        let (_dir, conn) = fresh();
        assert!(
            refused(
                &conn,
                "UPDATE question SET resolved_at = 5, resolution = 'answered'"
            )
            .contains("CHECK"),
            "an answer needs its note"
        );
        assert!(refused(
            &conn,
            "INSERT INTO question (name, title, created_at, resolved_at, resolution, note) VALUES ('open', 'Open', 0, 1, 'answered', 'why')"
        )
        .contains("a question is added open"));
        conn.execute(
            "UPDATE question SET resolved_at = 5, resolution = 'answered', note = 'reviewed by the owner'",
            [],
        )
        .unwrap();
        for sql in [
            "UPDATE question SET resolved_at = NULL, resolution = NULL, note = NULL",
            "UPDATE question SET resolution = 'withdrawn'",
            "UPDATE question SET note = 'changed my mind'",
        ] {
            assert!(
                refused(&conn, sql).contains("a resolved question keeps its answer"),
                "{sql}"
            );
        }
        for sql in [
            "UPDATE question SET name = 'other'",
            "UPDATE question SET title = 'Other'",
        ] {
            assert!(refused(&conn, sql).contains("keeps what it asks"), "{sql}");
        }
        for name in ["Has Caps", "2026", "-x"] {
            assert!(
                refused(
                    &conn,
                    &format!(
                        "INSERT INTO question (name, title, created_at) VALUES ('{name}', 'x', 0)"
                    )
                )
                .contains("CHECK"),
                "{name}"
            );
        }
        conn.execute(
            "INSERT INTO question (title, created_at) VALUES ('Unnamed, found by id', 0), ('Another', 0)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn a_question_with_options_offers_two_or_more_and_is_answered_with_one_of_their_keys() {
        let (_dir, conn) = fresh();
        let options = r#"[{"key":"keep","label":"Keep it","changes":"nothing"},{"key":"cut","label":"Cut it","changes":"the API shrinks"}]"#;
        assert!(
            refused(
                &conn,
                r#"INSERT INTO question (title, created_at, options) VALUES ('One option', 0, '[{"key":"only"}]')"#
            )
            .contains("CHECK")
        );
        assert!(
            refused(
                &conn,
                &format!("INSERT INTO question (title, created_at, options, default_option) VALUES ('q', 0, '{options}', 'other')")
            )
            .contains("default is the key of one of its options")
        );
        conn.execute(
            &format!("INSERT INTO question (title, created_at, options, default_option) VALUES ('Keep the API?', 0, '{options}', 'keep')"),
            [],
        )
        .unwrap();
        for sql in [
            "UPDATE question SET resolved_at = 1, resolution = 'answered', note = 'n' WHERE id = 2",
            "UPDATE question SET resolved_at = 1, resolution = 'answered', note = 'n', chosen = 'other' WHERE id = 2",
            "UPDATE question SET resolved_at = 1, resolution = 'answered', note = 'n', chosen = 'keep' WHERE id = 1",
        ] {
            assert!(
                refused(&conn, sql).contains("answered with the key of one of them"),
                "{sql}"
            );
        }
        assert!(
            refused(
                &conn,
                "UPDATE question SET resolved_at = 1, resolution = 'withdrawn', note = 'n', chosen = 'keep' WHERE id = 2"
            )
            .contains("CHECK")
        );
        conn.execute(
            "UPDATE question SET resolved_at = 1, resolution = 'answered', note = 'n', chosen = 'cut' WHERE id = 2",
            [],
        )
        .unwrap();
    }

    #[test]
    fn a_question_takes_only_its_own_default_and_only_after_the_time_its_asker_set() {
        let (_dir, conn) = fresh();
        let options = r#"[{"key":"keep","label":"Keep it","changes":"nothing"},{"key":"cut","label":"Cut it","changes":"the API shrinks"}]"#;
        let add = |default: &str, after: &str| {
            format!(
                "INSERT INTO question (title, created_at, options, default_option, default_after_ms) VALUES ('Keep the API?', 0, '{options}', {default}, {after})"
            )
        };
        for (default, after) in [("NULL", "60"), ("'keep'", "0")] {
            assert!(
                refused(&conn, &add(default, after)).contains("CHECK"),
                "{default} {after}"
            );
        }
        conn.execute(&add("'keep'", "60"), []).unwrap();
        conn.execute(&add("'keep'", "NULL"), []).unwrap();
        let takes = |chosen: &str, id: i64| {
            format!(
                "UPDATE question SET resolved_at = 1, resolution = 'defaulted', note = 'n', chosen = {chosen} WHERE id = {id}"
            )
        };
        let too_soon = "takes only its own default";
        assert!(refused(&conn, &takes("'keep'", 2)).contains(too_soon));
        conn.execute("UPDATE question SET waited_ms = 60", [])
            .unwrap();
        for sql in [takes("'cut'", 2), takes("NULL", 2), takes("'keep'", 3)] {
            assert!(refused(&conn, &sql).contains(too_soon), "{sql}");
        }
        for (after, id) in [(59, 2), (60, 3)] {
            assert!(
                refused(
                    &conn,
                    &format!("UPDATE question SET default_after_ms = {after} WHERE id = {id}")
                )
                .contains("made longer or taken off"),
                "{after}"
            );
        }
        conn.execute(&takes("'keep'", 2), []).unwrap();
        assert!(
            refused(
                &conn,
                "UPDATE question SET default_after_ms = NULL WHERE id = 2"
            )
            .contains("made longer or taken off")
        );
    }

    #[test]
    fn a_need_names_exactly_one_existing_unit_or_question_once_and_never_its_own_unit() {
        let (_dir, conn) = fresh();
        conn.execute("INSERT INTO need (unit, on_unit) VALUES (2, 1)", [])
            .unwrap();
        conn.execute("INSERT INTO need (unit, on_question) VALUES (2, 1)", [])
            .unwrap();
        for sql in [
            "INSERT INTO need (unit, on_unit) VALUES (2, 1)",
            "INSERT INTO need (unit, on_question) VALUES (2, 1)",
            "INSERT INTO need (unit) VALUES (2)",
            "INSERT INTO need (unit, on_unit, on_question) VALUES (1, 2, 1)",
            "INSERT INTO need (unit, on_unit) VALUES (1, 1)",
            "INSERT INTO need (unit, on_unit) VALUES (1, 9)",
            "INSERT INTO need (unit, on_question) VALUES (1, 9)",
        ] {
            refused(&conn, sql);
        }
        let unmet: i64 = conn
            .query_row(
                "SELECT count(*) FROM unmet_need WHERE unit = 2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unmet, 2);
        conn.execute("UPDATE unit SET state = 'done' WHERE id = 1", [])
            .unwrap();
        conn.execute(
            "UPDATE question SET resolved_at = 1, resolution = 'withdrawn', note = 'ok'",
            [],
        )
        .unwrap();
        let unmet: i64 = conn
            .query_row("SELECT count(*) FROM unmet_need", [], |row| row.get(0))
            .unwrap();
        assert_eq!(unmet, 0);
    }

    #[test]
    fn a_file_at_version_3_gains_needs_and_questions_and_keeps_its_units() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "effect_ends_once");
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let kept: String = conn
            .query_row("SELECT title FROM unit", [], |row| row.get(0))
            .unwrap();
        assert_eq!(kept, "kept");
        let (needs, questions): (i64, i64) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM need), (SELECT count(*) FROM question)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((needs, questions), (0, 0));
    }

    #[test]
    fn a_file_at_version_4_gains_where_a_unit_starts_and_its_units_start_from_nothing_given() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "gates_and_needs");
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let starts_from: Option<String> = conn
            .query_row("SELECT starts_from FROM unit", [], |row| row.get(0))
            .unwrap();
        assert_eq!(starts_from, None);
    }

    #[test]
    fn a_unit_starts_from_a_full_commit_id_written_once() {
        let (_dir, conn) = fresh();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        for refused_sha in ["main", "0123456", &sha.to_uppercase()] {
            assert!(
                refused(
                    &conn,
                    &format!(
                        "INSERT INTO unit (title, state, created_at, starts_from) VALUES ('c', 'queued', 0, '{refused_sha}')"
                    )
                )
                .contains("CHECK"),
                "{refused_sha}"
            );
        }
        conn.execute(
            "INSERT INTO unit (title, state, created_at, starts_from) VALUES ('c', 'queued', 0, ?1)",
            params![sha],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "UPDATE unit SET starts_from = NULL WHERE title = 'c'"
            )
            .contains("keeps the commit it starts from")
        );
    }

    #[test]
    fn a_file_at_version_5_gains_payload_key_labels_and_priority_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "where_a_unit_starts");
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let kept: (String, Option<String>, i64, i64) = conn
            .query_row(
                "SELECT payload, key, priority, (SELECT count(*) FROM label) FROM unit",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(kept, (String::from("null"), None, 0, 0));
    }

    #[test]
    fn a_unit_keeps_its_payload_and_key_and_its_labels_are_names() {
        let (_dir, conn) = fresh();
        conn.execute(
            "INSERT INTO unit (title, state, created_at, payload, key) VALUES ('p', 'queued', 0, '{\"function\":\"clamp\"}', 'toy/clamp')",
            [],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "INSERT INTO unit (title, state, created_at, payload) VALUES ('q', 'queued', 0, '{not json')"
            )
            .contains("CHECK")
        );
        assert!(
            refused(
                &conn,
                "INSERT INTO unit (title, state, created_at, key) VALUES ('q', 'queued', 0, '')"
            )
            .contains("CHECK")
        );
        assert!(
            refused(&conn, "UPDATE unit SET payload = '1' WHERE title = 'p'")
                .contains("keeps the payload")
        );
        assert!(
            refused(&conn, "UPDATE unit SET key = 'toy/roman' WHERE title = 'p'")
                .contains("keeps the key")
        );
        conn.execute("UPDATE unit SET priority = 5 WHERE title = 'p'", [])
            .unwrap();
        conn.execute("INSERT INTO label (unit, name) VALUES (1, 'gpu-2')", [])
            .unwrap();
        for sql in [
            "INSERT INTO label (unit, name) VALUES (1, 'gpu-2')",
            "INSERT INTO label (unit, name) VALUES (1, 'GPU')",
            "INSERT INTO label (unit, name) VALUES (1, '')",
            "INSERT INTO label (unit, name) VALUES (1, '-gpu')",
            "INSERT INTO label (unit, name) VALUES (9, 'gpu')",
        ] {
            refused(&conn, sql);
        }
    }

    #[test]
    fn a_file_at_version_6_moves_its_gates_into_questions_with_their_needs_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "payload_key_priority_and_labels");
        old.execute_batch(
            "INSERT INTO task (title, state, created_at) VALUES ('first', 'queued', 0), ('second', 'queued', 0), ('third', 'queued', 0);
             INSERT INTO gate (name, title, created_at) VALUES ('api-review', 'The API is reviewed', 10), ('go', 'Go ahead', 20), ('2026', 'The year is planned', 25), ('-x', 'Dashed', 26);
             UPDATE gate SET passed_at = 30, passed_note = 'read it' WHERE name = 'go';
             INSERT INTO need (task, on_gate) VALUES (2, 1);
             INSERT INTO need (task, on_task) VALUES (2, 1);
             INSERT INTO need (task, on_gate) VALUES (3, 2);",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        type Moved = (
            i64,
            Option<String>,
            String,
            i64,
            Option<i64>,
            Option<String>,
            Option<String>,
        );
        let questions: Vec<Moved> = conn
            .prepare("SELECT id, name, title, created_at, resolved_at, resolution, note FROM question ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            questions,
            vec![
                (
                    1,
                    Some(String::from("api-review")),
                    String::from("The API is reviewed"),
                    10,
                    None,
                    None,
                    None
                ),
                (
                    2,
                    Some(String::from("go")),
                    String::from("Go ahead"),
                    20,
                    Some(30),
                    Some(String::from("answered")),
                    Some(String::from("read it"))
                ),
                (
                    3,
                    None,
                    String::from("The year is planned"),
                    25,
                    None,
                    None,
                    None
                ),
                (4, None, String::from("Dashed"), 26, None, None, None),
            ],
            "a gate whose name reads as an id or a flag is kept under its id"
        );
        let needs: Vec<(i64, i64, Option<i64>, Option<i64>)> = conn
            .prepare("SELECT id, unit, on_unit, on_question FROM need ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            needs,
            vec![
                (1, 2, None, Some(1)),
                (2, 2, Some(1), None),
                (3, 3, None, Some(2))
            ]
        );
        let unmet: Vec<(i64, Option<i64>, Option<i64>)> = conn
            .prepare("SELECT unit, on_unit, on_question FROM unmet_need ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(unmet, vec![(2, None, Some(1)), (2, Some(1), None)]);
        assert!(
            conn.execute("UPDATE question SET note = 'again' WHERE id = 2", [])
                .is_err(),
            "a passed gate moves in as a resolved question"
        );
        let gates: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name = 'gate'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(gates, 0);
    }

    #[test]
    fn a_file_at_version_7_gains_the_schedule_table_and_keeps_its_units() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "questions_replace_gates");
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let found: (i64, i64, i64) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM unit), (SELECT count(*) FROM schedule), user_version FROM pragma_user_version",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(found, (1, 0, VERSION));
    }

    #[test]
    fn a_schedule_row_ends_only_a_run_it_took_and_its_run_only_rises() {
        let (_dir, conn) = fresh();
        conn.execute(
            "INSERT INTO schedule (name, run, holder, started_at) VALUES ('file-unwritten', 1, 'a', 0)",
            [],
        )
        .unwrap();
        for sql in [
            "INSERT INTO schedule (name, run, holder, started_at) VALUES ('Upper', 1, 'a', 0)",
            "INSERT INTO schedule (name, run, holder, started_at) VALUES ('-dash', 1, 'a', 0)",
            "INSERT INTO schedule (name, run, holder, started_at) VALUES ('zero', 0, 'a', 0)",
            "UPDATE schedule SET ended_run = 2, ended_at = 5",
            "UPDATE schedule SET ended_run = 1",
            "UPDATE schedule SET error = 'boom'",
        ] {
            assert!(refused(&conn, sql).contains("CHECK"), "{sql}");
        }
        conn.execute(
            "UPDATE schedule SET ended_run = 1, ended_at = 5, error = 'boom'",
            [],
        )
        .unwrap();
        assert!(
            refused(&conn, "UPDATE schedule SET run = 1").contains("higher run number"),
            "a run is never taken twice under one number"
        );
        conn.execute("UPDATE schedule SET run = 2, started_at = 9", [])
            .unwrap();
    }

    #[test]
    fn a_file_at_version_8_gains_the_run_tables_and_keeps_its_units() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "schedule");
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let found: (i64, i64, i64, i64) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM unit), (SELECT count(*) FROM run), (SELECT count(*) FROM attempt_not_counted), user_version FROM pragma_user_version",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(found, (1, 0, 0, VERSION));
    }

    #[test]
    fn one_run_is_open_at_a_time_and_a_closed_run_never_changes() {
        let (_dir, conn) = fresh();
        conn.execute(
            "INSERT INTO run (started_at, upped_at, lanes, grace_ms) VALUES (0, 0, 2, 0)",
            [],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "INSERT INTO run (started_at, upped_at, lanes, grace_ms) VALUES (1, 1, 1, 0)"
            )
            .contains("UNIQUE"),
            "a second open run"
        );
        for sql in [
            "INSERT INTO run (started_at, upped_at, lanes, grace_ms, ended_at) VALUES (5, 5, 1, 0, 4)",
            "INSERT INTO run (started_at, upped_at, lanes, grace_ms, only_labels, ended_at) VALUES (0, 0, 1, 0, '{}', 1)",
            "INSERT INTO run (started_at, upped_at, lanes, grace_ms, ended_at) VALUES (0, 0, -1, 0, 1)",
            "INSERT INTO run (started_at, upped_at, lanes, grace_ms, ended_at) VALUES (5, 4, 1, 0, 6)",
            "INSERT INTO lane_left_down (run, lane, why, at) VALUES (1, -1, 'x', 0)",
            "INSERT INTO attempt_not_counted (unit, attempt, why, at) VALUES (1, 1, '', 0)",
        ] {
            assert!(refused(&conn, sql).contains("CHECK"), "{sql}");
        }
        conn.execute("UPDATE run SET lanes = 3, until = 9 WHERE id = 1", [])
            .unwrap();
        conn.execute("UPDATE run SET ended_at = 10 WHERE id = 1", [])
            .unwrap();
        assert!(
            refused(&conn, "UPDATE run SET lanes = 1 WHERE id = 1").contains("start another"),
            "a closed run"
        );
        conn.execute(
            "INSERT INTO run (started_at, upped_at, lanes, grace_ms) VALUES (11, 11, 1, 0)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn a_file_at_version_9_gains_the_check_run_view_over_its_check_steps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "runs");
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        for (seq, kind, input, result) in [
            (
                0,
                "check",
                r#"{"name":"tests","command":["true"],"commit":"c1"}"#,
                Some(r#"{"verdict":"pass","job":4}"#),
            ),
            (
                1,
                "check",
                r#"{"may_change":["a"],"base":"b","commit":"c1"}"#,
                Some(r#"{"verdict":"pass","check":"may change","tree":"t1"}"#),
            ),
            (
                2,
                "check",
                r#"{"name":"tests","command":["true"],"commit":"c2"}"#,
                None,
            ),
            (3, "run", r#"{"name":"tests","commit":"c1"}"#, Some("{}")),
        ] {
            old.execute(
                "INSERT INTO effect (task, attempt, seq, kind, input, started_at) VALUES (1, 1, ?1, ?2, ?3, 0)",
                params![seq, kind, input],
            )
            .unwrap();
            if let Some(result) = result {
                old.execute(
                    "UPDATE effect SET result = ?1, ended_at = 5 WHERE seq = ?2",
                    params![result, seq],
                )
                .unwrap();
            }
        }
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        type CheckRunRow = (String, String, Option<String>, String, i64, i64, i64);
        let rows: Vec<CheckRunRow> = conn
            .prepare(
                "SELECT check_name, commit_id, tree_id, verdict, unit, attempt, ended_at FROM check_run ORDER BY effect",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let text = String::from;
        assert_eq!(
            rows,
            vec![
                (text("tests"), text("c1"), None, text("pass"), 1, 1, 5),
                (
                    text("may change"),
                    text("c1"),
                    Some(text("t1")),
                    text("pass"),
                    1,
                    1,
                    5
                ),
            ],
            "a step in flight and a step of another kind are not check runs"
        );
    }

    #[test]
    fn a_file_at_version_10_gains_an_empty_broken_base_on_each_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "check_run_view");
        old.execute(
            "INSERT INTO task (title, state, created_at) VALUES ('kept', 'queued', 0)",
            [],
        )
        .unwrap();
        old.execute(
            "INSERT INTO candidate (task, attempt, commit_sha, base, handed_at, checked, checks)
             VALUES (1, 1, 'c1', 'b1', 0, '{}', '[]')",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let broken_base: Option<String> = conn
            .query_row(
                "SELECT broken_base FROM candidate WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(broken_base, None);
        let empty = conn.execute("UPDATE candidate SET broken_base = '' WHERE id = 1", []);
        assert!(empty.is_err(), "a broken base names a commit");
    }

    #[test]
    fn a_file_at_version_11_calls_its_tasks_units_and_keeps_every_row_and_rule() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "candidate_broken_base");
        old.execute_batch(
            "INSERT INTO task (title, kind, state, created_at, key) VALUES ('first', 'task', 'queued', 0, 'k1'), ('second', 'review', 'queued', 0, NULL);
             INSERT INTO question (title, asked_by_task, asked_by_attempt, created_at) VALUES ('which?', 1, 1, 0);
             INSERT INTO need (task, on_task) VALUES (2, 1);
             INSERT INTO need (task, on_question) VALUES (2, 1);
             INSERT INTO label (task, name) VALUES (1, 'gpu');
             INSERT INTO attempt_not_counted (task, attempt, why, at) VALUES (1, 1, 'limit', 0);
             INSERT INTO effect (task, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'check', '{\"name\":\"tests\",\"commit\":\"c1\",\"task\":1}', 0);
             UPDATE effect SET result = '{\"verdict\":\"pass\",\"task\":1}', ended_at = 5;
             INSERT INTO candidate (task, attempt, commit_sha, base, handed_at, checked, checks) VALUES (1, 1, 'c1', 'b1', 0, '{}', '[]');
             INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor) VALUES ('task', 1, 0, 'queued', 'claim', 'claimed', 'lane'), ('job', 1, 0, 'starting', 'start', 'running', 'lane');",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |row| row.get(0)).unwrap() };
        let still_old: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_schema WHERE name LIKE '%task%' OR sql LIKE '%task%'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            still_old,
            Vec::<String>::new(),
            "nothing in the schema still spells the old word"
        );
        assert_eq!(
            count("SELECT count(*) FROM pragma_integrity_check WHERE integrity_check != 'ok'"),
            0
        );
        assert_eq!(
            count(
                "INSERT INTO unit (title, state, created_at) VALUES ('later', 'queued', 0) RETURNING kind = 'unit'"
            ),
            1,
            "a unit added after the migration takes the new default kind"
        );
        assert_eq!(
            count("SELECT count(*) FROM unit WHERE kind = 'unit' AND key = 'k1'"),
            1
        );
        assert_eq!(count("SELECT count(*) FROM unit WHERE kind = 'review'"), 1);
        assert_eq!(count("SELECT asked_by_unit FROM question"), 1);
        assert_eq!(count("SELECT count(*) FROM need WHERE unit = 2"), 2);
        assert_eq!(count("SELECT unit FROM unmet_need WHERE on_unit = 1"), 2);
        assert_eq!(count("SELECT unit FROM label WHERE name = 'gpu'"), 1);
        assert_eq!(count("SELECT unit FROM attempt_not_counted"), 1);
        assert_eq!(count("SELECT unit FROM candidate"), 1);
        assert_eq!(
            count("SELECT unit FROM check_run WHERE verdict = 'pass'"),
            1
        );
        assert_eq!(
            count("SELECT json_extract(result, '$.task') FROM effect"),
            1,
            "a finished step keeps the result it was written with"
        );
        assert_eq!(
            count("SELECT count(*) FROM transition WHERE machine = 'unit'"),
            1
        );
        assert_eq!(
            count("SELECT count(*) FROM transition WHERE machine = 'job'"),
            1
        );
        assert!(
            refused(&conn, "UPDATE unit SET key = 'k2' WHERE id = 1")
                .contains("a unit keeps the key")
        );
        assert!(
            refused(&conn, "UPDATE question SET asked_by_unit = 2")
                .contains("a question keeps what it asks")
        );
        assert!(refused(&conn, "INSERT INTO need (unit, on_unit) VALUES (1, 1)").contains("CHECK"));
        assert!(
            refused(&conn, "INSERT INTO need (unit, on_unit) VALUES (1, 9)")
                .contains("FOREIGN KEY")
        );
    }
    #[test]
    fn a_file_at_version_12_reads_which_unit_filed_which_from_its_step_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "tasks_become_units");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('whole', 'queued', 0), ('part', 'queued', 0);
             INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES
               (1, 1, 0, 'add_unit', '{\"key\":\"p\"}', 0),
               (1, 2, 0, 'add_unit', '{\"key\":\"p\"}', 4),
               (1, 2, 1, 'add_unit', '{\"key\":\"q\"}', 6);
             UPDATE effect SET result = '{\"unit\":2,\"filed\":true}', ended_at = 3 WHERE id = 1;
             UPDATE effect SET result = '{\"unit\":2,\"filed\":false}', ended_at = 5 WHERE id = 2;",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let rows: Vec<(i64, i64, String, i64)> = conn
            .prepare("SELECT parent, unit, key, attempt FROM child")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![(1, 2, String::from("p"), 1)],
            "one row per child, from the step that filed it, not from a later attempt that found it again"
        );
    }

    #[test]
    fn a_file_at_version_13_keeps_its_needs_and_gains_needs_on_probes_and_times() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "child_view");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'queued', 0), ('second', 'queued', 0);
             INSERT INTO question (title, created_at) VALUES ('which?', 0);
             INSERT INTO need (unit, on_unit) VALUES (2, 1);
             INSERT INTO need (unit, on_question) VALUES (2, 1);",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |row| row.get(0)).unwrap() };
        assert_eq!(
            count("SELECT user_version FROM pragma_user_version"),
            VERSION
        );
        assert_eq!(count("SELECT count(*) FROM unmet_need WHERE unit = 2"), 2);
        conn.execute_batch(
            "INSERT INTO probe (name, arg) VALUES ('crate-published', 'foo@2.0');
             INSERT INTO need (unit, on_probe) VALUES (1, 1);
             INSERT INTO need (unit, after) VALUES (1, 5000);",
        )
        .unwrap();
        assert_eq!(
            count("SELECT count(*) FROM unmet_need WHERE unit = 1 AND on_probe = 1"),
            1,
            "a probe not yet met leaves its need unmet; a time is compared with now by the claim"
        );
        assert!(
            refused(
                &conn,
                "INSERT INTO need (unit, on_probe, after) VALUES (2, 1, 5)"
            )
            .contains("CHECK")
        );
        assert!(
            refused(&conn, "INSERT INTO need (unit, on_probe) VALUES (2, 9)")
                .contains("FOREIGN KEY")
        );
        assert!(
            refused(&conn, "UPDATE probe SET met_at = 7, checked_at = 7").contains("CHECK"),
            "a met probe records its detail"
        );
        conn.execute(
            "UPDATE probe SET checked_at = 7, met_at = 7, detail = 'published 2.0.1'",
            [],
        )
        .unwrap();
        assert_eq!(count("SELECT count(*) FROM unmet_need WHERE unit = 1"), 0);
        assert!(
            refused(&conn, "UPDATE probe SET checked_at = 9").contains("a met probe stays met")
        );
    }

    #[test]
    fn a_file_at_version_18_names_its_units_branches_as_before_and_gains_a_branch_tag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "fence");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'queued', 0);
             INSERT INTO unit (title, state, created_at, key) VALUES ('keyed', 'queued', 0, 'github:o/r#4');",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let names: Vec<(i64, String)> = conn
            .prepare("SELECT unit, name FROM branch ORDER BY unit")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            names,
            vec![
                (1, String::from("wf/unit-1")),
                (2, String::from("wf/unit-2"))
            ]
        );
        let tag: String = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![super::BRANCH_TAG_KEY],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tag.len(), 6);
    }

    #[test]
    fn a_file_at_version_22_shows_the_key_and_the_reused_step_of_each_check_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "lane_wait");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'queued', 0), ('second', 'queued', 0);
             INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES
               (1, 1, 0, 'check', '{\"name\":\"tests\",\"command\":[\"true\"],\"commit\":\"c1\"}', 0),
               (1, 1, 1, 'check', '{\"name\":\"unit\",\"command\":[\"true\"],\"reads\":[\"src/**\"],\"commit\":\"c1\"}', 2),
               (2, 1, 0, 'check', '{\"name\":\"unit\",\"command\":[\"true\"],\"reads\":[\"src/**\"],\"commit\":\"c2\"}', 4);
             UPDATE effect SET result = '{\"verdict\":\"pass\",\"check\":\"tests\",\"job\":4}', ended_at = 1 WHERE id = 1;
             UPDATE effect SET result = '{\"verdict\":\"pass\",\"check\":\"unit\",\"key\":\"k1\",\"job\":5}', ended_at = 3 WHERE id = 2;
             UPDATE effect SET result = '{\"verdict\":\"pass\",\"check\":\"unit\",\"key\":\"k1\",\"reused_from\":2}', ended_at = 5 WHERE id = 3;",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let rows: Vec<(String, String, Option<String>, Option<i64>)> = conn
            .prepare(
                "SELECT check_name, commit_id, key, reused_from FROM check_run ORDER BY effect",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let text = String::from;
        assert_eq!(
            rows,
            vec![
                (text("tests"), text("c1"), None, None),
                (text("unit"), text("c1"), Some(text("k1")), None),
                (text("unit"), text("c2"), Some(text("k1")), Some(2)),
            ],
            "a check with no key shows none, and a reused pass names the step it came from"
        );
    }

    #[test]
    fn a_file_at_version_23_keeps_its_steps_with_no_build_and_a_step_keeps_the_build_that_began_it()
    {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "check_run_key_and_reuse");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'queued', 0);
             INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'workspace', '{}', 0);",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let kept: (i64, Option<String>) = conn
            .query_row("SELECT count(*), max(build) FROM effect", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(
            kept,
            (1, None),
            "a step from before wf builds were named names none"
        );
        let build = "ab".repeat(32);
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (1, 1, 1, 'session', '{}', 2, ?1)",
            params![build],
        )
        .unwrap();
        let kept = "a step keeps the build that began it";
        assert!(refused(&conn, "UPDATE effect SET build = NULL WHERE seq = 1").contains(kept));
        assert!(
            refused(
                &conn,
                &format!("UPDATE effect SET build = '{build}' WHERE seq = 0")
            )
            .contains(kept)
        );
        for malformed in [String::from("ab12"), "AB".repeat(32), "zz".repeat(32)] {
            assert!(
                refused(
                    &conn,
                    &format!(
                        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (1, 1, 2, 'x', '{{}}', 3, '{malformed}')"
                    )
                )
                .contains("CHECK"),
                "{malformed}"
            );
        }
        conn.execute(
            "UPDATE effect SET result = '{}', ended_at = 4 WHERE seq = 1",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO attempt_not_counted (unit, attempt, why, at, build) VALUES (1, 1, 'another build', 5, ?1)",
            params![build],
        )
        .unwrap();
        assert!(
            refused(&conn, "UPDATE attempt_not_counted SET build = NULL")
                .contains("keeps the build that handed it back")
        );
        assert!(
            refused(
                &conn,
                "INSERT INTO attempt_not_counted (unit, attempt, why, at, build) VALUES (1, 2, 'x', 5, 'ab')"
            )
            .contains("CHECK")
        );
    }

    #[test]
    fn a_file_at_version_24_keeps_its_candidates_with_no_scope_and_a_scope_once_written_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "step_build");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'queued', 0), ('second', 'queued', 0);
             INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks)
               VALUES (1, 1, 'c', 'b', 0, '{}', '[]');",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let scope: Option<String> = conn
            .query_row("SELECT scope FROM candidate WHERE unit = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(scope, None);
        conn.execute(
            "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks, scope)
             VALUES (2, 1, 'd', 'b', 0, '{}', '[]', 'zelda')",
            [],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "UPDATE candidate SET scope = 'shared' WHERE unit = 2"
            )
            .contains("a candidate keeps the scope it was checked under")
        );
        assert!(
            refused(
                &conn,
                "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks, scope)
                 VALUES (2, 2, 'e', 'b', 0, '{}', '[]', '')"
            )
            .contains("CHECK")
        );
    }

    #[test]
    fn a_file_at_version_25_gains_an_empty_branch_queue_whose_turns_are_one_per_lander_and_never_change()
     {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "candidate_scope");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'queued', 0), ('second', 'queued', 0);
             INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks, scope)
               VALUES (1, 1, 'c', 'b', 0, '{}', '[]', 'zelda'), (2, 1, 'd', 'b', 0, '{}', '[]', NULL);",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let turns: i64 = conn
            .query_row("SELECT count(*) FROM branch_turn", [], |row| row.get(0))
            .unwrap();
        assert_eq!(turns, 0);
        conn.execute(
            "INSERT INTO branch_turn (branch, lander, alone, unit, candidate, asked_at)
             VALUES ('main', NULL, 1, 2, 2, 0), ('main', 'zelda', 0, 1, 1, 0)",
            [],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "INSERT INTO branch_turn (branch, lander, alone, unit, candidate, asked_at)
                 VALUES ('main', NULL, 1, 2, 2, 1)"
            )
            .contains("UNIQUE")
        );
        assert!(
            refused(
                &conn,
                "INSERT INTO branch_turn (branch, lander, alone, unit, candidate, asked_at)
                 VALUES ('release', 'zelda', 0, 2, 1, 1)"
            )
            .contains("a turn on the branch is asked for a candidate of the unit it names")
        );
        assert!(refused(&conn, "UPDATE branch_turn SET alone = 0").contains("keeps its place"));
        conn.execute("DELETE FROM branch_turn WHERE lander = 'zelda'", [])
            .unwrap();
    }

    #[test]
    fn a_scope_seat_is_given_once_never_to_the_shared_scope_and_never_changed_or_given_back() {
        let (_dir, conn) = fresh();
        conn.execute(
            "INSERT INTO scope_seat (scope, seat) VALUES ('zelda', 1000000)",
            [],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "INSERT INTO scope_seat (scope, seat) VALUES ('shared', 1000001)"
            )
            .contains("CHECK")
        );
        assert!(
            refused(
                &conn,
                "INSERT INTO scope_seat (scope, seat) VALUES ('link', 1000000)"
            )
            .contains("UNIQUE")
        );
        assert!(
            refused(
                &conn,
                "INSERT INTO scope_seat (scope, seat) VALUES ('link', 7)"
            )
            .contains("CHECK")
        );
        assert!(
            refused(&conn, "UPDATE scope_seat SET seat = 1000005")
                .contains("a scope keeps the seat it was given")
        );
        assert!(refused(&conn, "DELETE FROM scope_seat").contains("is never given back"));
    }

    #[test]
    fn a_run_from_before_stack_lander_and_mine_keeps_both_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "branch_renamed_until_claimed");
        old.execute(
            "INSERT INTO run (started_at, upped_at, lanes, grace_ms) VALUES (10, 10, 2, 0)",
            [],
        )
        .unwrap();
        drop(old);
        assert!(!crate::Store::open_run_keeps_stack_lander(&path).unwrap());
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let kept: (i64, i64, i64) = conn
            .query_row("SELECT lanes, stack_lander, mine FROM run", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!(kept, (2, 0, 0));
        assert!(refused(&conn, "UPDATE run SET mine = 2").contains("CHECK"));
        assert!(refused(&conn, "UPDATE run SET stack_lander = 2").contains("CHECK"));
        conn.execute("UPDATE run SET stack_lander = 1", []).unwrap();
    }

    #[test]
    fn a_file_at_version_26_keeps_its_run_with_no_build_and_a_run_names_a_build_with_its_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "branch_turns_and_scope_seats");
        old.execute(
            "INSERT INTO run (started_at, upped_at, lanes, grace_ms) VALUES (10, 10, 2, 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let kept: (i64, Option<String>, Option<i64>) = conn
            .query_row("SELECT lanes, build, build_at FROM run", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!(
            kept,
            (2, None, None),
            "a run from before wf builds were named names none, so the first keeper moves everything once"
        );
        let build = "ab".repeat(32);
        for malformed in [
            format!("build = '{build}', build_at = NULL"),
            String::from("build = NULL, build_at = 11"),
            format!("build = '{build}', build_at = 9"),
            String::from("build = 'ab12', build_at = 11"),
            format!("build = '{}', build_at = 11", "AB".repeat(32)),
        ] {
            assert!(
                refused(&conn, &format!("UPDATE run SET {malformed}")).contains("CHECK"),
                "{malformed}"
            );
        }
        conn.execute("UPDATE run SET build = ?1, build_at = 11", params![build])
            .unwrap();
        conn.execute(
            "UPDATE run SET build = ?1, build_at = 12",
            params!["cd".repeat(32)],
        )
        .unwrap();
        conn.execute("UPDATE run SET ended_at = 13", []).unwrap();
        assert!(
            refused(&conn, &format!("UPDATE run SET build = '{build}'")).contains("start another"),
            "a closed run keeps the wf build it ended on"
        );
    }

    #[test]
    fn an_older_file_keeps_its_run_with_no_environment_and_a_run_names_a_digest_with_its_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "undoes");
        old.execute(
            "INSERT INTO run (started_at, upped_at, lanes, grace_ms) VALUES (10, 10, 2, 0)",
            [],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let kept: (i64, Option<String>, Option<i64>) = conn
            .query_row(
                "SELECT lanes, environment, environment_at FROM run",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(kept, (2, None, None));
        let digest = "ab".repeat(32);
        for malformed in [
            format!("environment = '{digest}', environment_at = NULL"),
            String::from("environment = NULL, environment_at = 11"),
            format!("environment = '{digest}', environment_at = 9"),
            String::from("environment = 'PATH=/usr/bin', environment_at = 11"),
        ] {
            assert!(
                refused(&conn, &format!("UPDATE run SET {malformed}")).contains("CHECK"),
                "{malformed}"
            );
        }
        conn.execute(
            "UPDATE run SET environment = ?1, environment_at = 11",
            params![digest],
        )
        .unwrap();
    }

    #[test]
    fn a_file_at_version_30_keeps_its_probes_and_gains_why_one_is_not_met_yet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "job_memory");
        old.execute_batch(
            "INSERT INTO probe (name, arg, checked_at) VALUES ('pr', '3@abc', 5);
             INSERT INTO probe (name, arg, checked_at, met_at, detail) VALUES ('pr', '4@def', 6, 6, 'merged');",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let kept: Vec<(String, Option<String>)> = conn
            .prepare("SELECT arg, why FROM probe ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            kept,
            vec![(String::from("3@abc"), None), (String::from("4@def"), None)]
        );
        conn.execute(
            "UPDATE probe SET checked_at = 7, why = 'no check has reported' WHERE id = 1",
            [],
        )
        .unwrap();
        for refused_sql in [
            "UPDATE probe SET why = '' WHERE id = 1",
            "UPDATE probe SET error = 'gh failed' WHERE id = 1",
            "INSERT INTO probe (name, arg, checked_at, met_at, detail, why) VALUES ('pr', '5@a', 8, 8, 'merged', 'not yet')",
        ] {
            assert!(
                refused(&conn, refused_sql).contains("CHECK"),
                "{refused_sql}"
            );
        }
    }

    #[test]
    fn a_file_from_before_probe_answers_keeps_its_probes_and_writes_each_answer_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "first_look");
        old.execute_batch(
            "INSERT INTO probe (name, arg, checked_at, why) VALUES ('pr', '3@abc', 5, 'no check has reported');",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |row| row.get(0)).unwrap() };
        assert_eq!(count("SELECT count(*) FROM probe"), 1);
        assert_eq!(count("SELECT count(*) FROM probe_answer"), 0);
        conn.execute(
            "INSERT INTO probe_answer (probe, at, why) VALUES (1, 6, 'no check has reported')",
            [],
        )
        .unwrap();
        assert_eq!(count("SELECT nothing_reported FROM probe_answer"), 0);
        assert!(refused(&conn, "UPDATE probe_answer SET at = 7").contains("written once"));
        assert!(
            refused(
                &conn,
                "INSERT INTO probe_answer (probe, at, why) VALUES (1, 7, '')"
            )
            .contains("CHECK")
        );
        assert!(
            refused(&conn, "INSERT INTO probe_answer (probe, at) VALUES (9, 7)")
                .contains("FOREIGN KEY")
        );
    }

    #[test]
    fn a_file_at_version_28_keeps_its_lane_waits_and_gains_a_wait_for_a_build_that_names_its_unit()
    {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "build_entry");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'queued', 0);
             INSERT INTO lane_wait (holder, waits_on, unit, attempt, memory, why, started_at)
               VALUES ('lane', 'room', 1, 1, 5, 'no room', 3);",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let kept: (String, i64, String) = conn
            .query_row(
                "SELECT waits_on, memory, why FROM lane_wait WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(kept, (String::from("room"), 5, String::from("no room")));
        conn.execute(
            "INSERT INTO lane_wait (holder, waits_on, unit, attempt, why, started_at)
             VALUES ('lane', 'build', 1, 1, 'waits for the build out', 4)",
            [],
        )
        .unwrap();
        for refused in [
            "INSERT INTO lane_wait (holder, waits_on, why, started_at) VALUES ('other', 'build', 'no unit', 4)",
            "INSERT INTO lane_wait (holder, waits_on, unit, attempt, memory, why, started_at) VALUES ('other', 'build', 1, 1, 5, 'memory', 4)",
            "INSERT INTO lane_wait (holder, waits_on, unit, attempt, why, started_at) VALUES ('lane', 'build', 1, 1, 'twice', 4)",
            "UPDATE lane_wait SET ended_at = 2 WHERE id = 1",
        ] {
            assert!(conn.execute(refused, []).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_file_at_version_27_gains_one_build_entry_per_key_that_is_absent_until_built() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "run_build");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'queued', 0);
             INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'build', '{}', 0);",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let key = "a".repeat(64);
        conn.execute(
            "INSERT INTO cache_entry (key, state, builder) VALUES (?1, 'building', 1)",
            params![key],
        )
        .unwrap();
        for (refused, why) in [
            (
                "INSERT INTO cache_entry (key, state) VALUES ('short', 'absent')",
                "a key is a sha-256 in hex",
            ),
            (
                "UPDATE cache_entry SET state = 'absent'",
                "an absent entry has no builder",
            ),
            (
                "UPDATE cache_entry SET state = 'published'",
                "a published entry was last used at a time",
            ),
            (
                "INSERT INTO cache_entry (key, state, builder) VALUES (?1, 'building', 1)",
                "one row per key",
            ),
            (
                "UPDATE cache_entry SET key = replace(key, 'a', 'c')",
                "an entry keeps its key",
            ),
        ] {
            let written = if refused.contains("?1") {
                conn.execute(refused, params![key])
            } else {
                conn.execute(refused, [])
            };
            assert!(written.is_err(), "{why}: {refused}");
        }
        conn.execute(
            "UPDATE cache_entry SET state = 'published', used_at = 5",
            [],
        )
        .unwrap();
        let units: i64 = conn
            .query_row("SELECT count(*) FROM unit", [], |row| row.get(0))
            .unwrap();
        assert_eq!(units, 1);
    }

    #[test]
    fn a_file_at_version_32_keeps_its_build_entries_as_cache_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "build_entry_writer_and_inputs");
        old.execute(
            "INSERT INTO build_entry (key, state, used_at, writer, name, inputs) VALUES (?1, 'published', 5, '{\"pid\":1}', 'summary', '{\"inputs\":[]}')",
            params!["a".repeat(64)],
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let kept: (String, String) = conn
            .query_row("SELECT state, name FROM cache_entry", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(kept, (String::from("published"), String::from("summary")));
        let refused = conn
            .execute("UPDATE cache_entry SET key = printf('%064d', 1)", [])
            .unwrap_err();
        assert!(
            refused.to_string().contains("a cache entry keeps its key"),
            "{refused}"
        );
        let refused = conn
            .execute("UPDATE cache_entry SET name = 'other'", [])
            .unwrap_err();
        assert!(
            refused.to_string().contains("keeps the name and inputs"),
            "{refused}"
        );
        let names: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_schema WHERE name LIKE '%_entry%' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            names,
            [
                "cache_entry",
                "cache_entry_by_builder",
                "cache_entry_by_name",
                "cache_entry_by_use",
                "cache_entry_keeps_its_inputs",
                "cache_entry_keeps_its_key",
                "sqlite_autoindex_cache_entry_1",
            ]
        );
        let unknown_step = conn
            .execute(
                "INSERT INTO cache_entry (key, state, builder) VALUES (printf('%064d', 2), 'building', 999)",
                [],
            )
            .unwrap_err();
        assert!(
            unknown_step.to_string().contains("FOREIGN KEY"),
            "{unknown_step}"
        );
    }

    #[test]
    fn a_file_at_version_31_keeps_its_entries_and_lets_a_process_write_a_key_with_its_name_and_inputs()
     {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "probe_why");
        old.execute_batch(&format!(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'queued', 0);
             INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'build', '{{}}', 0);
             INSERT INTO build_entry (key, state, builder, used_at) VALUES ('{}', 'published', 1, 5);",
            "a".repeat(64)
        ))
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let kept: (String, i64, Option<String>) = conn
            .query_row("SELECT state, builder, name FROM cache_entry", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!(kept, (String::from("published"), 1, None));
        let key = "b".repeat(64);
        conn.execute(
            "INSERT INTO cache_entry (key, state, writer, name, inputs) VALUES (?1, 'building', '{\"pid\":1}', 'summary', '{\"inputs\":[]}')",
            params![key],
        )
        .unwrap();
        for (refused, why) in [
            (
                "UPDATE cache_entry SET builder = 1 WHERE key = ?1",
                "a key is written by a step or by a process, never both",
            ),
            (
                "UPDATE cache_entry SET name = 'other' WHERE key = ?1",
                "an entry keeps the name its key was made from",
            ),
            (
                "UPDATE cache_entry SET inputs = '{}' WHERE key = ?1",
                "an entry keeps the inputs its key was made from",
            ),
            (
                "UPDATE cache_entry SET state = 'absent' WHERE key = ?1",
                "an absent entry has no writer",
            ),
            (
                "INSERT INTO cache_entry (key, state, name) VALUES (printf('%064d', 1), 'absent', 'named')",
                "a name comes with its inputs",
            ),
        ] {
            let written = if refused.contains("?1") {
                conn.execute(refused, params![key])
            } else {
                conn.execute(refused, [])
            };
            assert!(written.is_err(), "{why}: {refused}");
        }
        conn.execute(
            "UPDATE cache_entry SET state = 'absent', writer = NULL WHERE key = ?1",
            params![key],
        )
        .unwrap();
    }

    #[test]
    fn a_file_at_version_36_lets_only_a_queued_unit_never_claimed_take_a_new_branch_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "effect_session_start");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('never claimed', 'queued', 0);
             INSERT INTO unit (title, state, created_at, attempt) VALUES ('handed back', 'queued', 0, 1);
             INSERT INTO unit (title, state, created_at) VALUES ('fenced', 'queued', 0);
             INSERT INTO unit (title, state, created_at) VALUES ('stuck', 'stuck', 0);
             INSERT INTO fence (unit, repo, issue, claim, at) VALUES (3, 'o/r', 3, printf('%040d', 1), 0);
             INSERT INTO branch (unit, name) SELECT id, 'wf/unit-abc-' || id FROM unit;",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        conn.execute(
            "UPDATE branch SET name = 'wf/github-o-r-1' WHERE unit = 1",
            [],
        )
        .unwrap();
        for unit in 2..=4 {
            assert!(
                refused(
                    &conn,
                    &format!("UPDATE branch SET name = 'wf/renamed' WHERE unit = {unit}")
                )
                .contains("keeps the branch name it was claimed under"),
                "unit {unit}"
            );
        }
        assert!(
            refused(&conn, "UPDATE branch SET unit = 2 WHERE unit = 1")
                .contains("keeps the branch name")
        );
    }

    #[test]
    fn a_file_at_version_34_keeps_its_fences_without_guessing_which_drafts_to_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let old = file_as_of(&path, "session_check_tree");
        old.execute_batch(
            "INSERT INTO unit (title, state, created_at) VALUES ('first', 'dropped', 0);
             INSERT INTO fence (unit, repo, issue, claim, pull_request, url, at)
             VALUES (1, 'o/r', 2, printf('%040d', 1), 3, 'https://github.test/o/r/pull/3', 0);",
        )
        .unwrap();
        drop(old);
        let (conn, _) = open(&path, Uuid::from_u128(8)).unwrap();
        let kept: (i64, i64) = conn
            .query_row(
                "SELECT pull_request, (SELECT count(*) FROM draft_close) FROM fence",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            kept,
            (3, 0),
            "only retry a close wf tried and could not finish"
        );
    }

    #[test]
    fn a_job_has_one_open_wait_for_a_build_folder_and_a_wait_ends_once() {
        let (_dir, conn) = fresh();
        conn.execute_batch(
            "INSERT INTO job (name, state, spec, launched_at) VALUES ('waits', 'running', '{}', 0);
             INSERT INTO job_folder_wait (job, folder, held_by, started_at) VALUES (1, '/t', 'process 5', 5);",
        )
        .unwrap();
        let again = "INSERT INTO job_folder_wait (job, folder, held_by, started_at) VALUES (1, '/t', 'process 6', 9)";
        assert!(refused(&conn, again).contains("UNIQUE"));
        assert!(refused(&conn, "UPDATE job_folder_wait SET ended_at = 4").contains("CHECK"));
        assert!(refused(&conn, "UPDATE job_folder_wait SET holder = 1").contains("CHECK"));
        assert!(refused(&conn, "UPDATE job_folder_wait SET started_at = 1").contains("ends once"));
        conn.execute("UPDATE job_folder_wait SET ended_at = 8", [])
            .unwrap();
        assert!(refused(&conn, "UPDATE job_folder_wait SET ended_at = 9").contains("ends once"));
        conn.execute(again, []).unwrap();
    }

    #[test]
    fn a_call_for_a_check_keeps_its_start_and_never_ends_before_it() {
        let (_dir, conn) = fresh();
        conn.execute_batch(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'session', '{}', 0);
             INSERT INTO session_check_call (effect, started_at, until) VALUES (1, 5, 9);
             UPDATE session_check_call SET until = 7;",
        )
        .unwrap();
        assert!(
            refused(&conn, "UPDATE session_check_call SET started_at = 1")
                .contains("keeps its session and its start")
        );
        assert!(refused(&conn, "UPDATE session_check_call SET until = 4").contains("CHECK"));
    }

    #[test]
    fn an_owners_check_run_keeps_its_start_and_ends_once() {
        let (_dir, conn) = fresh();
        conn.execute_batch(
            "INSERT INTO job (name, state, spec, launched_at) VALUES ('check', 'running', '{}', 0);
             INSERT INTO owner_check_run (job, session, check_name, command, time_limit_ms, started_on)
             VALUES (1, 'a session', 'tests', '[\"cargo\",\"test\"]', 60000, printf('%040d', 1));",
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "UPDATE owner_check_run SET started_on = printf('%040d', 2)"
            )
            .contains("keeps what it was started as")
        );
        assert!(
            refused(
                &conn,
                "UPDATE owner_check_run SET package_files = printf('%040d', 2)"
            )
            .contains("keeps the files of its package")
        );
        assert!(
            refused(
                &conn,
                "UPDATE owner_check_run SET ended_on = printf('%040d', 1)"
            )
            .contains("CHECK"),
            "files it ended on without a verdict"
        );
        conn.execute(
            "UPDATE owner_check_run SET verdict = 'fail', ended_on = printf('%040d', 2)",
            [],
        )
        .unwrap();
        assert!(
            refused(&conn, "UPDATE owner_check_run SET verdict = 'pass'").contains("ends once")
        );
    }

    #[test]
    fn a_session_check_run_fails_once_on_the_tree_it_started_on_and_never_passes_after() {
        let (_dir, conn) = fresh();
        conn.execute_batch(
            "INSERT INTO job (name, state, spec, launched_at) VALUES ('check', 'running', '{}', 0);
             INSERT INTO session_check_tree (job, unit, check_name, command, time_limit_ms, started_on)
             VALUES (1, 1, 'tests', '[\"cargo\",\"test\"]', 60000, printf('%040d', 1));",
        )
        .unwrap();
        let elsewhere = "UPDATE session_check_tree SET failed_on = printf('%040d', 2)";
        assert!(refused(&conn, elsewhere).contains("CHECK"));
        conn.execute("UPDATE session_check_tree SET failed_on = started_on", [])
            .unwrap();
        let passes = "UPDATE session_check_tree SET passed_on = started_on";
        assert!(refused(&conn, passes).contains("CHECK"));
        let again = "UPDATE session_check_tree SET failed_on = NULL";
        assert!(refused(&conn, again).contains("fails once"));
    }

    #[test]
    fn a_wait_for_a_check_is_one_at_a_time_for_a_server_in_a_checkout_and_ends_once() {
        let (_dir, conn) = fresh();
        let begin = "INSERT INTO check_wait (job, server, checkout, began_at, state) VALUES (1, 's', '/repo', 0, 'waiting')";
        conn.execute_batch(
            "INSERT INTO job (name, state, spec, launched_at) VALUES ('check', 'running', '{}', 0)",
        )
        .unwrap();
        conn.execute(begin, []).unwrap();
        assert!(refused(&conn, begin).contains("UNIQUE"));
        assert!(refused(&conn, "UPDATE check_wait SET server = 't'").contains("keeps who waits"));
        assert!(refused(&conn, "UPDATE check_wait SET state = 'left'").contains("CHECK"));
        conn.execute("UPDATE check_wait SET state = 'left', ended_at = 1", [])
            .unwrap();
        assert!(refused(&conn, "UPDATE check_wait SET state = 'told'").contains("ends once"));
        conn.execute(begin, []).unwrap();
    }

    #[test]
    fn a_session_check_run_keeps_the_tree_it_started_on_and_passes_once_on_that_tree() {
        let (_dir, conn) = fresh();
        let tree = "a".repeat(40);
        let other = "b".repeat(40);
        conn.execute(
            "INSERT INTO job (name, state, spec, launched_at) VALUES ('check', 'running', '{}', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_check_tree (job, unit, check_name, command, time_limit_ms, started_on) VALUES (1, 1, 'tests', '[\"cargo\",\"test\"]', 60000, ?1)",
            params![tree],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                &format!("UPDATE session_check_tree SET passed_on = '{other}'")
            )
            .contains("CHECK"),
            "a run passes only on the tree it started on"
        );
        assert!(
            refused(
                &conn,
                &format!("UPDATE session_check_tree SET started_on = '{other}'")
            )
            .contains("keeps the tree it started on")
        );
        conn.execute(
            "UPDATE session_check_tree SET passed_on = ?1",
            params![tree],
        )
        .unwrap();
        assert!(
            refused(&conn, "UPDATE session_check_tree SET passed_on = NULL")
                .contains("passes once")
        );
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'check', '{\"name\":\"tests\",\"commit\":\"c\"}', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE effect SET result = '{\"verdict\":\"pass\",\"check\":\"tests\",\"reused_session_run\":1}', ended_at = 1",
            [],
        )
        .unwrap();
        let reused: Option<i64> = conn
            .query_row("SELECT reused_session_run FROM check_run", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(reused, Some(1));
    }

    #[test]
    fn a_claim_request_keeps_what_it_saw_ends_once_and_is_the_only_one_for_its_issue() {
        let (_dir, conn) = fresh();
        let begin = |token: &str| {
            format!(
                "INSERT INTO claim_request (key, pull_request, holder, tip, last_sign_at, token, state, began_at)
                 VALUES ('github:o/r#7', 1, 'keeper', '{}', 1, '{token}', 'asking', 2)",
                "a".repeat(40)
            )
        };
        conn.execute(&begin("t1"), []).unwrap();
        assert!(refused(&conn, &begin("t2")).contains("UNIQUE"));
        for (update, why) in [
            (
                "UPDATE claim_request SET last_sign_at = 9",
                "keeps what it saw",
            ),
            ("UPDATE claim_request SET state = 'asked'", "CHECK"),
            ("UPDATE claim_request SET state = 'answered'", "CHECK"),
        ] {
            assert!(refused(&conn, update).contains(why), "{update}");
        }
        conn.execute(
            "UPDATE claim_request SET state = 'answered', ended_at = 3",
            [],
        )
        .unwrap();
        assert!(
            refused(
                &conn,
                "UPDATE claim_request SET state = 'asked', asked_at = 4, ended_at = NULL"
            )
            .contains("ends once")
        );
        conn.execute(&begin("t2"), []).unwrap();
    }

    #[test]
    fn an_asked_review_keeps_its_files_ends_once_and_is_the_only_one_its_session_has_under_way() {
        let (_dir, conn) = fresh();
        let begin = |copy: &str| {
            format!(
                "INSERT INTO asked_review (session, change_is_for, files, commit_read, diffed_from, copy, started_at, state)
                 VALUES ('s1', 'a greeting', '{0}', '{0}', '{0}', '{copy}', 1, 'reading')",
                "a".repeat(40)
            )
        };
        conn.execute(&begin("c1"), []).unwrap();
        assert!(refused(&conn, &begin("c2")).contains("UNIQUE"));
        for (update, why) in [
            (
                format!("UPDATE asked_review SET files = '{}'", "b".repeat(40)),
                "keeps the files it was started on",
            ),
            (
                String::from("UPDATE asked_review SET state = 'counted', ended_at = 2"),
                "CHECK",
            ),
            (
                String::from("UPDATE asked_review SET state = 'no_verdict', ended_at = 2"),
                "CHECK",
            ),
        ] {
            assert!(refused(&conn, &update).contains(why), "{update}");
        }
        conn.execute(
            "UPDATE asked_review SET state = 'counted', verdict = 'fix', said = 'x', handed_in_at = 2, ended_at = 3",
            [],
        )
        .unwrap();
        assert!(refused(&conn, "UPDATE asked_review SET verdict = 'pass'").contains("ends once"));
        conn.execute("UPDATE asked_review SET told_at = 4", [])
            .unwrap();
        conn.execute(&begin("c2"), []).unwrap();
    }

    #[test]
    fn a_finding_starts_open_keeps_its_words_and_is_settled_once_with_an_answer() {
        let (_dir, conn) = fresh();
        conn.execute(
            "INSERT INTO asked_review (session, change_is_for, files, commit_read, diffed_from, copy, started_at, state, work_tree, branch)
             VALUES ('s1', 'a greeting', ?1, ?1, ?1, 'c1', 1, 'reading', 'tree', 'greets')",
            params!["a".repeat(40)],
        )
        .unwrap();
        let add = |state: &str| {
            format!(
                "INSERT INTO review_finding (review, file, finding, state) VALUES (1, 'a.txt', 'greets nobody', '{state}')"
            )
        };
        assert!(refused(&conn, &add("settled")).contains("starts open"));
        conn.execute(&add("open"), []).unwrap();
        for (update, why) in [
            ("SET finding = 'x'", "keeps its number and its words"),
            ("SET state = 'claimed_fixed'", "CHECK"),
            ("SET state = 'settled'", "CHECK"),
        ] {
            let update = format!("UPDATE review_finding {update}");
            assert!(refused(&conn, &update).contains(why), "{update}");
        }
        conn.execute(
            "UPDATE review_finding SET state = 'settled', answer = 'it greets', answered_at = 2",
            [],
        )
        .unwrap();
        assert!(
            refused(&conn, "UPDATE review_finding SET state = 'open'").contains("stays settled")
        );
        assert!(refused(&conn, "UPDATE asked_review SET branch = 'x'").contains("keeps the files"));
    }

    #[test]
    fn a_command_for_a_person_keeps_what_was_asked_runs_once_and_ends_once() {
        let (_dir, conn) = fresh();
        let ask = "INSERT INTO person_command (session, reason, command, dir, state, asked_at, expires_at)
             VALUES ('s1', 'to sign in', 'login', '/repo', 'asked', 1, 9)";
        conn.execute(ask, []).unwrap();
        for (update, why) in [
            ("SET command = 'other'", "keeps what the person is shown"),
            ("SET state = 'running'", "CHECK"),
            ("SET state = 'declined'", "CHECK"),
        ] {
            let update = format!("UPDATE person_command {update}");
            assert!(refused(&conn, &update).contains(why), "{update}");
        }
        conn.execute(
            "UPDATE person_command SET state = 'running', began_at = 2, pid = 7, process_started = 1",
            [],
        )
        .unwrap();
        for (update, why) in [
            (
                "SET state = 'asked', began_at = NULL, pid = NULL, process_started = NULL",
                "runs once",
            ),
            ("SET began_at = 3", "runs once"),
            ("SET state = 'ended', ended_at = 3", "CHECK"),
            (
                "SET state = 'ended', ended_at = 3, exit_code = 0, why = 'x'",
                "CHECK",
            ),
        ] {
            let update = format!("UPDATE person_command {update}");
            assert!(refused(&conn, &update).contains(why), "{update}");
        }
        conn.execute(
            "UPDATE person_command SET state = 'ended', ended_at = 3, exit_code = 3",
            [],
        )
        .unwrap();
        assert!(refused(&conn, "UPDATE person_command SET exit_code = 0").contains("ends once"));
    }
}
