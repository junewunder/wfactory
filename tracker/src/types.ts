// The tracker's data, as it's kept in tracker/ (see store.ts) and held in memory while a
// command runs. Optional fields are left out of the files when unset.

export type Check = "computed" | "independent" | "recorded";
export type RecordState = "claimed" | "review" | "done" | "broken" | "blocked" | "dropped" | "parked";

// How a computed unit's check is run (probes.ts).
export interface Probe {
  cmd?: string;
  file?: string;
  json?: string;
  count?: string;
  match?: string;
  min?: number;
  inputs?: string[];
  timeout?: number;
}

export interface Note {
  at: string;
  by: string;
  text: string;
}

// Something a session or the loop is doing, alive while its process (pid, start) is, or on
// another machine while that machine's heartbeat is fresh (claimAlive).
export interface Liveness {
  at: string;
  by?: string;
  host?: string;
  pid?: number;
  start?: string;
  ended?: string;
  beats?: boolean;
  session?: string;
  lane?: string;     // a landing claim's lane (<host>/<n>): its clone holds the finished copy
}

// Who worked a unit in review, kept with the claim of the session checking it.
export interface Reviewing {
  by?: string;
  at?: string;
  evidence?: string;
}

// A unit's record: what has happened to it. No record is ready (or whatever needs make it).
export interface UnitRecord extends Liveness {
  state: RecordState;
  why?: string;
  on?: string;
  // Parked by a decision (decide --park): the park holds while the decision is in force.
  decision?: string;
  evidence?: string;
  checker?: string;
  worker?: string;
  branch?: string;
  reviewing?: Reviewing;
  resumed?: string;
  dirty?: string[];
  prevSession?: string;
  pushed?: boolean;
  // Merging (done or in review, its branch not on main yet): the lane landing its branch, so two
  // don't both try. The lane that worked it holds it from its claim on, while it lives (landing).
  landing?: Liveness;
  // When its session handed it back with its work kept (unclaim): it shows by its needs and
  // resources, not as interrupted, and whoever claims it next carries on from that work.
  handedBack?: string;
  was?: string;
  via?: string;
  // When its branch landed on main (merged): the tracker's record of the landing. It goes with the
  // record: a later claim, a reopen or a done by hand writes a new one without it, so a unit done
  // with this set is done by the work that landed (state --landed; the store goes by it).
  landed?: string;
  // Written by an overrule (tracker overrule): the record the loop lands without another review.
  // Any later record (a claim, a done, a check sent back) is a new one, without it.
  overruled?: boolean;
}

export interface SetAside {
  path: string;
  host: string;
  at: string;
  commit?: string;
  by?: string;
  mixed?: boolean;   // with other units' outputs, or work nothing accounts for: never put back
}

