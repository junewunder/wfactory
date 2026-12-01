// fleet preflight, and the start of fleet start: the traps an overseer once found by hand before a
// night's start, each found here in a factory that has it, and not in one that doesn't. (One
// factory's night: passing a gate turned group CI back on for 24 groups nobody worked on any more;
// a unit only the owner could do sat first in a machine's queue; a group's copy held work the store
// never saw, which a copy down then replaced.) None of this starts a lane: fleet start runs here
// with --lanes 0, or refuses with --strict, before any.
// Run: node --test test/scripts/preflight.test.ts
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { originFactory, cmd, has, hasnt, ago, HOST } from "../lib/index.ts";

const MONTH = 30 * 24;
// A factory past its opening, with a CI step and a store whose groups keep work/out/<group>.
function factory(name: string) {
  const f = originFactory(name, {
    prepare: (F) => {
      const pf = path.join(F, "tracker/project.json"), pj = JSON.parse(fs.readFileSync(pf, "utf8"));
      pj.ci = { steps: { build: { cmd: "true" } } };
      pj.store = { remote: path.join(path.dirname(F), "store"), paths: { out: "work/out/{group}" } };
      fs.writeFileSync(pf, JSON.stringify(pj, null, 2) + "\n");
      fs.appendFileSync(path.join(F, ".gitignore"), "work/\n");
    },
  });
  const { w, F } = f;
  const setup = (args: string[]) => w.setup(args, F);
  const run = (args: string[]) => cmd(path.join(F, "factory/fleet.sh"), args, { cwd: F, env: w.env, merged: true });
  // A group with CI whose one unit was done `hours` ago (its record backdated on origin, as time
  // passing would).
  const group = (g: string, ...more: string[]) => setup(["add-group", g, "--title", `Group ${g}`, ...more]);
  const ciGroup = (g: string, hours: number) => {
    group(g, "--ci", "build");
    setup(["add-unit", `${g}/one`, "--title", `${g}'s one unit`]);
    setup(["claim", `${g}/one`]);
    setup(["done", `${g}/one`, "--evidence", "done in the test"]);
    f.editMain(`tracker/groups/${g}.json`, (j) => { for (const u of j.units) if (u.record) u.record.at = ago(hours); });
  };
  return { ...f, setup, run, group, ciGroup };
}
const lines = (out: string) => out.split("\n").filter((l) => l.startsWith("pre-flight: ") && !l.includes("none of the known traps"));

describe("a clean factory", () => {
  const f = factory("clean");
  f.group("g");
  f.setup(["add-unit", "g/a", "--title", "An ordinary unit"]);
  f.ciGroup("busy", 1);
  test("fleet preflight finds nothing (exit 0)", () => {
    const r = f.run(["preflight"]);
    assert.equal(r.code, 0, r.stdout);
    assert.deepEqual(lines(r.stdout), []);
    has(r.stdout, "pre-flight: none of the known traps found");
  });
  test("  and says what this machine's queue starts with", () => { has(f.run(["preflight"]).stdout, `${HOST}: `); });
  test("fleet start prints no finding, and goes on as before", () => {
    const r = f.run(["start", "--lanes", "0"]);
    assert.equal(r.code, 0, r.stdout);
    hasnt(r.stdout, "pre-flight");
    has(r.stdout, `=== ${HOST}: asked for 0 lanes`);
  });
  test("  --strict too", () => {
    const r = f.run(["start", "--lanes", "0", "--strict"]);
    assert.equal(r.code, 0, r.stdout);
    hasnt(r.stdout, "pre-flight");
  });
});

describe("group CI due for a group nobody works on any more", () => {
  const f = factory("idle");
  f.ciGroup("old", MONTH);       // its last unit done a month ago, none open
  f.ciGroup("recent", 2 * 24);   // done two days ago
  f.ciGroup("opened", MONTH);    // done a month ago, but a unit of it is open
  f.setup(["add-unit", "opened/two", "--title", "A new unit of opened"]);
  let r = { code: 0, stdout: "", stderr: "" };
  test("is a finding (exit 1), naming the group and the command that turns its CI off", () => {
    r = f.run(["preflight"]);
    assert.equal(r.code, 1, r.stdout);
    has(r.stdout, "pre-flight: 1 group's CI is due, though none of its units was done in 14 days or is open, so lanes would run it first: Group old (old). Fix: `just tracker edit-group old --ci none`");
  });
  test("  which is the only one: a group done in the last 14 days, or with a unit open, isn't", () => { assert.equal(lines(r.stdout).length, 1, r.stdout); });
  test("  --days moves the line", () => {
    const d = f.run(["preflight", "--days", "1"]);
    has(d.stdout, "2 groups' CI is due, though none of their units was done in 1 day or is open");
    has(d.stdout, "Group old (old), Group recent (recent)");
    has(d.stdout, "Fix: `just tracker edit-group <group> --ci none` for each of old recent");
  });
  test("  --days needs a number (exit 2)", () => { assert.equal(f.run(["preflight", "--days", "x"]).code, 2); });
  test("fleet start prints it first, and starts as before", () => {
    const s = f.run(["start", "--lanes", "0"]);
    assert.equal(s.code, 0, s.stdout);
    assert.ok(s.stdout.indexOf("pre-flight: 1 group's CI is due") < s.stdout.indexOf(`=== ${HOST}: asked for 0 lanes`), s.stdout);
  });
  test("fleet start --strict refuses (exit 2), starting nothing", () => {
    const s = f.run(["start", "--lanes", "0", "--strict"]);
    assert.equal(s.code, 2, s.stdout);
    has(s.stdout, "fleet: not started: 1 pre-flight finding (--strict)");
    hasnt(s.stdout, "asked for 0 lanes");
  });
  test("with its CI off, nothing is found", () => {
    f.setup(["edit-group", "old", "--ci", "none"]);
    assert.deepEqual(lines(f.run(["preflight"]).stdout), []);
  });
});

