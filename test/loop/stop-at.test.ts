// A running lane's stop time moved by the overseer (`just fleet stop-at`, which writes
// runs/.stop-at in each lane: oversee.sh stop-at, test/loop/fleet/state.test.ts), earlier or
// later, with no restart: last call moves with it and the lane stops at it; a timed last call
// already begun is off again when the new time is past it; and a fresh start forgets a moved
// time. The loop runs in this process with its clock mocked (inproc.ts), so the run is one
// process from start to stop. Run: node --test test/loop/
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { has, hasnt, readOr } from "../lib/index.ts";
import { hold, nextSecond, hmAt, hmsAt, type Run } from "./inproc.ts";
import { loopFactory } from "./factory.ts";

const f = loopFactory("movestop");
const { a, setup, loop } = f;
const STOP_AT = a.at("runs/.stop-at");
// The stop time moved to t, as oversee.sh stop-at writes it.
const moveTo = (t: number) => { fs.mkdirSync(a.at("runs"), { recursive: true }); fs.writeFileSync(STOP_AT, `${t}\n`); };
const written = () => { try { return JSON.parse(readOr(path.join(a.locks, "last-call"))); } catch { return {}; } };
// (Seconds-long sessions and no CI: nothing is held back, and no least time before last call.
// The factory has no last call of its own: each run gives it, 30 minutes.)
f.editMain("tracker/project.json", (p) => { p.min_unit_minutes = 0; });

// --hours 8 (last call at 7:30), moved at 60 s to stop at 2 hours: last call at 1:30 (5400 s).
// The first session runs to 5401 s, past the new last call; the second, started in last call
// (no CI here, so nothing is held back), to 7201 s, past the new stop.
describe("a stop time moved earlier: last call and the stop come at the new time, with no restart", () => {
  let r: Run, wrote: Record<string, number> = {};
  // (A minute ahead of real time: what the sessions record has a real time.)
  const t0 = nextSecond() + 60;
  test("--hours 8, moved to 2 hours", async () => {
    setup("add-group", "ge", "--title", "Group E", "--priority", "10");
    for (const n of ["one", "two", "three"]) setup("add-unit", `ge/${n}`, "--title", `E ${n}`);
    const one = hold(a.locks, "ge/one"), two = hold(a.locks, "ge/two");
    r = loop(["--hours", "8", "--last-call", "30"], {}, t0);
    await one.held();
    await r.at(60);
    moveTo(t0 + 7200);
    await r.at(5401);
    one.go();
    await two.held();
    wrote = written();
    await r.at(7201);
    two.go();
    await r.end();
    // (Left for the next run: not the next tests'.)
    setup("drop", "ge/three", "--why", "test");
  });
  test("  the lane logs its last call's new time", () => { has(r.out(), `loop: last call now at ${hmAt(t0, 5400)} (was ${hmAt(t0, 27000)}), for the stop at ${hmAt(t0, 7200)}`); });
  test("  and writes it, for the daemon", () => { assert.deepEqual([wrote.at, wrote.deadline], [t0 + 5400, t0 + 7200]); });
  test("  last call begins at the new time", () => { has(r.out(), `${hmsAt(t0, 5401)} loop: last call, stopping at ${hmAt(t0, 7200)}`); });
  test("  the lane stops at the new time, saying it was moved", () => {
    has(r.out(), `${hmsAt(t0, 7201)} loop: out of time (the stop time, ${hmAt(t0, 7200)}, moved from --hours 8)`);
  });
  test("  one run, never restarted", () => {
    hasnt(r.out(), "restart");
    has(r.out(), "iteration 1: E one"); has(r.out(), "iteration 2: E two");
    hasnt(r.out(), "iteration 3");
  });
});

// --hours 1 (last call at 0:30), moved at 60 s to stop at 3 hours: the lane works past its
// --hours, and last call is at 2:30 (9000 s).
describe("a stop time moved later: the lane works past its --hours, and last call comes at the new time", () => {
  let r: Run;
  const t0 = nextSecond() + 60;
  test("--hours 1, moved to 3 hours", async () => {
    setup("add-group", "gl", "--title", "Group L", "--priority", "10");
    for (const n of ["one", "two"]) setup("add-unit", `gl/${n}`, "--title", `L ${n}`);
    const one = hold(a.locks, "gl/one"), two = hold(a.locks, "gl/two");
    r = loop(["--hours", "1", "--last-call", "30"], {}, t0);
    await one.held();
    await r.at(60);
    moveTo(t0 + 10800);
    await r.at(3700);
    one.go();
    await two.held();
    await r.at(9001);
    two.go();
    await r.end();
  });
  test("  no last call at the old time, nor a stop", () => {
    hasnt(r.out(), "out of time");
    hasnt(r.out(), `loop: last call, stopping at ${hmAt(t0, 3600)}`);
  });
  test("  a unit starts past the old stop time", () => { has(r.out(), `${hmsAt(t0, 3700)} loop: iteration 2: L two`); });
  test("  last call comes at the new time", () => { has(r.out(), `${hmsAt(t0, 9001)} loop: last call, stopping at ${hmAt(t0, 10800)}`); });
});

// --hours 1: last call at 0:30 (1800 s). The first session runs to 1900 s, so last call has
// begun; the stop time then moves to 3 hours, and the second session ends at 2100 s.
describe("a timed last call already begun is off again when the stop time moves past it", () => {
  let r: Run;
  const t0 = nextSecond() + 60;
  test("in last call, the stop time moved to 3 hours", async () => {
    setup("add-group", "go", "--title", "Group O", "--priority", "10");
    for (const n of ["one", "two", "three"]) setup("add-unit", `go/${n}`, "--title", `O ${n}`);
    const one = hold(a.locks, "go/one"), two = hold(a.locks, "go/two");
    r = loop(["--hours", "1", "--last-call", "30", "--max", "3"], {}, t0);
    await one.held();
    await r.at(1900);
    one.go();
    await two.held();
    moveTo(t0 + 10800);
    await r.at(2100);
    two.go();
    await r.end();
  });
  test("  last call had begun", () => { has(r.out(), `${hmsAt(t0, 1900)} loop: last call, stopping at ${hmAt(t0, 3600)}`); });
  test("  and is off once the time moves", () => {
    has(r.out(), `${hmsAt(t0, 2100)} loop: last call is off: the stop time moved to ${hmAt(t0, 10800)}, so units start again until last call at ${hmAt(t0, 9000)}`);
  });
  test("  the next unit starts", () => { has(r.out(), "iteration 3: O three"); });
});

describe("a fresh start forgets a stop time moved in an earlier run", () => {
  let out = "";
  test("a moved stop time left from another run", async () => {
    moveTo(nextSecond() + 9999);
    out = (await loop(["--hours", "0"]).end()).out;
  });
  test("  the start's --hours holds", () => { has(out, "out of time (--hours 0)"); });
  test("  and the file is gone", () => { assert.ok(!fs.existsSync(STOP_AT)); });
});
