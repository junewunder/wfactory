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
import { heldByHand, needsOwner, ownerWords } from "../../runtime/src/fleet-preflight.ts";
import { ymdHm } from "../../runtime/src/sys.ts";
import type { State } from "../../tracker/src/types.ts";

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
  test("is a finding, naming the group and the command that turns its CI off", () => {
    r = f.run(["preflight"]);
    assert.equal(r.code, 0, r.stdout);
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
  test("  fleet preflight --strict exits 1 on it", () => { assert.equal(f.run(["preflight", "--strict"]).code, 1); });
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
  test("a group whose data another group's open unit works on isn't one (its CI covers that unit)", () => {
    f.group("user");
    f.setup(["edit-group", "old", "--data", "x=1"]);
    f.setup(["add-unit", "user/on-old", "--title", "Works on old's data", "--data", "old"]);
    hasnt(f.run(["preflight"]).stdout, "Group old (old)");
    f.setup(["drop", "user/on-old", "--why", "test"]);
    has(f.run(["preflight"]).stdout, "Group old (old)");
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
  test("is a finding, naming the machine, the unit, and the command that takes it out of the lanes' way", () => {
    r = f.run(["preflight"]);
    assert.equal(r.code, 0, r.stdout);
    has(r.stdout, `pre-flight: the first unit ${HOST}'s lanes would take, Frame times while they play (g/hands), says it needs the owner. Fix: \`just tracker block g/hands --why "needs the owner's hands"\``);
  });
  test("  and the queue's head is listed", () => { has(r.stdout, `${HOST}: Frame times while they play (g/hands)`); });
  test("fleet start prints it for a machine it starts lanes on (--strict: refused before any lane)", () => {
    const s = f.run(["start", "--lanes", "1", "--strict"]);
    assert.equal(s.code, 2, s.stdout);
    has(s.stdout, "says it needs the owner");
    hasnt(s.stdout, `=== ${HOST} lane 1`);
  });
  test("  not for one it starts none on (--lanes 0)", () => { hasnt(f.run(["start", "--lanes", "0"]).stdout, "pre-flight"); });
  test("behind due CI, it's still found", () => {
    f.ciGroup("c", 1);
    const p = f.run(["preflight"]);
    has(p.stdout, `${HOST}: Group c's CI (c), then Frame times while they play (g/hands)`);
    has(p.stdout, "says it needs the owner");
    f.setup(["edit-group", "c", "--ci", "none"]);
  });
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

test("a card that says it doesn't need the owner isn't taken for one that does", () => {
  const w = ["the owner", "Sam Doe", "Sam"];
  assert.ok(needsOwner("Needs the owner's hands.", w));
  assert.ok(needsOwner("needs Sam at the desk", w));
  assert.ok(needsOwner("Only Sam Doe can sign in.", w));
  assert.ok(!needsOwner("This doesn't need the owner's hands.", w));
  assert.ok(!needsOwner("Done without the owner's hands.", w));
  assert.ok(!needsOwner("Samples need the build", w));
  assert.ok(!needsOwner("It no longer needs the owner's hands.", w));
  assert.ok(!needsOwner("It never needs Sam.", w));
});
test("the owner's words: the profile's Name, its first word, and \"Address me as\"; never a first word like \"the\"", () => {
  const dir = fs.mkdtempSync(path.join(process.env.TMPDIR || "/tmp", "pf-"));
  const p = path.join(dir, "profile.md");
  fs.writeFileSync(p, "# wfactory profile\n\n- **Name:** Sam Doe\n- **Address me as:** the boss\n");
  assert.deepEqual(ownerWords({ WFACTORY_PROFILE: p }), ["the owner", "Sam Doe", "Sam", "the boss"]);
  fs.writeFileSync(p, "- **Name:** The Crew\n- **Address me as:** <fill: what agents call you>\n");
  assert.deepEqual(ownerWords({ WFACTORY_PROFILE: p }), ["the owner", "The Crew"]);
  fs.rmSync(dir, { recursive: true });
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
  // The store, its copy the one here.
  const st = (p: string) => path.join(path.dirname(f.F), "store", p);
  fs.mkdirSync(st("stamps"), { recursive: true }); fs.mkdirSync(st("groups/s/out"), { recursive: true });
  fs.copyFileSync(at("work/.store/groups/s.json"), st("stamps/s.json"));
  fs.copyFileSync(at("work/out/s/old.bin"), st("groups/s/out/old.bin"));
  let r = { code: 0, stdout: "", stderr: "" };
  test("with nothing newer than the stamp, nothing is found", () => { assert.deepEqual(lines(f.run(["preflight"]).stdout), []); });
  test("a file written since, by hand, is a finding", () => {
    fs.writeFileSync(at("work/out/s/new.bin"), "made by hand\n");
    r = f.run(["preflight"]);
    has(r.stdout, "pre-flight: s's copy here holds 1 file the store never saw, and nothing marks it worked on (the newest, out/new.bin, from");
  });
  test("  the store's copy still the one here: the fix sends it", () => {
    has(r.stdout, "the store's copy is still the one here, so nothing has replaced it yet, and nothing will send it. Fix: `just tracker lease take s` (unless this machine holds it already), then `just store up s by-hand` sends it");
  });
  test("  and once it has, as printed, nothing is found", () => {
    f.setup(["lease", "take", "s"]);   // just tracker lease take s
    const u = cmd(path.join(f.F, "factory/store.sh"), ["up", "s", "by-hand"], { cwd: f.F, env: f.w.env, merged: true });
    assert.equal(u.code, 0, u.stdout);
    assert.ok(fs.existsSync(st("groups/s/out/new.bin")), "the work is on the store");
    assert.deepEqual(lines(f.run(["preflight"]).stdout), []);
  });
  test("the store's copy moved on since: the fix is take --keep or --replace", () => {
    fs.writeFileSync(at("work/out/s/newer.bin"), "made by hand again\n");
    const later = new Date(Date.now() + 120e3); fs.utimesSync(at("work/out/s/newer.bin"), later, later);   // past the stamp store up just wrote
    fs.writeFileSync(st("stamps/s.json"), JSON.stringify({ host: "elsewhere", unit: "s/two", at: new Date(STAMP + 7200e3).toISOString() }) + "\n");
    const p = f.run(["preflight"]);
    has(p.stdout, "the store's copy has moved on since, so a copy down here would refuse over it");
    has(p.stdout, "Fix: `just store take s --new --keep` if the work counts, `just store take s --new --replace` if the store's copy does (the work is kept aside)");
  });
  test("  a store's copy newer than the work: a copy down would set it aside, not refuse", () => {
    const stamp = fs.readFileSync(st("stamps/s.json"), "utf8");
    fs.writeFileSync(st("stamps/s.json"), JSON.stringify({ host: "elsewhere", unit: "s/three", at: new Date(Date.now() + 3600e3).toISOString() }) + "\n");
    has(f.run(["preflight"]).stdout, "so a copy down here would set it aside (kept, as a set to check)");
    fs.writeFileSync(st("stamps/s.json"), stamp);
  });
  test("  and once the printed fix has run, nothing is found", () => {
    const t = cmd(path.join(f.F, "factory/store.sh"), ["take", "s", "--new", "--keep"], { cwd: f.F, env: f.w.env, merged: true });
    assert.equal(t.code, 0, t.stdout);
    assert.deepEqual(lines(f.run(["preflight"]).stdout), []);
  });
  test("marked worked on (a session's mark), it's the store's to settle: nothing is found", () => {
    fs.writeFileSync(at("work/.store/groups/s.unsent"), "");
    assert.deepEqual(lines(f.run(["preflight"]).stdout), []);
  });
});

describe("the lanes held off", () => {
  const f = factory("held");
  f.setup(["lanes", "off", "--for", "a sweep of shared code"]);
  test("is a finding, with the command that lets them go", () => {
    const r = f.run(["preflight"]);
    assert.equal(r.code, 0, r.stdout);
    has(r.stdout, "pre-flight: the lanes are held off for a sweep of shared code");
    has(r.stdout, "Fix: `just fleet on`");
  });
  test("let go, nothing is found", () => {
    f.setup(["lanes", "on"]);
    assert.deepEqual(lines(f.run(["preflight"]).stdout), []);
  });
});

describe("a group's data held by hand (store hold), left over from a sweep or a sprint", () => {
  const f = factory("byhand");
  f.group("h"); f.group("far");
  f.setup(["edit-group", "h", "--data", "x=1"]);
  f.setup(["lease", "take", "h", "--hold"]);   // as `just store hold h` takes it
  // Another machine's hold, as its own store hold would have written it.
  f.editMain("tracker/leases.json", (j) => { j.leases.push({ id: "far", host: "elsewhere", at: "2026-11-30T21:00:00Z", beat: "2026-11-30T21:00:00Z", hold: { at: "2026-11-30T21:00:00Z", by: "a sprint's session" } }); });
  let r = { code: 0, stdout: "", stderr: "" };
  test("is a finding per group, naming who holds it and since when, and the command that gives it back", () => {
    r = f.run(["preflight"]);
    assert.equal(r.code, 0, r.stdout);
    has(r.stdout, `pre-flight: Group h (h)'s data is held by hand on ${HOST} (by `);
    has(r.stdout, "so no other machine works on it until it's given back. Fix: `just store give h` copies its data back and gives the lease back");
  });
  test("  another machine's hold too, with the time it was taken and the command to run there", () => {
    has(r.stdout, `pre-flight: Group far (far)'s data is held by hand on elsewhere (by a sprint's session, since ${ymdHm(new Date("2026-11-30T21:00:00Z"))}), so no other machine works on it`);
    has(r.stdout, "Fix: `just store give far` on elsewhere copies");
    assert.equal(lines(r.stdout).length, 2, r.stdout);
  });
  test("  fleet start prints it, and --strict refuses (exit 2)", () => {
    has(f.run(["start", "--lanes", "0"]).stdout, "pre-flight: Group h (h)'s data is held by hand");
    assert.equal(f.run(["start", "--lanes", "0", "--strict"]).code, 2);
  });
  test("given back, nothing is found", () => {
    f.setup(["lease", "release", "h", "--held"]);
    f.editMain("tracker/leases.json", (j) => { j.leases = j.leases.filter((l: { id: string }) => l.id !== "far"); });
    assert.deepEqual(lines(f.run(["preflight"]).stdout), []);
  });
});

test("a hold whose time can't be read is named without one", () => {
  const T = { leases: [{ id: "g", host: "elsewhere", at: "", hold: { at: "garbled", by: "a sweep's session" } }], groupById: new Map() } as unknown as State;
  const [x] = heldByHand(T, "here");
  assert.equal(x.what, "g's data is held by hand on elsewhere (by a sweep's session), so no other machine works on it until it's given back");
});