describe("the first unit of a machine's queue needs the owner", () => {
  const f = factory("owner");
  f.group("g");
  f.setup(["add-unit", "g/hands", "--title", "Frame times while they play", "--detail", "Run the frame counter while the owner plays. Needs the owner's hands.", "--priority", "100"]);
  f.setup(["add-unit", "g/plain", "--title", "An ordinary unit"]);
  let r = { code: 0, stdout: "", stderr: "" };
  test("is a finding (exit 1), naming the machine, the unit, and the command that takes it out of the lanes' way", () => {
    r = f.run(["preflight"]);
    assert.equal(r.code, 1, r.stdout);
    has(r.stdout, `pre-flight: the first unit ${HOST}'s lanes would take, Frame times while they play (g/hands), says it needs the owner. Fix: \`just tracker block g/hands --why "needs the owner's hands"\``);
  });
  test("  and the queue's head is listed", () => { has(r.stdout, `${HOST}: Frame times while they play (g/hands)`); });
  test("the owner's name from the profile counts too", () => {
    f.setup(["edit", "g/hands", "--detail", "Run the frame counter while they play: only filled can."]);
    has(f.run(["preflight"]).stdout, "says it needs the owner");
  });
  test("once blocked, the head is a unit the lanes can do: nothing is found", () => {
    f.setup(["block", "g/hands", "--why", "needs the owner's hands"]);
    const p = f.run(["preflight"]);
    assert.deepEqual(lines(p.stdout), []);
    has(p.stdout, `${HOST}: An ordinary unit (g/plain)`);
  });
});

describe("a group's copy here holding work the store never saw", () => {
  const f = factory("unseen");
  f.group("s");
  f.setup(["edit-group", "s", "--data", "x=1"]);
  const at = (p: string) => path.join(f.F, p);
  const STAMP = Date.parse("2026-06-01T12:00:00Z");
  // The copy here as last stamped from the store: one file, as the store had it.
  fs.mkdirSync(at("work/.store/groups"), { recursive: true });
  fs.mkdirSync(at("work/out/s"), { recursive: true });
  fs.writeFileSync(at("work/out/s/old.bin"), "the store's\n");
  fs.utimesSync(at("work/out/s/old.bin"), new Date(STAMP - 3600e3), new Date(STAMP - 3600e3));
  fs.writeFileSync(at("work/.store/groups/s.json"), JSON.stringify({ host: "elsewhere", unit: "s/one", at: new Date(STAMP).toISOString() }) + "\n");
  let r = { code: 0, stdout: "", stderr: "" };
  test("with nothing newer than the stamp, nothing is found", () => { assert.deepEqual(lines(f.run(["preflight"]).stdout), []); });
  test("a file written since, by hand, is a finding (exit 1), with the two ways out", () => {
    fs.writeFileSync(at("work/out/s/new.bin"), "made by hand\n");
    r = f.run(["preflight"]);
    assert.equal(r.code, 1, r.stdout);
    has(r.stdout, "pre-flight: s's copy here holds 1 file the store never saw, and nothing marks it worked on (the newest, out/new.bin, from");
    has(r.stdout, "Fix: `just store take s --new --keep` if the work counts, `just store take s --new --replace` if the store's copy does (the work is kept aside)");
  });
  test("marked worked on (a session's mark), it's the store's to settle: nothing is found", () => {
    fs.writeFileSync(at("work/.store/groups/s.unsent"), "");
    assert.deepEqual(lines(f.run(["preflight"]).stdout), []);
  });
});

describe("the lanes held off", () => {
  const f = factory("held");
  f.setup(["lanes", "off", "--for", "a sweep of shared code"]);
  test("is a finding (exit 1), with the command that lets them go", () => {
    const r = f.run(["preflight"]);
    assert.equal(r.code, 1, r.stdout);
    has(r.stdout, "pre-flight: the lanes are held off for a sweep of shared code");
    has(r.stdout, "Fix: `just fleet on`");
  });
  test("let go, nothing is found", () => {
    f.setup(["lanes", "on"]);
    assert.deepEqual(lines(f.run(["preflight"]).stdout), []);
  });
});