export interface Unit {
  id: string;
  title: string;
  kind?: "gate";
  detail?: string;
  check?: Check;
  probe?: Probe;
  needs?: string[];
  uses?: string[];
  tags?: string[];
  model?: string;
  host?: string;
  caps?: string[];
  data?: string;
  reads?: string[];
  lane?: string;
  branch?: string;
  priority?: number;
  // The least minutes a session of it needs (--min-minutes): before last call, the loop takes it
  // only with that long left before the lane loses what it uses (sessions.ts, leastSecs).
  minMinutes?: number;
  template?: string;
  params?: Record<string, unknown>;
  record?: UnitRecord;
  notes?: Note[];
  // Where its outputs went when its last session ended unfinished and the store's copy was put
  // back (store.sh): the set in work/.store/aside/ on host, built from commit in session by.
  aside?: SetAside;
  // The loop's review of its finished branch asked for fixes (review-fix): how many times, and the
  // last findings, which its card shows. A second time blocks it for the overseer. sent: the done
  // record the review sent back (its evidence, who worked it, where, its branch), kept so the
  // overseer can weigh the findings against the evidence, and overrule them (overrule): overruled
  // says why, and the loop lands the branch without reviewing it again.
  // change: the loop's hash of what the sent-back branch changes; an overrule holds for it alone.
  // read: what the review read when it last sent the unit back (the branch's commit, the
  // Evidence), kept through a reopen as the findings are: the loop narrows the next review of the
  // branch to the fixes asked and what changed since (state --sent-back).
  review?: { fixes: number; at: string; findings: string; sent?: { evidence?: string; by?: string; host?: string; branch: string; change?: string }; read?: { commit: string; evidence?: string }; overruled?: { why: string; at: string; by: string; change: string } };
  // The project's check before it lands (project.json ci.land) failed: how many times in a row,
  // and the last failure's line. A third time blocks it for the overseer; landing clears it.
  landCheck?: { fails: number; at: string; evidence: string };
  // When the current round of work on it began: its first claim since it last landed (merged) or
  // was reopened from done. Later claims (a session that ran out, a failed check before landing, a
  // review's fixes) keep it, so that check (FACTORY_UNIT_SINCE) sees what every attempt left.
  round?: string;
  // A ci-fix other groups' CI failures joined, the same cause (ci.ts): their CI comes due when it's done.
  also?: string[];
  // Its place in its group, set as it's loaded; never written.
  _i?: number;
}

export interface CiRun extends Liveness {
  commit?: string;
}
export interface CiPass {
  commit?: string;
  at: string;
  by: string;
  evidence: string;
  steps: string[];
  done: string[];
  open: string[];
  secs?: number;   // how long the run took, for when last call has to begin
  cmds?: Record<string, string>;   // a hash of each step's command it ran: a changed one makes CI due
}
export interface CiFail {
  commit?: string;
  at: string;
  by: string;
  step?: string;
  evidence: string;
  retry?: string;
  secs?: number;
  log?: string;     // where the failing run's whole output is (ci-fail --log), on host
  host?: string;
  known?: string;   // known failing: it failed again on this step after its ci-fix was done (why)
  cmds?: Record<string, string>;   // a hash of each step's command then: a changed one retries it
}
// A run cut off before it had a result (pause asap, the lane stopped, the machine went down).
export interface CiCut {
  at: string;      // when it started
  by?: string;
  host?: string;
  step?: string;   // the step it was on
  why: string;
}
// A run that couldn't run to a result, which says nothing of the group's work (ci-norun): a step
// out of time ("time"), killed by a signal ("killed"), or one that said it didn't run (exit 79,
// "unmet"). n: how many runs in a row ended so on this step.
export interface CiNorun {
  at: string;
  ran?: string;     // when the run started: a unit done since is news to it
  by?: string;
  host?: string;
  step: string;
  kind: "time" | "killed" | "unmet";
  why: string;
  n: number;
  commit?: string;
  retry?: string;
  log?: string;
  cmds?: Record<string, string>;
}
// Work outside the group changed what its build makes (ci-touch, or the loop's ci.affected hook):
// the latest such change, which makes CI stale like a unit of its own finishing.
export interface CiTouch {
  at: string;
  by?: string;
  commit?: string;  // main's code commit that has the change
  why: string;
}
export interface GroupCi {
  steps: string[];
  uses?: string[];
  passed?: CiPass;
  failed?: CiFail;
  running?: CiRun;
  cut?: CiCut;
  norun?: CiNorun;
  touched?: CiTouch;
}

export interface Group {
  id: string;
  title: string;
  template?: string;
  params?: Record<string, unknown>;
  priority?: number;
  order?: number;
  host?: string;
  data?: Record<string, string>;
  needs?: string[];
  ci?: GroupCi;
  units: Unit[];
}

export interface Resource {
  title?: string;
  free?: { cmd?: string };
  named_by?: string | string[];
  // "lane": every lane has its own copy (lane N's own game, say): a lane holding it never makes it
  // busy for another lane; its lock is res-<name>@<lane>.lock. Default "machine": one per machine.
  per?: "machine" | "lane";
}

