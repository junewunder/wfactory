// A narrowed run: a sweep or a sprint run as lanes (`just fleet start --only "<words>"`, or
// `--units <id>…`, which pass each lane's loop --only or --units). The lane takes no unit but
// those: the ones with every one of the words, in the tracker's order, or the queue's, in its
// order, each once what it needs is done. It waits while one of them can still move, and stops
// when none is left, though other units are ready.
// The loop runs in this process with its clock mocked (inproc.ts). Run: node --test test/loop/
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { has, hasnt } from "../lib/index.ts";
import { loopFactory, order } from "./factory.ts";

const f = loopFactory("wide");
const { a, setup, state, loop, events } = f;
const worked = (out: string) => order(out, /iteration [0-9]+: [^(]*[^( ]/);

describe("a lane started with --only takes the units with every one of those words, and no other", () => {
  let out = "";
  test("two units have the words, two don't (one of those first in line): the two are worked, in the tracker's order", async () => {
    setup("add-unit", "g/first", "--title", "Hitbox table", "--priority", "9", "--detail", "The work nobody shares.");
    setup("add-unit", "g/cam", "--title", "Shared camera code");
    setup("add-unit", "g/pal", "--title", "Palette loader", "--detail", "Code the fighters share.");
    setup("add-unit", "g/page", "--title", "Coding standards page");
    out = (await loop(["--only", "shared code", "--hours", "1"]).end()).out;
    assert.equal(worked(out), "Shared camera code,Palette loader");
  });
  test("  it says at its start what it takes", () => { has(out, 'loop: this lane takes only units with the words "shared code" (--only), beside its own merges and due CI; it stops when none of them is left'); });
  test("  both land", () => { assert.deepEqual([state("g/cam"), state("g/pal")], ["done", "done"]); });
  test("  it stops when none is left, without waiting, and says so", () => {
    has(out, 'loop: nothing workable among the 2 units with the words "shared code" (--only): every one is done or dropped');
    hasnt(out, "loop: waiting:");
    has(events(), 'lane-stop\tnothing workable among the 2 units with the words "shared code" (--only): every one is done or dropped');
  });
  test("  the units without the words are still ready, the first in line too", () => { assert.deepEqual([state("g/first"), state("g/page")], ["ready", "ready"]); });
});

describe("a lane started with --units works that queue, in its order, each unit once what it needs is done", () => {
  let out = "";
  test("the queue's first needs its third: the second is worked, then the third, then the first", async () => {
    setup("add-unit", "g/qa", "--title", "Queue alpha");
    setup("add-unit", "g/qb", "--title", "Queue beta", "--needs", "g/qa");
    setup("add-unit", "g/qc", "--title", "Queue gamma");
    out = (await loop(["--units", "g/qb,g/qc,g/qa", "--hours", "1"]).end()).out;
    assert.equal(worked(out), "Queue gamma,Queue alpha,Queue beta");
  });
  test("  it says at its start what it takes", () => { has(out, "loop: this lane takes only this queue, in this order (--units): Queue beta (g/qb); Queue gamma (g/qc); Queue alpha (g/qa), beside its own merges and due CI"); });
  test("  it stops when the queue is done, and says so", () => { has(out, "loop: nothing workable among the queue's 3 units (--units): every one is done or dropped"); });
  test("  no unit outside the queue was worked, whatever its priority", () => { assert.deepEqual([state("g/first"), state("g/page")], ["ready", "ready"]); });
});

describe("a queue unit that needs one outside the queue", () => {
  test("with nobody at that unit, the lane stops, naming it", async () => {
    setup("add-unit", "g/out", "--title", "Outside the queue");
    setup("add-unit", "g/wd", "--title", "Waits on it", "--needs", "g/out");
    const out = (await loop(["--units", "g/wd", "--hours", "1"]).end()).out;
    has(out, "loop: nothing workable among the queue's 1 unit (--units): 1 unit waiting on Outside the queue (g/out), which isn't among them (ready)");
    assert.equal(worked(out), "");
  });
  test("while someone has it in hand, the lane waits; once it's done, the queue's unit is worked", async () => {
    // (Another session's claim, alive: this process's.)
    a.ok(["claim", "g/out"], { FACTORY_TAG: "hand" });
    const r = loop(["--units", "g/wd", "--hours", "1"]);
    await r.until("loop: waiting: nothing workable among the queue's 1 unit (--units): 1 unit waiting on Outside the queue (g/out), which isn't among them (in progress)");
    a.ok(["done", "g/out", "--evidence", "worked by hand"], { FACTORY_TAG: "hand" });
    // Its next look (every 3 s here).
    await r.at(4);
    const out = (await r.end()).out;
    assert.equal(worked(out), "Waits on it");
    assert.equal(state("g/wd"), "done");
  });
});

describe("--only and --units together, or with nothing to take by, are refused before anything runs", () => {
  test("both: exit 2", async () => {
    const e = await loop(["--only", "shared", "--units", "g/qa"]).end();
    assert.equal(e.code, 2);
    has(e.out, "loop: --only and --units both say which units to take: pass one");
  });
  test("a queue ID that names no unit stops the lane with the tracker's own words", async () => {
    const e = await loop(["--units", "g/qa,g/nope", "--hours", "1"]).end();
    assert.equal(e.code, 2);
    has(e.out, 'no unit "g/nope"');
  });
});
