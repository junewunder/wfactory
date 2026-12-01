// Group CI fits in last call (#48, #35): shared work landing elsewhere during last call made each
// group's CI run again. Now, with a ci.affected hook, due CI waits while shared work (a unit of a
// group with no CI) is in flight anywhere, so it runs once after the last landing; but only
// while the runs still to come fit before the stop (by how long each took last time, and 10
// minutes more), after which it runs regardless. The shared work here is another machine's (lane
// b's claims, landed by the test). The loop runs in this process with its clock mocked
// (inproc.ts). Run: node --test test/loop/
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { has, hasnt, readOr } from "../lib/index.ts";
import { hold, hoursFor, nextSecond, realSleep, type Run } from "./inproc.ts";
import { loopFactory, order } from "./factory.ts";

const f = loopFactory("lchold");
const { a, w, setup, t, state, loop } = f;
// Another machine, whose sessions are the shared work in flight (no heartbeat: its claims live).
const b = f.lane("b");
const asB = { FACTORY_TAG: "b1", FACTORY_ACTOR: "session" };
// The ci.affected hook: every range of main touches the groups in affected.groups.
fs.writeFileSync(w.at("affected.sh"), `#!/bin/bash\nwhile read -r g; do [ -z "$g" ] || printf '%s\\tshared code changed\\n' "$g"; done < "${w.at("affected.groups")}"\n`, { mode: 0o755 });
const touches = (...gs: string[]) => fs.writeFileSync(w.at("affected.groups"), gs.map((g) => `${g}\n`).join(""));
touches();
f.editMain("tracker/project.json", (p) => {
  p.ci.affected = `${w.at("affected.sh")} {old} {new}`;
  // What a CI step's environment has (env -0, as the lanes' tests read it).
  p.ci.steps.envdump = { cmd: `env -0 > ${w.at("ci-env.seen")}` };
});
// Lane b lands shared unit u: its code on origin's main, the unit done.
const land = (u: string) => {
  b.git("pull", "-q", "--rebase", "origin", "main");
  fs.writeFileSync(b.at(`${u.replace("/", "-")}.txt`), `${u}\n`);
  b.git("add", "-A"); b.git("commit", "-qm", `${u}: shared code`); b.git("push", "-q", "origin", "HEAD:main");
  b.setup(["done", u, "--evidence", "landed"], asB);
};
// The CI runs of each group (the lc step writes its group to lc.log).
const runs = (g: string) => (readOr(w.at("lc.log")) ?? "").split("\n").filter((x) => x === g).length;
// A group whose CI passed, its run having taken secs.
const passed = (g: string, title: string, secs: number, ci = "lc") => {
  setup("add-group", g, "--title", title, "--ci", ci);
  setup("add-unit", `${g}/a`, "--title", `${title} unit`); setup("done", `${g}/a`, "--evidence", "x");
  setup("ci-pass", g, "--evidence", "x", "--secs", String(secs));
};
// The loop into a timed last call at 60 min (a stop in 2 hours, --last-call 60): a unit Z first,
// held until then, whose landing moves main's code (so the hook touches its groups as last call
// begins).
async function intoLastCall(name: string) {
  setup("add-group", `gz${name}`, "--title", `Group Z${name}`, "--priority", "10");
  setup("add-unit", `gz${name}/wait`, "--title", `Z ${name}`);
  const h = hold(a.locks, `gz${name}/wait`);
  // (A minute ahead of real time: what the sessions record has a real time.)
  const r = loop(["--hours", hoursFor(7200), "--last-call", "60"], {}, nextSecond() + 60);
  await h.held();
  await r.at(3600);
  h.go();
  await r.until("loop: last call,");
  // (Its look in last call at that moment: due CI waits.)
  await r.until("loop: waiting: ");
  return r;
}

// Three groups' CI passed (a minute each); two shared units in progress on machine b. Last call at
// 3600 s; Z's landing then makes all three due; b lands one shared unit at 3700 s, the other at
// 3800 s. Before, each group's CI ran three times (after each landing).
describe("three groups due, shared work landing twice in last call: each group's CI runs once, after the last landing", () => {
  let r: Run, mid = "";
  test("two shared landings in last call", async () => {
    for (const [g, x] of [["ga", "A"], ["gb", "B"], ["gc", "C"]]) passed(g, `Group ${x}`, 60);
    setup("add-group", "gs", "--title", "Shared code");
    for (const n of ["one", "two"]) { setup("add-unit", `gs/${n}`, "--title", `Shared ${n}`); b.setup(["claim", `gs/${n}`], asB); }
    touches("ga", "gb", "gc");
    r = await intoLastCall("a");
    land("gs/one");
    await r.at(3700);
    mid = r.out();
    land("gs/two");
    await r.at(3800);
    await r.end();
  });
  test("  each group's CI ran once", () => { for (const g of ["ga", "gb", "gc"]) assert.equal(runs(g), 1, `${g}: ${readOr(w.at("lc.log"))}`); });
  test("  none while shared work was in flight", () => { assert.equal(order(mid, /ci: Group [ABC] \(g[abc]\): lc/), ""); });
  test("  the lane said why it waited", () => {
    has(mid, "last call: CI of Group A, Group B, Group C waits for shared work in flight to land (Shared");
    has(mid, "in progress on b");
  });
  test("  after the last landing", () => {
    assert.equal(order(r.out().slice(mid.length), /ci: Group [ABC] \(g[abc]\): lc/), "ci: Group A (ga): lc,ci: Group B (gb): lc,ci: Group C (gc): lc");
  });
  test("  each passed", () => { for (const g of ["ga", "gb", "gc"]) has(t("ci", g), "passed (lc)"); });
  test("  the lane stopped once all was done", () => { has(r.out(), "last call is over"); });
});

