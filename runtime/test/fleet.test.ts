// fleet.ts's heartbeat wording on its own: what the beat says is for the owner, given what the
// lanes say they're doing; and fleet start's --until. Run: node --test runtime/test/
import test from "node:test";
import assert from "node:assert/strict";
import { QUIET_MINUTES, dur, forYou, stake } from "../src/fleet.ts";
import { firstQuestions, questionOf } from "../src/fleet-util.ts";

const MIRA = "Pilot character: Mira: Rerun Mira's states stage (mira/restamp-states) merging on wren";
const LC = (m: string, n: number, what = MIRA) => `${m} lane ${n} waiting: no CI due; last call: CI comes due here once work in flight lands (${what}); looking again every 4 min`;
const none = new Set<string>();

test("nothing waiting on the owner: nothing for you", () => {
  assert.equal(forYou(new Set(["wren"]), [], [], 0), "nothing for you");
  assert.equal(forYou(none, [], ["wren lane 1 waiting: nothing workable: 2 units in progress elsewhere; looking again every 4 min"], 0), "nothing for you");
});

test("questions are for the owner", () => {
  assert.equal(forYou(new Set(["wren"]), [], [], 3), "3 waiting on you");
});

test("every lane waits for work in flight and none is busy: the wait can't end, and the beat says on what", () => {
  const out = forYou(none, [], [LC("wren", 1), LC("tern", 1)], 0);
  assert.equal(out, `the lanes wait for work in flight to land (${MIRA}), but no lane where it is is working, so the wait won't end`);
  assert.match(forYou(none, [], [LC("wren", 1)], 2), /^2 waiting on you; the lanes wait for work in flight/);
});

// A lane held up too long with its finished work (beatOf: its landing check waiting for memory)
// is for the owner though every lane reads as busy.
test("finished work that can't land is for the owner, with busy lanes and beside questions", () => {
  const late = "the landing check (proj-lane2) has waited 47 min for memory on wren, and its lane's work with it (`just heavy` there)";
  assert.equal(forYou(new Set(["wren"]), [], [], 0, [late]), late);
  assert.equal(forYou(new Set(["wren"]), [], [], 2, [late]), `2 waiting on you; ${late}`);
});