// A CI step as project.json defines it (ci.steps.<name>).
export interface CiStepDef {
  cmd: string;
  publish?: boolean;
  uses?: string[];
  hold?: unknown;  // gone: every run takes its steps' resources as it starts (lint says so)
  caps?: string[];
  timeout?: number;
  retries?: number;
  on_fail?: "unit" | "owner";
  mem?: string;    // its share of the machine's memory budget and its cap (else its past peaks, no cap)
}

export interface StoreInput {
  local: string;
  parts?: Record<string, string>;
}
export interface StoreConfig {
  remote?: string;
  paths?: Record<string, string>;
  inputs?: Record<string, StoreInput>;
  reads?: string | string[];
  rebuilt?: unknown[];
}

export interface Loop {
  title?: string;
  spec?: string;
  groups?: string[];
}

export interface Project {
  schema?: number;
  name: string;
  title?: string;
  resources?: Record<string, Resource>;
  focus?: string[]; // old: load() turns it into group priorities
  ranking?: number; // RANKING once load() has turned old urgent unit priorities into the one order
  loops?: Record<string, Loop>;
  store?: StoreConfig;
  ci?: {
    steps?: Record<string, CiStepDef>;
    // A command, {old} and {new} filled with two of main's code commits, that prints a line
    // "<group>\t<why>" per group whose build that range changes (the loop runs it as main moves).
    affected?: string;
    // The check before a unit lands: {group} is its group (or its data group), "timeout" minutes.
    land?: { cmd: string; timeout?: number };
    // Selectors of units that come after a group's CI, using what it ships (a finish line playing
    // the published build): not work left for it, and not a change to it (ci.ts ciAfter).
    after?: string | string[];
  };
  // Files of words a tracker write must not add, the first that exists; ~ and $VAR expand, and a
  // path with an unset variable is skipped. For a public origin (store.ts privateWordAdded).
  private_words?: string[];
  // Check units (checks.ts): which units are checks (selectors, default tag:check), and a hook,
  // {unit} and {group} filled, that says whether a check has what it needs to be judged.
  checks?: { units?: string | string[]; ready?: string; ready_timeout?: number };
  // The last of main's code commits the ci.affected hook covered (ci-affected records it).
  ci_affected_at?: string;
  // Minutes a group's CI may stay stale while the group still has work before it comes due
  // (default 120; 0: only once the group is done for the night).
  ci_every?: number;
  // Minutes CI of a group with no work left, made stale only by changes from outside it, waits
  // after its last pass before it comes due mid-run; 0 = only in last call; unset = at once.
  ci_idle_every?: number;
  // The least minutes a unit's session needs, when neither the unit (minMinutes) nor its past
  // sessions say (default 45): before last call, a unit last call holds back isn't taken with less
  // left before it; and a merge unit (it runs the project's check) isn't taken with less left
  // before the stop.
  min_unit_minutes?: number;
  publish?: string;
  // The lanes held off (`lanes off`) for work done by hand beside the factory (a sweep, a sprint):
  // while it's set no lane starts, and a running one stops after its unit. were: the lanes
  // running when it was set, with their stop times, for whoever starts them again.
  lanes_off?: LanesOff;
  // Check-ins with the owner (prune --checked-in): when the last was, every how many days of runs
  // one is offered (default 3), and how many decisions on one open unit's card make one due at
  // once (default 40).
  checkin_at?: string;
  // The most decisions on one open unit's card then: past prune_at, a check-in is due again only
  // once a card carries more.
  checkin_most?: number;
  checkin_days?: number;
  prune_at?: number;
}

export interface LanesOff { at: string; by: string; for: string; were: { machine: string; lanes: number; until?: number }[] }

export interface Option {
  key: string;
  label: string;
  changes: string;
  drops?: string[];
  releases?: string[];
  // The owner putting it off (ask --parks <key>): answered so, the units it blocks are parked.
  parks?: true;
}

