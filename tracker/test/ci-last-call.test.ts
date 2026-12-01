// The tracker CLI end to end: last call's hold on CI and its order (#48). In last call, with a
// ci.affected hook, due CI waits while shared work (a unit of a group with no CI) is in flight
// anywhere, but only while the time left to the stop covers the runs still to come here, by how
// long each took last time, plus 10 minutes; and a group that ran in this last call comes after
// every due one that hasn't. Run: node --test tracker/test/
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { trackerRepo, has, hasnt, sleep } from "../../test/lib/index.ts";

const f = trackerRepo("repo", { FACTORY_TAG: "worker1", FACTORY_EVIDENCE_MIN: "0" });
const { t, ok, setup } = f;
setup(["init", "--title", "Last call's CI"]);
f.edit("tracker/project.json", (p) => { p.ci = { steps: { drill: { cmd: "just drill {group}" } }, affected: "true" }; });

const now = () => Math.floor(Date.now() / 1000);
// ci-next --json in last call, its stop s seconds away (none: no stop time given).
const lc = (s: number | null, add: Record<string, string> = {}) => {
  const r = t(["ci-next", "--json"], { FACTORY_LAST_CALL: "1", ...(s === null ? {} : { FACTORY_LAST_CALL_STOP: String(now() + s) }), ...add });
  return JSON.parse(r.stdout);
};
// Three groups whose CI passed, each run taking 60 s, then touched by shared code landing: due.
describe("setup: three groups due after shared code landed, more shared work in flight on another machine", () => {
  test("three due, one shared unit in progress elsewhere", async () => {
    for (const [g, p] of [["ha", "10"], ["hb", "5"], ["hc", "0"]]) {
      setup(["add-group", g, "--title", `Group ${g.toUpperCase()}`, "--ci", "drill", "--priority", p]);
      setup(["add-unit", `${g}/a`, "--title", `${g} unit`]); setup(["done", `${g}/a`, "--evidence", "x"]);
      setup(["ci-pass", g, "--evidence", "drill matched", "--secs", "60"]);
    }
    setup(["add-group", "hs", "--title", "Shared code"]);
    setup(["add-unit", "hs/one", "--title", "Shared one"]); setup(["add-unit", "hs/two", "--title", "Shared two"]);
    setup(["claim", "hs/two"], { FACTORY_TAG: "far1", FACTORY_HOST: "far" });
    await sleep(1000);
    for (const g of ["ha", "hb", "hc"]) setup(["ci-touch", g, "--why", "shared code changed"]);
    for (const g of ["ha", "hb", "hc"]) has(ok(["ci", g]), "due");
  });
});