test("a lane busy on another machine doesn't land it: still flagged", () => {
  assert.match(forYou(new Set(["tern"]), [], [LC("wren", 1)], 0), /the wait won't end/);
});

test("a busy lane on its machine may be landing it, and an unreachable one may be: no flag", () => {
  assert.equal(forYou(new Set(["wren"]), [], [LC("tern", 1)], 0), "nothing for you");
  assert.equal(forYou(none, ["wren"], [LC("tern", 1)], 0), "nothing for you");
});

test("a unit named without a machine, or past the first few: only no busy lane at all counts", () => {
  const nohost = "Pilot character: Mira: Rerun Mira's states stage (mira/restamp-states) merging";
  assert.equal(forYou(new Set(["tern"]), [], [LC("tern", 1, nohost)], 0), "nothing for you");
  assert.match(forYou(none, [], [LC("tern", 1, nohost)], 0), /the wait won't end/);
  const many = `${MIRA}, Two (m/two) merging on wren, Three (m/three) merging on wren and 2 more`;
  assert.equal(forYou(new Set(["tern"]), [], [LC("tern", 1, many)], 0), "nothing for you");
});

// How long a wait's timer runs (2026-10-18: 16 of 19 wakes were the 30-minute timer
// with nothing behind them): 30 minutes while something is at stake, 55 when nothing is, inside
// the hour the overseer's prompt cache lives.
const calm = { news: 0, away: 0, forYou: "nothing for you", waiting: 0, low: 0, deadlines: [] as number[], now: 1_000_000 };
test("a wait with nothing at stake: the quiet timer", () => { assert.equal(stake(calm), ""); });
test("  which wakes inside the prompt cache's hour", () => { assert.ok(QUIET_MINUTES > 30 && QUIET_MINUTES < 60); });
test("a wait with something at stake: 30, and what", () => {
  assert.equal(stake({ ...calm, away: 1 }), "a machine unreachable");
  assert.equal(stake({ ...calm, forYou: "2 waiting on you" }), "2 waiting on you");
  assert.equal(stake({ ...calm, waiting: 1 }), "a lane waiting");
  assert.equal(stake({ ...calm, low: 1 }), "memory low");
  assert.equal(stake({ ...calm, deadlines: [calm.now + 3600] }), "a stop time within the hour");
});
test("  a stop time well past the wait isn't at stake", () => { assert.equal(stake({ ...calm, deadlines: [calm.now + 3 * 3600] }), ""); });

test("the beat's lengths of time", () => {
  assert.equal(dur(40), "40 s");
  assert.equal(dur(12 * 60 + 5), "12 min");
  assert.equal(dur(3600 + 5 * 60), "1h05");
});

const hm = (d: Date) => `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;

test("fleet start --until: the time it stops at, taken out of the loop's options", async () => {
  const { takeUntil, hoursTo } = await import("../src/fleet-lanes.ts");
  const now = Math.trunc(Date.now() / 1000);
  const r = takeUntil(["--model", "sonnet", "--until", hm(new Date((now + 5400) * 1000)), "--max", "3"], now);
  assert.ok(typeof r !== "string");
  assert.deepEqual(r.rest, ["--model", "sonnet", "--max", "3"]);
  // To the minute: the seconds past it are dropped.
  assert.ok(r.until !== null && Math.abs(r.until - (now + 5400)) < 60, String(r.until));
  assert.deepEqual(hoursTo(now + 5400, now), ["--hours", "1.500"]);
});

test("  a time of day already past today is tomorrow's", async () => {
  const { takeUntil } = await import("../src/fleet-lanes.ts");
  const now = Math.trunc(Date.now() / 1000);
  const ago = new Date((now - 3600) * 1000);
  // Tomorrow at that time of day, by the local clock (23 hours on, or 22 or 24 over a clock change).
  const want = new Date(ago.getFullYear(), ago.getMonth(), ago.getDate() + 1, ago.getHours(), ago.getMinutes()).getTime() / 1000;
  const r = takeUntil(["--until", hm(ago)], now);
  assert.ok(typeof r !== "string" && r.until === want, JSON.stringify(r));
});

test("  without it, the options are as they were; a bad time, or --hours too, is refused", async () => {
  const { takeUntil } = await import("../src/fleet-lanes.ts");
  const now = Math.trunc(Date.now() / 1000);
  assert.deepEqual(takeUntil(["--hours", "6"], now), { rest: ["--hours", "6"], until: null });
  assert.match(takeUntil(["--until", "09:00", "--hours", "6"], now) as string, /pass one/);
  assert.match(takeUntil(["--until", "soonish"], now) as string, /needs a time/);
  assert.match(takeUntil(["--until"], now) as string, /needs a time/);
  assert.match(takeUntil(["--until", "yesterday"], now) as string, /in the past/);
});

// fleet stop-at's time: a time of day already past today is refused, not taken as tomorrow's
// (as it is for --until): a slip, and tomorrow's is said so. (Today's 13:30 as now.)
test("fleet stop-at: a time of day already past today is past; tomorrow's is said so", async () => {
  const { date, timeAt } = await import("../src/fleet-util.ts");
  const now = date("13:30")!, day = (d: number, h: number) => date(`${d ? "tomorrow " : ""}${h}:00`);
  assert.equal(timeAt("13:00", now, false), "past");
  assert.equal(timeAt("01:00", now, false), "past");
  assert.equal(timeAt("13:00", now), day(1, 13));
  assert.equal(timeAt("14:00", now, false), day(0, 14));
  assert.equal(timeAt("tomorrow 1:00", now, false), day(1, 1));
  assert.equal(timeAt("yesterday 23:00", now, false), "past");
  assert.equal(timeAt("soonish", now, false), null);
});

// Each question once (fleet-util.ts): every lane logs a question it finds new, so the overseer
// drops the repeats.
const qline = (lane: number, id: string, at = "2026-11-12 03:31") => `${at}\tbox\t${lane}\tquestion\tShould it land (as it is)? (${id})`;
test("a question's repeats from other lanes are dropped, the first kept", () => {
  const ls = [qline(4, "q/land"), qline(3, "q/land", "2026-11-12 03:39"), "2026-11-12 03:40\tbox\t2\tstuck\tUnit (g/u): stuck"];
  assert.deepEqual(firstQuestions(ls), [ls[0], ls[2]]);
});
test("one told before is dropped, and the ones kept are added to what's told", () => {
  const told = new Set(["q/land"]);
  assert.deepEqual(firstQuestions([qline(1, "q/land"), qline(1, "q/raise")], told), [qline(1, "q/raise")]);
  assert.deepEqual([...told], ["q/land", "q/raise"]);
});
test("the question is the ID its line ends with, not a parenthesis in its title", () => {
  assert.equal(questionOf(qline(1, "q/land")), "q/land");
  assert.equal(questionOf("2026-11-12 03:40\tbox\t2\tstuck\tUnit (g/u): stuck"), null);
});

test("fleet start --only, --units: what its lanes take, taken out of the loop's options and passed to each lane's loop", async () => {
  const { takeNarrow } = await import("../src/fleet-lanes.ts");
  assert.deepEqual(takeNarrow(["--hours", "6"]), { rest: ["--hours", "6"], loop: [] });
  assert.deepEqual(takeNarrow(["--only", "shared  work", "--hours", "6"]), { rest: ["--hours", "6"], loop: ["--only", "shared  work"] });
  // A queue: every ID up to the next option, in the order given; a comma-separated list too.
  assert.deepEqual(takeNarrow(["--model", "sonnet", "--units", "g/a", "h/b", "g/c", "--hours", "6"]), { rest: ["--model", "sonnet", "--hours", "6"], loop: ["--units", "g/a,h/b,g/c"] });
  assert.deepEqual(takeNarrow(["--units", "g/a,h/b", "g/c"]), { rest: [], loop: ["--units", "g/a,h/b,g/c"] });
  // (A unit named twice is worked once, where it first comes.)
  assert.deepEqual(takeNarrow(["--units", "g/a", "g/b", "g/a"]), { rest: [], loop: ["--units", "g/a,g/b"] });
});

test("  both, or one with nothing after it, is refused", async () => {
  const { takeNarrow } = await import("../src/fleet-lanes.ts");
  assert.match(takeNarrow(["--only", "shared", "--units", "g/a"]) as string, /pass one/);
  assert.match(takeNarrow(["--only"]) as string, /needs the words/);
  assert.match(takeNarrow(["--only", "--hours", "6"]) as string, /needs the words/);
  // Words not quoted: the second isn't passed on to the loop as something else.
  assert.match(takeNarrow(["--only", "shared", "work", "--hours", "6"]) as string, /takes its words as one argument, in quotes: --only "shared work…"/);
  assert.match(takeNarrow(["--units", "--hours", "6"]) as string, /needs unit IDs/);
  assert.match(takeNarrow(["--units"]) as string, /needs unit IDs/);
});

test("loop.sh --only, --units: read as the tracker's next takes them; both, or an empty one, is refused", async () => {
  const { options, narrowed } = await import("../src/loop-start.ts");
  const o = (a: string[]) => { const r = options(a, {}); assert.ok(typeof r !== "number"); return narrowed(r); };
  assert.deepEqual(o(["--hours", "2"]), []);
  assert.deepEqual(o(["--only", "shared work"]), ["--only", "shared work"]);
  assert.deepEqual(o(["--units", "g/a, g/b,,g/c"]), ["--units", "g/a,g/b,g/c"]);
  const err = console.error; console.error = () => {};
  try {
    assert.equal(options(["--only", "x", "--units", "g/a"], {}), 2);
    assert.equal(options(["--only", " "], {}), 2);
    assert.equal(options(["--units", ","], {}), 2);
  } finally { console.error = err; }
});