export interface Question {
  id: string;
  title: string;
  context?: string;
  example?: string;
  options?: Option[];
  default?: string;
  scope?: string[];
  blocks?: string[];
  // unit: the one the asking session held (claimed by its tag, among --blocks).
  asked?: { at: string; by: string; host?: string; unit?: string };
  answer: null | { key: string; note?: string; by: string; via?: string; at: string; decision: string };
  withdrawn?: { at: string; by: string; why: string };
}

export interface Decision {
  id: string;
  title: string;
  why: string;
  by: string;
  at: string;
  question?: string;
  scope?: string[];
  replaces?: string;
  via?: string;
  // From an answer whose option puts the work off (ask --parks): what it's tied to isn't offered
  // while it's in force (postpone.ts).
  postpones?: true;
  // The units that answer parked, by ID: the only ones the postponement holds back.
  parked?: string[];
  // When it stops holding (decide --until): it leaves the cards then, and stays in `decisions --all`.
  until?: string;
  // Taken off the cards by pruning (prune --apply): a later decision says the same or more
  // (superseded), it repeats one (merged), or the code and its tests now hold it (code).
  retired?: { kind: "superseded" | "merged" | "code"; at: string; by: string; other?: string; where?: string };
  // What the owner said to keep it through (prune --keep): the pass doesn't propose it for that again.
  kept?: { kind: string; at: string; by: string }[];
}

export interface Lease {
  id: string;
  host: string;
  at: string;
  beat?: string;
  by?: string;
  from?: string;
  // Held by hand (`store hold`, for a sweep or a sprint): when, and by which session. A held lease
  // never goes stale; it lasts until it's given back (`store give`, or `lease release --held`).
  hold?: { at: string; by: string };
}

// A line of the tracker's log. Some lines say in fields what their text says in words, for
// readers of the log (the scorecard) that would otherwise match the words; older lines lack them:
//   reopen, block by review-fix: reason "review-fix", round (1 sent back, 2 stuck the second time)
//   check: done true, when its check passing made the unit done
//   ci-*: group, the group's id (ci-touch for several groups: groups, their ids)
//   ci-start, ci-pass: steps; ci-fail (when it knows the step), ci-norun, ci-unclaim (cut off at one): step
export interface LogEntry {
  at: string;
  actor: string;
  tag?: string;
  host?: string;
  cmd: string;
  id?: string;
  text: string;
  reason?: string;
  round?: number;
  done?: boolean;
  group?: string;
  groups?: string[];
  step?: string;
  steps?: string[];
  [more: string]: unknown;
}

// A unit's status, worked out each time (status.ts derive).
export type Status = "dropped" | "done" | "broken" | "you" | "stuck" | "review" | "doing" | "interrupted"
  | "waiting" | "resource" | "ready" | "parked" | "merging";
export interface MissingUnit {
  id: string;
  title: string;
  missing: true;
}
export interface Derived {
  s: Status;
  why?: string;
  how?: "check" | "checked" | "owner" | "recorded";
  gate?: boolean;
  qs?: Question[];
  unmet?: (Unit | MissingUnit)[];
  busy?: string[];
}

// The thread overseeing the factory (leases.json "overseer"): the newest to attach wins.
export interface Overseer { id: string; host: string; at: string }

// Everything a command works on: the files' contents, with indexes, and what it changed.
export interface State {
  project: Project;
  groups: Group[];
  questions: Question[];
  decisions: Decision[];
  leases: Lease[];
  hosts: Record<string, string>;
  overseer: Overseer | null;
  byId: Map<string, Unit>;
  groupOf: Map<string, Group>;
  groupById: Map<string, Group>;
  // What to write: "project", "questions", "decisions", "leases", "group:<id>".
  dirty: Set<string>;
  logs: LogEntry[];
  _memo?: Map<string, Derived> | null;
}

// A command: its arguments after the command's name in, its exit code out (none is 0).
export type Command = (a: string[]) => number | void;
export type Commands = Record<string, Command>;
