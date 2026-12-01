// One landing at a time on a machine, from its check to its push: a lane whose unit is finished
// waits for the machine's landing lock (beside its memory budget) before it runs `just check`,
// and its wait is on record. Its log says it waits and behind what; a wait of a minute or more leaves a
// `waited` event with its minutes; after half an hour the overseer hears (`landing-waits`); and
// past its limit (FACTORY_MEM_WAIT) the check gives no verdict, so the lane goes on and the branch
// is checked again later.
// Here the lock is held by a process of the test's, standing in for another lane's check. The
// loop runs in this process with its clock mocked (inproc.ts). Run: node --test test/loop/
// (test/loop/lane/land-lock.test.ts has two real lanes finishing at once.)
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test, after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";
import { has, hasnt, lockHeld, readOr } from "../lib/index.ts";
import { nextSecond, waitFor } from "./inproc.ts";
import { loopFactory } from "./factory.ts";

// (A check that leaves a line each time it runs.)
const f = loopFactory("landlock", { check: 'echo checked >> "$FACTORY_LOCKS/checks.log"' });
const { a, setup, state, loop, events } = f;
const LOCK = path.join(f.w.env.FACTORY_CPU_LOCKS!, "landing.lock");
const checks = () => readOr(path.join(a.locks, "checks.log")).split("\n").filter(Boolean).length;
const OTHER = "the landing (other-lane2) of Other unit (o/u)";
const ONE = "one landing at a time on a, from its check to its push";

// Another lane's landing check, running: its process holds the lock, and the file says whose.
// (In real time: the test's own waits are, while a loop's clock is mocked.)
async function otherCheck() {
  fs.mkdirSync(path.dirname(LOCK), { recursive: true });
  fs.writeFileSync(LOCK, `${OTHER}\ta\t2\n`);
  // In a process group of its own: flock's command inherits the lock, so both are killed.
  const p = spawn("flock", [LOCK, "sleep", "600"], { stdio: "ignore", detached: true });
  const kill = () => { try { process.kill(-p.pid!, "SIGKILL"); } catch { /* gone */ } };
  after(kill);
  await waitFor(() => lockHeld(LOCK), "the landing lock is held");
  return { end: async () => { kill(); await waitFor(() => !lockHeld(LOCK), "the landing lock is let go"); } };
}

describe("a lane's landing waits while another's is under way on the machine", () => {
  let waiting = "", ranMeanwhile = 0, late = "", out = "", ev = "";
  test("its unit finished, the lane waits its turn, saying behind what", async () => {
    setup("add-unit", "g/w1", "--title", "Wait one");
    const o = await otherCheck();
    const r = loop(["--hours", "3", "--max", "1"]);
    await r.until("loop: check: Wait one (g/w1) waits its turn");
    // Ten minutes on, the other's check still runs: this one hasn't.
    await r.at(600);
    waiting = r.out(); ranMeanwhile = checks();
    // Half an hour: the overseer hears.
    await r.at(1801);
    late = events();
    // The other's check ends: this one's turn.
    await o.end();
    await r.at(1805);
    out = (await r.end()).out; ev = events();
    has(waiting, `loop: check: Wait one (g/w1) waits its turn: ${ONE}, and ${OTHER} is under way`);
  });
  test("  its check doesn't run meanwhile, nor does it land", () => {
    assert.equal(ranMeanwhile, 0);
    hasnt(waiting, "merged into main");
  });
  test("  after half an hour the overseer hears that finished work hasn't landed, and behind what", () => {
    has(late, `landing-waits\tWait one (g/w1) is finished and hasn't landed: it has waited 30 min for its turn to land (${ONE}; ${OTHER} is under way)`);
  });
  test("  when the other's check ends, this one runs, once, and the unit lands", () => {
    has(out, "loop: check: Wait one (g/w1)'s turn, after 30 min");
    assert.equal(checks(), 1);
    assert.equal(state("g/w1"), "done");
  });
  test("  the wait is on record: one event, its minutes first, with the unit it was", () => {
    const l = ev.split("\n").filter((x) => x.split("\t")[3] === "waited");
    assert.equal(l.length, 1, ev);
    assert.deepEqual(l[0].split("\t").slice(3), ["waited", `30 min for the landing lock: Wait one (g/w1) had its turn after ${OTHER} (${ONE})`, "g/w1"]);
  });
  test("  the lock is let go of after its check", () => { assert.ok(!lockHeld(LOCK)); });
});