describe("the hold: with time to spare, due CI waits for the shared work in flight", () => {
  test("two hours left: nothing to run, and the lane waits", () => {
    const j = lc(7200);
    assert.equal(j.code, 1); assert.equal(j.wait, true);
    has(j.why, "last call: CI of Group HA, Group HB, Group HC waits for shared work in flight to land (Shared two (hs/two) in progress on far)");
    hasnt(j.why, "no CI due");
  });
  test("  it says until when", () => { has(lc(7200).why, "at the latest, to fit before the stop"); });
  test("less time left than the three runs and 10 minutes: it runs, the first by priority", () => {
    assert.equal(lc(3 * 60 + 600 - 30).group, "ha");
  });
  test("just more: still held", () => { assert.equal(lc(3 * 60 + 600 + 60).code, 1); });
  test("meanwhile next passes over a unit whose usual session runs past the hold, and takes one that fits", () => {
    setup(["drop", "hs/one", "--why", "test"]);
    setup(["add-unit", "hs/long", "--title", "Shared long", "--min-minutes", "60", "--priority", "10"]);
    setup(["add-unit", "hs/short", "--title", "Shared short", "--min-minutes", "5"]);
    const next = (s: number | null) => JSON.parse(t(["next", "--json"], { FACTORY_LAST_CALL: "1", ...(s === null ? {} : { FACTORY_LAST_CALL_STOP: String(now() + s) }) }).stdout);
    // The hold lapses 20 minutes from now.
    const held = next(3 * 60 + 600 + 20 * 60), free = next(null);
    setup(["drop", "hs/long", "--why", "test"]); setup(["drop", "hs/short", "--why", "test"]);
    assert.equal(held.id, "hs/short");
    assert.equal(free.id, "hs/long");
  });
  test("  with only units that run past it: none, saying why", () => {
    setup(["add-unit", "hs/long2", "--title", "Shared long two", "--min-minutes", "60"]);
    const j = JSON.parse(t(["next", "--json"], { FACTORY_LAST_CALL: "1", FACTORY_LAST_CALL_STOP: String(now() + 3 * 60 + 600 + 20 * 60) }).stdout);
    setup(["drop", "hs/long2", "--why", "test"]);
    assert.equal(j.code, 1);
    has(j.why, "won't fit in the 20 min left before CI here runs (last call: it waits that long at most for shared work in flight)");
  });
  test("  but not over a merge unit, nor a second check: those land work already done", () => {
    const next = (args: string[] = []) => JSON.parse(t(["next", "--json", ...args], { FACTORY_LAST_CALL: "1", FACTORY_LAST_CALL_STOP: String(now() + 3 * 60 + 600 + 20 * 60) }).stdout);
    setup(["add-group", "merge", "--title", "Stuck merges"]);
    setup(["add-unit", "merge/hs-x", "--title", "Land Shared x", "--min-minutes", "60"]);
    const merge = next(["--group", "merge"]);
    setup(["drop", "merge/hs-x", "--why", "test"]);
    setup(["add-unit", "hs/rev", "--title", "Shared reviewed", "--min-minutes", "60"]);
    setup(["claim", "hs/rev"], { FACTORY_TAG: "far2", FACTORY_HOST: "far" });
    setup(["review", "hs/rev", "--evidence", "x"], { FACTORY_TAG: "far2", FACTORY_HOST: "far" });
    const check = next();
    setup(["drop", "hs/rev", "--why", "test"]);
    assert.equal(merge.id, "merge/hs-x");
    assert.equal(check.id, "hs/rev");
  });
  test("not in last call: it runs", () => { assert.equal(JSON.parse(ok(["ci-next", "--json"])).group, "ha"); });
  test("no stop time given: it runs", () => { assert.equal(lc(null).group, "ha"); });
  test("no ci.affected hook: it runs (nothing landing outside a group makes its CI due)", () => {
    f.edit("tracker/project.json", (p) => { delete p.ci.affected; });
    const g = lc(7200).group;
    f.edit("tracker/project.json", (p) => { p.ci.affected = "true"; });
    assert.equal(g, "ha");
  });
  test("a group with no run time on record isn't held", () => {
    setup(["add-group", "hn", "--title", "Group HN", "--ci", "drill"]);
    setup(["add-unit", "hn/a", "--title", "hn unit"]); setup(["done", "hn/a", "--evidence", "x"]);
    const j = lc(7200);
    setup(["drop", "hn/a", "--why", "test"]);
    assert.equal(j.group, "hn");
  });
  test("work in flight of a group with CI holds nothing", () => {
    setup(["add-unit", "hc/b", "--title", "hc unit b"]);
    setup(["unclaim", "hs/two", "--unstarted"], { FACTORY_TAG: "far1", FACTORY_HOST: "far" });
    setup(["claim", "hc/b"], { FACTORY_TAG: "far1", FACTORY_HOST: "far" });
    const j = lc(7200);
    setup(["unclaim", "hc/b", "--unstarted"], { FACTORY_TAG: "far1", FACTORY_HOST: "far" });
    assert.equal(j.group, "ha");
  });
  test("in review counts as in flight", () => {
    setup(["claim", "hs/two"], { FACTORY_TAG: "far1", FACTORY_HOST: "far" });
    setup(["review", "hs/two", "--evidence", "x"], { FACTORY_TAG: "far1", FACTORY_HOST: "far" });
    has(ok(["state", "hs/two"]), "review");
    assert.equal(lc(7200).code, 1);
  });
  test("once it's done: it runs", () => {
    setup(["done", "hs/two", "--evidence", "checked", "--checker", "checker1"], { FACTORY_TAG: "checker1" });
    assert.equal(lc(7200).group, "ha");
  });
});

describe("the order: a group that ran in this last call goes after every one that hasn't", () => {
  // When last call began: after every run above.
  let since = "";
  test("HA ran in last call and is due again: HB goes first, HA's priority aside", async () => {
    await sleep(1000);
    since = String(now());
    setup(["ci-pass", "ha", "--evidence", "drill matched", "--secs", "60"]);
    await sleep(1000);
    setup(["ci-touch", "ha", "--why", "shared code changed again"]);
    has(ok(["ci", "ha"]), "due");
    assert.equal(lc(null, { FACTORY_LAST_CALL_SINCE: since }).group, "hb");
  });
  test("  without the start of last call, priority as before", () => { assert.equal(lc(null).group, "ha"); });
  test("  outside last call too", () => { assert.equal(JSON.parse(ok(["ci-next", "--json"], { FACTORY_LAST_CALL_SINCE: since })).group, "ha"); });
  test("  a failure counts as a run", async () => {
    setup(["ci-next", "--claim", "--group", "hb"], { FACTORY_LAST_CALL: "1" });
    setup(["ci-fail", "hb", "--step", "drill", "--evidence", "drill: row 3 differs", "--secs", "60"]);
    await sleep(1000);
    setup(["ci-touch", "hb", "--why", "shared code changed again"]);
    has(ok(["ci", "hb"]), "due");
    assert.equal(lc(null, { FACTORY_LAST_CALL_SINCE: since }).group, "hc");
  });
});
