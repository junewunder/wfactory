// The tracker CLI end to end: what a run of lanes is narrowed to (a sweep or a sprint run as
// lanes). `next --only "<words>"` offers no unit but those with every one of the words, which
// `find <words> --every` lists; `next --units a,b,c` no unit but those, in that order, each once
// what it needs is done. With either, what `next` says when it has none to offer is of those units
// alone: it waits while one of them can still move, and says what they wait on that the run
// doesn't take.
// Run: node --test tracker/test/
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { trackerRepo, has, hasnt } from "../../test/lib/index.ts";

const f = trackerRepo("repo", { FACTORY_TAG: "s1", FACTORY_EVIDENCE_MIN: "0" });
const { t, ok, setup } = f;
setup(["init", "--title", "Narrowed runs"]);
const next = (args: string[], add = {}) => JSON.parse(t(["next", "--json", ...args], add).stdout);
const claim = (args: string[], tag: string) => JSON.parse(t(["next", "--claim", "--json", ...args], { FACTORY_TAG: tag }).stdout);
const done = (id: string, tag: string) => setup(["done", id, "--evidence", "worked"], { FACTORY_TAG: tag });

describe("next --only: no unit but those with every one of the words", () => {
  test("setup: shared-code units and others, one of the others first in line", () => {
    setup(["add-group", "g", "--title", "Group"]);
    setup(["add-unit", "g/first", "--title", "Hitbox table", "--priority", "9", "--detail", "The work nobody shares"]);
    setup(["add-unit", "g/cam", "--title", "Shared camera code"]);
    setup(["add-unit", "g/hud", "--title", "HUD colours", "--detail", "Uses the shared palette code."]);
    setup(["add-unit", "g/palette", "--title", "Palette loader, shared", "--detail", "Code every fighter loads."]);
    setup(["add-unit", "g/coding", "--title", "Coding standards page"]);
  });
  test("without it, the first in line is offered", () => { assert.equal(next([]).id, "g/first"); });
  test("with it, the first unit that has every word, in the usual order", () => { assert.equal(next(["--only", "shared code"]).id, "g/cam"); });
  test("a word in the detail counts, and other endings of a word do (sharing, codes)", () => {
    assert.equal(next(["--only", "sharing codes", "--skip-units", "g/cam"]).id, "g/hud");
  });
  test("a unit with one of the words and not the other isn't taken (\"shares\" alone, \"coding\" alone)", () => {
    const j = next(["--only", "shared code", "--skip-units", "g/cam,g/hud,g/palette"]);
    assert.equal(j.code, 1);
  });
  test("find --every lists the same units, and find alone lists the others too", () => {
    const every = ok(["find", "shared", "code", "--every"]);
    for (const id of ["g/cam", "g/hud", "g/palette"]) has(every, `(${id})`);
    for (const id of ["g/first", "g/coding"]) hasnt(every, `(${id})`);
    has(ok(["find", "shared", "code"]), "(g/first)");
  });
  test("find --every before the words keeps them all", () => { has(ok(["find", "--every", "shared", "code"]), "(g/cam)"); });
  test("find --every with -n after it: that many, and the rest counted", () => {
    const out = ok(["find", "shared", "code", "--every", "-n", "1"]);
    assert.equal(out.split("\n").filter((l) => l.startsWith("- ")).length, 1, out);
    has(out, "(2 weaker matches left out; -n 3 shows them all)");
  });
  test("a word too short or too common to match by narrows nothing, and both say so", () => {
    // ("ui" is under three letters: the units with "code" are the ones taken, "coding" among them.)
    const every = ok(["find", "ui", "code", "--every"]);
    for (const id of ["g/cam", "g/hud", "g/palette", "g/coding"]) has(every, `(${id})`);
    hasnt(every, "(g/first)");
    has(every, '(not matched by: "ui", too short or too common)');
    const j = next(["--only", "ui code", "--skip-units", "g/cam,g/hud,g/palette,g/coding"]);
    has(j.why, 'nothing workable among the 4 units with the words "ui code" (--only; not matched by: "ui", too short or too common)');
  });
  test("find --every with no such unit says so", () => { has(ok(["find", "shared", "zebra", "--every"]), 'No unit has every word of "shared zebra"'); });
  test("  and which of the words it couldn't match by, when that's why", () => {
    has(ok(["find", "ui", "zebra", "--every"]), 'No unit has every word of "ui zebra". (not matched by: "ui", too short or too common)');
  });
  test("find --every lists every such unit, not a search's first 20", () => {
    for (let i = 1; i <= 22; i++) setup(["add-unit", `g/many${i}`, "--title", `Bulk sprite sheet ${i}`]);
    const every = ok(["find", "bulk", "sprite", "--every"]);
    assert.equal(every.split("\n").filter((l) => l.startsWith("- ")).length, 22);
    has(ok(["find", "bulk", "sprite"]), "(2 weaker matches left out; -n 22 shows them all)");
    for (let i = 1; i <= 22; i++) setup(["drop", `g/many${i}`, "--why", "test"]);
  });
  test("--claim takes only those: three claims, then none, with the others still ready", () => {
    const got = ["a1", "a2", "a3"].map((tag) => claim(["--only", "shared code"], tag).id);
    assert.deepEqual(got, ["g/cam", "g/hud", "g/palette"]);
    const j = claim(["--only", "shared code"], "a4");
    assert.equal(j.code, 1);
    assert.deepEqual([ok(["state", "g/first"]).trim(), ok(["state", "g/coding"]).trim()], ["ready", "ready"]);
  });
  test("  while they're in progress elsewhere the lane waits, and why is of those units alone", () => {
    const j = next(["--only", "shared code"], { FACTORY_TAG: "a4" });
    assert.equal(j.wait, true);
    assert.equal(j.why, 'nothing workable among the 3 units with the words "shared code" (--only): 3 units in progress elsewhere');
  });
  test("  once they're done there's nothing left, and no wait: the lane stops, though other units are ready", () => {
    done("g/cam", "a1"); done("g/hud", "a2"); done("g/palette", "a3");
    const j = next(["--only", "shared code"], { FACTORY_TAG: "a4" });
    assert.deepEqual([j.code, j.wait], [1, false]);
    assert.equal(j.why, 'nothing workable among the 3 units with the words "shared code" (--only): every one is done or dropped');
  });
  test("a unit filed since that has the words is one of them", () => {
    setup(["add-unit", "g/late", "--title", "Late shared code"]);
    assert.equal(next(["--only", "shared code"]).id, "g/late");
    setup(["drop", "g/late", "--why", "test"]);
  });
  test("words that are no words are refused, exit 2", () => {
    const r = t(["next", "--only", "of a"]);
    assert.equal(r.code, 2);
    has(r.stderr, "--only takes the words its units have");
  });
  test("--only with --units is refused", () => {
    const r = t(["next", "--only", "shared", "--units", "g/first"]);
    assert.equal(r.code, 2);
    has(r.stderr, "--only and --units both say which units to take");
  });
});

