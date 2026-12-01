// A sweep run as lanes: four lanes on one machine, each started with --only "<words>" (what `just
// fleet start --only "<words>" --lanes 4` passes each lane's loop), on a factory with units that
// have the words and units that don't. Each lane takes one of the units with the words, none
// takes any other, and each stops when none is left. The loops are the real factory/loop.sh, side
// by side, each in its own clone. Run: node --test test/loop/
// (test/loop/wide.test.ts has one narrowed lane on a mocked clock: the order, --units, the waits.)
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { background, has, killGroup, stopFirst } from "../../lib/index.ts";
import { hold } from "../inproc.ts";
import { LOOP } from "../factory.ts";
import { laneFactory } from "./helpers.ts";

const f = laneFactory("lane-wide");
const { a, setup, state } = f;
// Lanes 2 to 4 on the same machine: clones beside lane 1's, sharing its locks.
const lanes = [a, ...[2, 3, 4].map((k) => f.lane(a.n, { k }))];
const groups: number[] = [];
stopFirst(() => { for (const p of groups) killGroup(p); });
const start = (l: { dir: string; at: (p: string) => string; envWith: (add?: NodeJS.ProcessEnv) => NodeJS.ProcessEnv }, args: string[]) => {
  const b = background(l.at("factory/loop.sh"), [...LOOP, ...args], { cwd: l.dir, env: l.envWith(), group: true });
  groups.push(b.pid!);
  return b;
};
const iterations = (out: string) => out.split("\n").filter((l) => /iteration [0-9]+: /.test(l));
const WITH = ["g/s1", "g/s2", "g/s3", "g/s4"], WITHOUT = ["g/first", "g/page"];

describe("four lanes started with --only: each takes a unit with the words, none takes another, each stops when none is left", () => {
  let mid: string[] = [], midOthers: string[] = [], outs: string[] = [];
  test("with every session held, each lane has one of the four units, and the others are untouched", async () => {
    setup("add-unit", "g/first", "--title", "Hitbox table", "--priority", "9", "--detail", "The work nobody shares.");
    WITH.forEach((id, i) => setup("add-unit", id, "--title", `Shared code part ${i + 1}`));
    setup("add-unit", "g/page", "--title", "Coding standards page");
    const hs = WITH.map((id) => hold(a.locks, id));
    const bs = lanes.map((l) => start(l, ["--only", "shared code", "--hours", "0.2"]));
    await Promise.all(hs.map((h) => h.held(90)));
    mid = bs.map((b) => b.out()); midOthers = WITHOUT.map(state);
    for (const h of hs) h.go();
    outs = (await Promise.all(bs.map((b) => b.end(180)))).map((e) => e.stdout);
    assert.deepEqual(mid.map((o) => iterations(o).length), [1, 1, 1, 1], mid.join("\n----\n"));
  });
  test("  the four units held are the four with the words, one a lane", () => {
    const taken = mid.map((o) => /iteration 1: Shared code part [1-4] \((g\/s[1-4])\)/.exec(o)?.[1]).sort();
    assert.deepEqual(taken, WITH);
  });
  test("  the units without the words are ready meanwhile, the one first in line too", () => { assert.deepEqual(midOthers, ["ready", "ready"]); });
  test("  every unit with the words lands", () => { assert.deepEqual(WITH.map(state), ["done", "done", "done", "done"]); });
  test("  each lane stops when none is left, saying so", () => {
    for (const o of outs) has(o, 'loop: nothing workable among the 4 units with the words "shared code" (--only): every one is done or dropped');
  });
  test("  no lane worked a unit without the words, start to end", () => {
    // (Its sessions, by their log lines: the status it prints as it stops names what's next in the tracker.)
    for (const o of outs) assert.deepEqual(iterations(o).filter((l) => !l.includes("Shared code part")), [], o);
    assert.deepEqual(WITHOUT.map(state), ["ready", "ready"]);
  });
});