// Group D's CI took 20 minutes last time. Shared work stays in flight on b past the stop. Last call
// at 3600 s: D waits while more than its run and 10 minutes are left (until 5400 s), then runs.
// Meanwhile lane a doesn't start Shared four, whose least session (50 min) would still be running
// then: the lane is free when the CI runs.
describe("shared work still in flight with too little time left for a run after it: CI runs anyway, before the stop", () => {
  let r: Run, before = "";
  test("D's CI held, then run before the stop", async () => {
    passed("gd", "Group D", 1200, "lc,envdump");
    setup("add-unit", "gs/three", "--title", "Shared three"); b.setup(["claim", "gs/three"], asB);
    setup("add-unit", "gs/four", "--title", "Shared four", "--min-minutes", "50");
    touches("gd");
    r = await intoLastCall("d");
    await r.at(5300);
    before = r.out();
    await r.at(5500);
    await r.at(7200);
    await r.end();
  });
  test("  held while there was time", () => {
    has(before, "last call: CI of Group D waits for shared work in flight to land (Shared three (gs/three) in progress on b)");
    assert.equal(order(before, /ci: Group D \(gd\): lc/), "");
  });
  test("  the lane started no unit that would run past the hold, saying so", () => {
    has(before, "1 unit whose usual session (50 min) won't fit in the 30 min left before CI here runs");
    assert.equal(state("gs/four"), "ready");
  });
  test("  then ran, with the shared work still in flight", () => {
    has(r.out().slice(before.length), "ci: Group D (gd): lc");
    assert.equal(runs("gd"), 1);
    assert.equal(state("gs/three"), "doing");
  });
  test("  before the stop", () => { has(t("ci", "gd"), "passed (lc, envdump)"); });
  test("  its steps saw last call, but not the stop time (the sessions' FACTORY_DEADLINE)", () => {
    const env = (readOr(w.at("ci-env.seen")) ?? "").split("\0");
    assert.ok(env.includes("FACTORY_LAST_CALL=1"), env.join(" "));
    assert.ok(!env.some((x) => x.startsWith("FACTORY_DEADLINE=")), env.join(" "));
  });
});

// The owner's last call (`just fleet last-call`) ends the night now: nothing is held, so due CI
// runs at once though shared work is in flight on b.
describe("in the owner's last call, due CI runs at once, shared work in flight or not", () => {
  let r: Run;
  test("the owner's last call with shared work in flight: CI runs", async () => {
    passed("ge", "Group E", 60);
    // (A touch in the same second as the pass isn't news to it.)
    await realSleep(1100);
    setup("ci-touch", "ge", "--why", "shared code changed");
    fs.mkdirSync(a.at("runs"), { recursive: true }); fs.writeFileSync(a.at("runs/.last-call"), "");
    // (A stop an hour away: in a timed last call, E would wait for the shared work until 49 min.)
    r = loop(["--hours", hoursFor(3600)], {}, nextSecond() + 60);
    await r.until("ci: Group E (ge): lc");
    await r.at(3600);
    await r.end();
  });
  test("  E's CI ran once, held by nothing", () => {
    assert.equal(runs("ge"), 1);
    hasnt(r.out(), "waits for shared work in flight");
  });
  test("  the shared work was still in flight", () => { assert.equal(state("gs/three"), "doing"); });
});

// The stop time moved (`just fleet stop-at`, runs/.stop-at) while CI is held: the hold goes by the
// new one. Group F's CI took 20 minutes last time; Shared three is still in flight on b. Last call
// at 3600 s for a stop at 7200 s: F waits (until 5400 s). The stop moved to 5100 s leaves too
// little time to wait, so F runs at once; moved past last call to 4 hours, last call is called
// off and G's due CI runs as it would outside it.
const moveStop = (r: Run, t: number) => { fs.mkdirSync(a.at("runs"), { recursive: true }); fs.writeFileSync(a.at("runs/.stop-at"), `${r.t0 + t}\n`); };
describe("the stop time moved earlier while CI is held: the hold goes by the new stop, and the CI runs", () => {
  let r: Run, before = "";
  test("held, then the stop moved earlier: F's CI runs", async () => {
    passed("gf", "Group F", 1200);
    touches("gf");
    r = await intoLastCall("f");
    before = r.out();
    moveStop(r, 5100);
    await r.at(3700);
    await r.until("ci: Group F (gf): lc");
    fs.writeFileSync(a.at("runs/.pause"), "");
    await r.at(3710);
    await r.end();
    fs.rmSync(a.at("runs/.stop-at"), { force: true });
  });
  test("  F waited before", () => { has(before, "last call: CI of Group F waits for shared work in flight to land"); });
  test("  ran once, with the shared work still in flight", () => { assert.equal(runs("gf"), 1); assert.equal(state("gs/three"), "doing"); });
});
describe("the stop time moved past last call while CI is held: last call is off, and the CI runs", () => {
  let r: Run, before = "";
  test("held, then last call called off: G's CI runs", async () => {
    passed("gg", "Group G", 1200);
    touches("gg");
    r = await intoLastCall("g");
    before = r.out();
    moveStop(r, 4 * 3600);
    await r.at(3700);
    await r.until("ci: Group G (gg): lc");
    // (Then the lane pauses: outside last call it would take Shared four, whose landing would
    // touch G again.)
    fs.writeFileSync(a.at("runs/.pause"), "");
    await r.at(3710);
    await r.end();
    fs.rmSync(a.at("runs/.stop-at"), { force: true });
  });
  test("  G waited before", () => { has(before, "last call: CI of Group G waits for shared work in flight to land"); });
  test("  last call was called off", () => { has(r.out(), "last call is off: the stop time moved to"); });
  test("  G's CI ran once", () => { assert.equal(runs("gg"), 1); });
});