describe("next --units: no unit but those, in that order, each once what it needs is done", () => {
  test("setup: a queue of three, the second needing the first, behind a unit that ranks above them all", () => {
    setup(["add-group", "q", "--title", "Queue"]);
    setup(["add-unit", "q/top", "--title", "Top of the tracker", "--priority", "50"]);
    setup(["add-unit", "q/c", "--title", "Third"]);
    setup(["add-unit", "q/a", "--title", "First"]);
    setup(["add-unit", "q/b", "--title", "Second", "--needs", "q/a"]);
  });
  test("the queue's first is offered, whatever ranks above it in the tracker", () => {
    assert.equal(next(["--units", "q/a,q/b,q/c"]).id, "q/a");
    assert.equal(next(["--units", "q/c,q/a,q/b"]).id, "q/c");
  });
  test("with the first claimed, the second waits on it: the third is taken", () => {
    assert.equal(claim(["--units", "q/a,q/b,q/c"], "b1").id, "q/a");
    assert.equal(claim(["--units", "q/a,q/b,q/c"], "b2").id, "q/c");
  });
  test("  then nothing can start, and the lane waits: the first is in progress", () => {
    const j = next(["--units", "q/a,q/b,q/c"], { FACTORY_TAG: "b3" });
    assert.deepEqual([j.code, j.wait], [1, true]);
    has(j.why, "nothing workable among the queue's 3 units (--units): 2 units in progress elsewhere");
  });
  test("  once the first is done, the second is offered", () => {
    done("q/a", "b1");
    assert.equal(claim(["--units", "q/a,q/b,q/c"], "b3").id, "q/b");
  });
  test("  with all three done, nothing is left; the unit above them was never offered", () => {
    done("q/b", "b3"); done("q/c", "b2");
    const j = next(["--units", "q/a,q/b,q/c"], { FACTORY_TAG: "b4" });
    assert.deepEqual([j.code, j.wait], [1, false]);
    assert.equal(j.why, "nothing workable among the queue's 3 units (--units): every one is done or dropped");
    assert.equal(ok(["state", "q/top"]).trim(), "ready");
  });
  test("a unit of the queue that needs one outside it isn't taken, and why names what it waits on", () => {
    setup(["add-unit", "q/out", "--title", "Outside the queue"]);
    setup(["add-unit", "q/d", "--title", "Fourth", "--needs", "q/out"]);
    const j = next(["--units", "q/d"]);
    assert.deepEqual([j.code, j.wait], [1, false]);
    assert.equal(j.why, "nothing workable among the queue's 1 unit (--units): 1 unit waiting on Outside the queue (q/out), which isn't among them (ready)");
  });
  test("  while someone has that unit in hand, the lane waits for it", () => {
    setup(["claim", "q/out"], { FACTORY_TAG: "hand" });
    const j = next(["--units", "q/d"]);
    assert.deepEqual([j.code, j.wait], [1, true]);
    has(j.why, "1 unit waiting on Outside the queue (q/out), which isn't among them (in progress)");
    done("q/out", "hand");
    assert.equal(next(["--units", "q/d"]).id, "q/d");
  });
  test("an ID that names no unit is refused, with the ones like it", () => {
    const r = t(["next", "--units", "q/a,q/forth"]);
    assert.equal(r.code, 2);
    has(r.stderr, 'no unit "q/forth"');
  });
  test("--units with nothing in it is refused", () => { assert.equal(t(["next", "--units", ","]).code, 2); });
  test("a queue with only the owner's question left: nothing can move until they answer (exit 3), whatever else is ready", () => {
    setup(["add-unit", "q/asked", "--title", "Asked about"]);
    setup(["add-unit", "q/free", "--title", "Free to start"]);
    setup(["ask", "--title", "Which way?", "--context", "test", "--option", "a | one | one way", "--option", "b | other | the other", "--default", "a", "--blocks", "q/asked", "--id", "which-way"]);
    const r = t(["next", "--json", "--units", "q/asked"]);
    assert.equal(r.code, 3, r.stdout + r.stderr);
    has(JSON.parse(r.stdout).why, "nothing workable among the queue's 1 unit (--units): 1 unit waiting on you");
    assert.equal(next([]).id, "q/top");
  });
});