describe("a check that waits under a minute leaves no event", () => {
  test("ten seconds behind another's: it runs, and nothing is recorded of the wait", async () => {
    setup("add-unit", "g/w2", "--title", "Wait two");
    const before = events();
    const o = await otherCheck();
    const r = loop(["--hours", "3", "--max", "1"]);
    await r.until("loop: check: Wait two (g/w2) waits its turn");
    await r.at(10);
    await o.end();
    await r.at(13);
    const out = (await r.end()).out;
    has(out, "loop: check: Wait two (g/w2)'s turn, after 0 min");
    assert.equal(state("g/w2"), "done");
    hasnt(events().slice(before.length), "\twaited\t");
  });
});

describe("a check still waiting at its limit gives no verdict: the lane goes on, and the branch is checked again later", () => {
  let out = "", ev = "", before = 0;
  test("ten minutes (FACTORY_MEM_WAIT) behind another's check: it stops waiting", async () => {
    setup("add-unit", "g/w3", "--title", "Wait three");
    before = checks();
    const mark = events().length;
    const o = await otherCheck();
    const r = loop(["--hours", "3", "--max", "1"], { FACTORY_MEM_WAIT: "600" });
    await r.until("loop: check: Wait three (g/w3) waits its turn");
    await r.at(601);
    out = (await r.end()).out; ev = events().slice(mark);
    await o.end();
    has(out, `loop: check: Wait three (g/w3): \`just check\` gave no verdict on it: a heavy job in it couldn't get its turn (exit 75) (the landing check never started: it waited 10 min for its turn and got none (${ONE}; ${OTHER} is under way))`);
  });
  test("  its check never ran, and the unit isn't landed nor sent back: it waits, pushed", () => {
    assert.equal(checks(), before);
    assert.equal(state("g/w3"), "merging");
    has(f.onBranch("unit/g/w3", "out/g-w3.txt"), "work on g/w3");
  });
  test("  the overseer hears, as for any check with no verdict", () => { has(ev, "check-unrun\tWait three (g/w3): `just check` gave no verdict on it"); });
  test("  and the wait is on record", () => { has(ev, `waited\t10 min for the landing lock: Wait three (g/w3) gave up waiting behind ${OTHER} (${ONE})\tg/w3`); });
  test("  the next run lands it, the lock free", async () => {
    // (Its clock past the run before, which ended ten minutes ahead of the real one.)
    const o2 = (await loop(["--hours", "3", "--max", "0"], { FACTORY_CHECK_RETRY: "0" }, nextSecond() + 900).end()).out;
    assert.equal(state("g/w3"), "done", o2);
  });
});

describe("a lane stopped under its landing check lets go of the machine's lock", () => {
  // (The check waits while <locks>/hold-check is there, and notes that it's running.)
  const g2 = loopFactory("landstop", { check: 'touch "$FACTORY_LOCKS/checking"; while [ -e "$FACTORY_LOCKS/hold-check" ]; do sleep 0.1; done' });
  const LOCK2 = path.join(g2.w.env.FACTORY_CPU_LOCKS!, "landing.lock");
  test("stopped while its check runs: the lock is free as its exit steps end, in this process, which lives on", async () => {
    g2.setup("add-unit", "g/s1", "--title", "Stop one");
    fs.writeFileSync(path.join(g2.a.locks, "hold-check"), "");
    after(() => fs.rmSync(path.join(g2.a.locks, "hold-check"), { force: true }));
    const r = g2.loop(["--hours", "3", "--max", "1"]);
    await waitFor(() => fs.existsSync(path.join(g2.a.locks, "checking")), "its landing check is running");
    const held = lockHeld(LOCK2);
    process.emit("SIGTERM");
    await r.end();
    assert.ok(held, "the lock was held while its check ran");
    assert.ok(!lockHeld(LOCK2), "the lock is free once the lane has stopped");
  });
});
