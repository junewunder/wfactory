// A lane past its machine's count in docs/machines.md (a start's --lanes N asked for more than
// the table gives) takes a unit only while the machine's memory has room for another session:
// the memory, not the count, is the limit. It waits between units while there's none, as a lane
// waits for work, and the overseer hears after half an hour. A lane within the count starts as
// it always did.
// The machine here is the suites' made-up one (FACTORY_MEMINFO: 32G, 16G available), with a
// reserve of 3G; a session's room is 4G. The loop runs in this process with its clock mocked
// (inproc.ts). Run: node --test test/loop/
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { has, hasnt } from "../lib/index.ts";
import { run, waitFor } from "./inproc.ts";
import { loopFactory, LOOP } from "./factory.ts";

// Machine a runs 1 lane.
const MACHINES = `# Machines

## Lanes

| Machine | ssh | Lanes | Takes | Checkout | Can | Cache | Heavy | Reserve | GPU |
|---|---|---|---|---|---|---|---|---|---|
| a | a | 1 | any | ~/a | none | none | 1 | 3G | 0 |

## a

The test's machine.
`;
const f = loopFactory("room", { files: { "docs/machines.md": MACHINES } });
const { setup, state, loop } = f;
// Lane 2 on the same machine: past its count.
const b = f.lane("a", { k: 2 });
// (A claim counts as memory in use for a minute after: not here, but where a test is about that,
// so one test's claim doesn't hold up the next test's lane.)
const loop2 = (args: string[], add: NodeJS.ProcessEnv = {}) => run({ dir: b.dir, envWith: b.envWith }, [...LOOP, ...args], { FACTORY_SESSION_SETTLE: "0", ...add });
const meminfo = f.w.env.FACTORY_MEMINFO!;
const available = (g: number) => fs.writeFileSync(meminfo, `MemTotal:       33554432 kB\nMemAvailable:   ${g * 1048576} kB\n`);
const iterations = (out: string) => out.split("\n").filter((l) => /iteration [0-9]+: /.test(l)).length;

describe("a lane past its machine's count takes a unit only while the memory has room for another session", () => {
  let waiting = "", told = "", out = "";
  test("with 6G available (a session's 4G would leave less than the 3G reserve), lane 2 takes nothing and waits, saying why", async () => {
    setup("add-unit", "g/r1", "--title", "Room one");
    available(6);
    const r = loop2(["--hours", "2"]);
    await r.until("loop: waiting: no room for another session on a:");
    waiting = r.out();
    // Half an hour on, still none: the overseer hears.
    await r.at(1801);
    told = b.events();
    // Memory frees: at its next look it takes the unit.
    available(16);
    await r.at(1805);
    out = (await r.end()).out;
    has(waiting, "loop: waiting: no room for another session on a: 6.0G is available, and 4.0G more in use would leave less than the reserve of 3.0G (docs/machines.md, Reserve and GPU). Lane 2 is past the machine's count (docs/machines.md gives a 1 lane), so it takes a unit only while the memory has room; `just heavy` there shows what holds it");
  });
  test("  no unit was claimed meanwhile", () => { assert.equal(iterations(waiting), 0); });
  test("  after half an hour the overseer hears (an idle event, with the reason)", () => { has(told, "idle\tlane 2 on a has had nothing to do for 30 min: no room for another session on a:"); });
  test("  once there's room, it takes the unit, which lands", () => {
    has(out, "iteration 1: Room one (g/r1)");
    assert.equal(state("g/r1"), "done");
  });
});

describe("a lane within its machine's count starts as it always did", () => {
  test("lane 1, with the same 6G available, takes its unit at once", async () => {
    setup("add-unit", "g/r2", "--title", "Room two");
    available(6);
    const out = (await loop(["--hours", "1"]).end()).out;
    available(16);
    hasnt(out, "no room for another session");
    has(out, "iteration 1: Room two (g/r2)");
  });
});

describe("FACTORY_SESSION_ROOM sets a session's room", () => {
  test("with 1G for a session, 6G available is room enough for lane 2", async () => {
    setup("add-unit", "g/r3", "--title", "Room three");
    available(6);
    const out = (await loop2(["--hours", "1"], { FACTORY_SESSION_ROOM: "1G" }).end()).out;
    available(16);
    hasnt(out, "no room for another session");
    has(out, "iteration 1: Room three (g/r3)");
  });
});

