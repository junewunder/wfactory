// A sweep or a sprint run as lanes: `fleet start --only "<words>" --lanes 4` on a machine the
// file gives one lane, with units that have the words and units that don't. It says which units
// its lanes take and that the lanes past the file's count go by the machine's memory, starts
// four, each takes one of the units with the words and none takes another, and each stops when
// none is left. A queue (`--units <id>…`) is passed on the same way; words no open unit has, or
// an ID that names no unit, refuse the start before any lane. The lanes are real systemd units.
// Run: node --test test/loop/fleet/
// (test/loop/wide.test.ts and test/loop/lane/wide.test.ts have the narrowed loop itself.)
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { has, hasnt, until, HOST } from "../../lib/index.ts";
import { fleetFactory } from "./helpers.ts";

const f = fleetFactory("fwide");
const { F, fleet, setup, hold, tr, laneLog } = f;
const WITH = ["g/s1", "g/s2", "g/s3", "g/s4"], WITHOUT = ["g/first", "g/page"];
const state = (id: string) => tr(["state", id]);
const iterations = (log: string) => log.split("\n").filter((l) => /iteration [0-9]+: /.test(l));
const STOPPED = 'nothing workable among the 4 units with the words "shared code" (--only): every one is done or dropped';

describe("fleet start --only \"<words>\" --lanes 4: four lanes that take only the units with the words", () => {
  let start = "", mid: string[] = [], midOthers: string[] = [];
  test("it starts four lanes on a machine the file gives one, each with one of the four units", async () => {
    setup(["add-unit", "g/first", "--title", "Hitbox table", "--priority", "9", "--detail", "The work nobody shares."]);
    WITH.forEach((id, i) => setup(["add-unit", id, "--title", `Shared code part ${i + 1}`]));
    setup(["add-unit", "g/page", "--title", "Coding standards page"]);
    const hs = WITH.map((id) => hold(id));
    // (Each claim counts as memory in use for a minute after, and this machine has room for three
    // such at once: not here, so the fourth lane needn't wait out the minute. test/loop/room.test.ts
    // has that rule.)
    start = fleet(["start", "--only", "shared code", "--lanes", "4", "--hours", "0.2", "--no-awake", "--idle-wait", "0.05"], { FACTORY_SESSION_SETTLE: "0" }).stdout;
    await Promise.all(hs.map((h) => h.held(120)));
    mid = [1, 2, 3, 4].map((n) => laneLog(n)); midOthers = WITHOUT.map(state);
    for (const h of hs) h.go();
    for (const n of [1, 2, 3, 4]) has(start, `=== ${HOST} lane ${n}`);
  });
  test("  saying first which units its lanes take, and how to list them", () => {
    has(start, '=== these lanes take only the 4 open units with the words "shared code" (`just find shared code --open --every` lists them), and stop when none is left');
  });
  test("  and that the count is this run's, with memory the limit for the lanes past the file's", () => {
    has(start, `=== ${HOST}: --lanes 4 is for this run only; docs/machines.md gives it 1 lane.\n=== ${HOST}: lanes 2 to 4 are past that count: each takes a unit only while the machine's memory has room for another session (\`just heavy\` there)`);
    hasnt(start, "To make 4 its count");
  });
  test("  each lane's loop was passed the words", () => {
    for (const l of mid) has(l, 'loop: this lane takes only units with the words "shared code" (--only)');
  });
  test("  each has one unit, and between them the four with the words", () => {
    assert.deepEqual(mid.map((l) => iterations(l).length), [1, 1, 1, 1]);
    assert.deepEqual(mid.map((l) => /iteration 1: Shared code part [1-4] \((g\/s[1-4])\)/.exec(l)?.[1]).sort(), WITH);
  });
  test("  the units without the words are ready meanwhile, the one first in line too", () => { assert.deepEqual(midOthers, ["ready", "ready"]); });
  test("each lane stops by itself when none is left", async () => {
    await until(() => [1, 2, 3, 4].every((n) => laneLog(n).includes(STOPPED)), "each lane stopped with none of its units left", 240);
    await until(() => fleet(["beat"]).stdout.includes("0 busy, 0 waiting, 4 stopped"), "the four lanes' units have stopped", 120);
    assert.deepEqual(WITH.map(state), ["done", "done", "done", "done"]);
  });
  test("  no lane worked a unit without the words", () => {
    for (const n of [1, 2, 3, 4]) assert.deepEqual(iterations(laneLog(n)).filter((l) => !l.includes("Shared code part")), []);
    assert.deepEqual(WITHOUT.map(state), ["ready", "ready"]);
  });
  test("  the run's count isn't kept for the next start to bring up", () => { assert.ok(!fs.existsSync(path.join(F, "runs/.fleet-asked"))); });
});

describe("a narrowed start that would take nothing is refused before any lane starts", () => {
  test("words no open unit has (the ones that did are done)", () => {
    const r = fleet(["start", "--only", "shared code", "--lanes", "2", "--hours", "0.1", "--no-awake"]);
    assert.equal(r.code, 2);
    has(r.stdout, 'fleet: not started: no open unit has every word of "shared code", so its lanes would stop at once');
    hasnt(r.stdout, `=== ${HOST} lane 1`);
  });
  test("a queue ID that names no unit, with the tracker's suggestion", () => {
    const r = fleet(["start", "--units", "g/first", "g/pag", "--hours", "0.1", "--no-awake"]);
    assert.equal(r.code, 2);
    has(r.stdout, 'fleet: not started:');
    has(r.stdout, 'no unit "g/pag"');
    hasnt(r.stdout, `=== ${HOST} lane 1`);
  });
  test("a queue whose units are all done already", () => {
    const r = fleet(["start", "--units", "g/s1", "g/s2", "--hours", "0.1", "--no-awake"]);
    assert.equal(r.code, 2);
    has(r.stdout, "fleet: not started: every unit of the queue is done or dropped (Shared code part 1 (g/s1), Shared code part 2 (g/s2)), so its lanes would stop at once");
    hasnt(r.stdout, `=== ${HOST} lane 1`);
  });
  test("--only with --units", () => {
    const r = fleet(["start", "--only", "hitbox", "--units", "g/first"]);
    assert.equal(r.code, 2);
    has(r.stdout, "fleet: --only and --units both say which units the lanes take: pass one");
  });
});

describe("fleet start --units <id>…: a queue, passed to the lane's loop in its order", () => {
  test("one lane works the queue's two units, the second listed first, and stops", async () => {
    const start = fleet(["start", "--units", "g/page", "g/first", "--hours", "0.2", "--no-awake", "--idle-wait", "0.05"]).stdout;
    const DONE = "nothing workable among the queue's 2 units (--units): every one is done or dropped";
    await until(() => laneLog(1).includes(DONE), "the lane stopped with its queue done", 240);
    has(start, "=== these lanes take only this queue, in this order, each unit once what it needs is done, and stop when none is left: Coding standards page (g/page); Hitbox table (g/first)");
    // (This run's part of the lane's log.)
    const log = laneLog(1).slice(laneLog(1).lastIndexOf("==== "));
    assert.deepEqual(iterations(log).map((l) => /iteration [0-9]+: ([^(]*) \(/.exec(l)?.[1]), ["Coding standards page", "Hitbox table"]);
    assert.deepEqual(WITHOUT.map(state), ["done", "done"]);
  });
});
