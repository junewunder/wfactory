// Two lanes finishing at once on one machine: their landing checks run one after the other, never
// side by side (the project's whole suite twice at once took a 24-core laptop to 99.9 °C), and
// each landing is checked once: the second waits until the first has landed, then checks its
// branch with that in it. The check here notes each run, and an overlap if it starts while another
// is running; it's held by the test, so the second lane is seen waiting its turn while the
// first's check runs. Without the machine's landing lock, the second check starts under the
// first: the overlap is noted and the wait never logged. Without the merge of main once it has
// its turn, the second lane checks its branch as it was, loses the push, and checks again: three
// runs, not two. The loops are the real factory/loop.sh, each in its own clone.
// Run: node --test test/loop/
// (test/loop/land-lock.test.ts has the wait's record and its limit, on a mocked clock.)
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test, after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { background, has, killGroup, lockHeld, readOr, stopFirst } from "../../lib/index.ts";
import { hold } from "../inproc.ts";
import { LOOP } from "../factory.ts";
import { laneFactory } from "./helpers.ts";

// One at a time? A run makes $FACTORY_LOCKS/checking, and finds it there if another is running.
const CHECK = `d="$FACTORY_LOCKS/checking"
mkdir "$d" 2>/dev/null || echo overlap >> "$FACTORY_LOCKS/check-overlap"
echo run >> "$FACTORY_LOCKS/check-runs"
while [ -e "$FACTORY_LOCKS/hold-check" ]; do sleep 0.1; done
rmdir "$d" 2>/dev/null
exit 0
`;
const f = laneFactory("lane-landlock", "lane-landlock", { check: "bash check.sh", files: { "check.sh": CHECK } });
const { a, setup, state, until } = f;
const b2 = f.lane(a.n, { k: 2 });
const groups: number[] = [];
stopFirst(() => { for (const p of groups) killGroup(p); });
const start = (l: { dir: string; at: (p: string) => string; envWith: (add?: NodeJS.ProcessEnv) => NodeJS.ProcessEnv }) => {
  const b = background(l.at("factory/loop.sh"), [...LOOP, "--hours", "0.2", "--max", "1"], { cwd: l.dir, env: l.envWith(), group: true });
  groups.push(b.pid!);
  return b;
};
const at = (x: string) => path.join(a.locks, x);
const LOCK = path.join(f.w.env.FACTORY_CPU_LOCKS!, "landing.lock");
const runs = () => readOr(at("check-runs")).split("\n").filter(Boolean).length;

describe("two lanes finishing at once: their landing checks run one after the other", () => {
  let runsWhileHeld = 0, overlapWhileHeld = false, out = "";
  test("while the first's check runs, the second's waits its turn", async () => {
    setup("add-unit", "g/l1", "--title", "Land one");
    setup("add-unit", "g/l2", "--title", "Land two");
    fs.writeFileSync(at("hold-check"), "");
    after(() => fs.rmSync(at("hold-check"), { force: true }));
    const h1 = hold(a.locks, "g/l1"), h2 = hold(a.locks, "g/l2");
    const bs = [start(a), start(b2)];
    await h1.held(90); await h2.held(90);
    // Both sessions end together: both lanes go to land.
    h1.go(); h2.go();
    const said = () => bs.map((b) => b.out()).join("\n");
    await until(() => fs.existsSync(at("checking")), "a landing check is running", 90);
    await until(() => said().includes("waits its turn: one landing at a time") || fs.existsSync(at("check-overlap")), "the second lane's check waits for the first's (or runs under it)", 90);
    runsWhileHeld = runs(); overlapWhileHeld = fs.existsSync(at("check-overlap"));
    fs.rmSync(at("hold-check"));
    out = (await Promise.all(bs.map((b) => b.end(180)))).map((e) => e.stdout).join("\n");
    assert.ok(!overlapWhileHeld, "the second lane's check started while the first's was running");
    assert.equal(runsWhileHeld, 1);
  });
  test("  the lane that waits says behind whose check", () => {
    has(out, "waits its turn: one landing at a time on");
    assert.match(out, /from its check to its push, and the landing \(lane-landlock[0-9]+-lane[12]\) of Land (one|two) \(g\/l[12]\) is under way/);
  });
  test("  then its own check runs", () => { assert.match(out, /loop: check: Land (one|two) \(g\/l[12]\)'s turn, after/); });
  test("  no two checks ran side by side, start to end", () => { assert.ok(!fs.existsSync(at("check-overlap")), readOr(at("check-overlap"))); });
  test("  both units land", () => { assert.deepEqual([state("g/l1"), state("g/l2")], ["done", "done"]); });
  test("  each landing was checked once: the second with the first's work in it, not before and again after", () => { assert.equal(runs(), 2); });
});

describe("a lane stopped under its landing check lets go of the machine's lock", () => {
  test("stopped while its check runs: the lock is free, and another lane lands at once", async () => {
    setup("add-unit", "g/l3", "--title", "Land three");
    fs.writeFileSync(at("hold-check"), "");
    after(() => fs.rmSync(at("hold-check"), { force: true }));
    const b = start(a);
    await until(() => fs.existsSync(at("checking")), "its landing check is running", 90);
    const held = lockHeld(LOCK);
    await b.stop();
    await b.end(120);
    const after_ = lockHeld(LOCK);
    // (The check it left, if it's still there, and its mark.)
    fs.rmSync(at("hold-check")); fs.rmSync(at("checking"), { recursive: true, force: true });
    const o = (await start(b2).end(180)).stdout;
    assert.ok(held, "the lock was held while its check ran");
    assert.ok(!after_, "the lock is free once the lane has stopped");
    assert.equal(state("g/l3"), "done", o);
  });
});
