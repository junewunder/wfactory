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
import { run } from "./inproc.ts";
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
const loop2 = (args: string[], add: NodeJS.ProcessEnv = {}) => run({ dir: b.dir, envWith: b.envWith }, [...LOOP, ...args], add);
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