describe("with no room and nothing left to take, a lane past the count stops as any lane does", () => {
  test("every unit done: lane 2 stops, and isn't left waiting for memory it has no use for", async () => {
    available(6);
    const out = (await loop2(["--hours", "1"]).end()).out;
    available(16);
    has(out, "loop: nothing workable: every unit is done or dropped");
    hasnt(out, "no room for another session");
    hasnt(out, "loop: waiting:");
  });
});

describe("its own merge waits for room too, and isn't given up for it", () => {
  const MU = "merge/a-lane2-g-fin";
  let waiting = "", out = "";
  test("setup: a finished unit's branch on origin, and lane 2's merge unit for it (as a landing files one)", () => {
    b.run("git", ["checkout", "-q", "-b", "unit/g/fin", "origin/main"]);
    fs.writeFileSync(b.at("fin.txt"), "finished\n");
    b.run("git", ["add", "fin.txt"]); b.run("git", ["commit", "-qm", "finished work"]);
    const p = b.run("git", ["push", "-q", "origin", "unit/g/fin"]);
    b.run("git", ["checkout", "-q", "main"]);
    assert.equal(p.code, 0, p.stdout);
    setup("add-unit", "g/fin", "--title", "Finished unit", "--check", "recorded");
    b.setup(["claim", "g/fin"], { FACTORY_TAG: "f1" });
    b.setup(["done", "g/fin", "--evidence", "fin.txt"], { FACTORY_TAG: "f1" });
    setup("add-group", "merge", "--title", "Merges the loop couldn't do by itself", "--priority", "1000");
    setup("add-unit", MU, "--title", "Merge main on a lane 2", "--branch", "unit/g/fin", "--lane", "a/2", "--check", "recorded",
      "--detail", "Merge origin/main into unit/g/fin, run the check, record this unit done.");
    fs.mkdirSync(b.at("runs"), { recursive: true });
    fs.writeFileSync(b.at("runs/.merge-unit"), `${MU}\n`);
  });
  test("with no room, lane 2 waits for it, its merge unclaimed", async () => {
    available(6);
    const r = loop2(["--hours", "3"]);
    await r.until("loop: waiting: no room for another session on a:");
    waiting = r.out();
    const mid = state(MU);
    available(16);
    await r.at(4);
    await r.until("iteration 1: Merge main on a lane 2");
    // (Its session and its landing take real time: the clock stays put until they're over.)
    await waitFor(() => state(MU) === "done", "the merge unit's branch has landed", 60);
    await r.at(3 * 3600 + 1);
    out = (await r.end()).out;
    assert.equal(mid, "ready");
  });
  test("  it didn't stop for want of anything to take", () => { hasnt(waiting, "loop: nothing workable"); });
  test("  once there's room, it takes its merge first, and the branch lands", () => {
    has(out, "iteration 1: Merge main on a lane 2");
    assert.deepEqual([state(MU), state("g/fin")], ["done", "done"]);
  });
});

describe("a claim counts as memory in use for a minute, while its session is still small", () => {
  const taken = `${f.w.env.FACTORY_CPU_LOCKS}/room-taken`;
  let waiting = "", out = "";
  test("lane 1 has just claimed, with room for one session more and not two: lane 2 waits out the minute", async () => {
    setup("add-unit", "g/t1", "--title", "Settle one");
    fs.rmSync(taken, { force: true });
    // 10G available: one session's 4G leaves the 3G reserve, two don't.
    available(10);
    const t0 = Math.ceil(Date.now() / 1000);
    await loop(["--hours", "1", "--max", "1"], {}, t0).end();
    setup("add-unit", "g/t2", "--title", "Settle two");
    // Lane 2 looks ten seconds after lane 1's claim.
    const r = run({ dir: b.dir, envWith: b.envWith }, [...LOOP, "--hours", "1"], {}, t0 + 10);
    await r.until("with 4.0G for the session started in the last 60 s");
    waiting = r.out();
    // A minute after that claim, what its session uses is in what's available.
    await r.at(55);
    out = (await r.end()).out;
    available(16);
    has(waiting, "10G is available, and 4.0G more in use, with 4.0G for the session started in the last 60 s would leave less than the reserve of 3.0G");
  });
  test("  it takes nothing meanwhile", () => { assert.equal(iterations(waiting), 0); });
  test("  then takes its unit", () => { has(out, "iteration 1: Settle two (g/t2)"); });
});
