// A group's data held by hand, for a sweep or a sprint: store hold takes the lease (held, so it
// never goes stale), copies the store's copy down where nothing here is at stake, and marks the
// copy as owing the store a copy back; store give copies it back, stamped as the hold's, and lets
// the lease go. The incident it comes from: a sweep's workers wrote a group's outputs into work/
// with no store command, the lease taken by hand went stale, and a lane's copy down later treated
// them as an unmarked copy. fleet on names a hold nobody gave back.
// Run: node --test test/store/
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { has, hasnt, readOr } from "../lib/index.ts";
import { storeFactory } from "./factory.ts";

const f = storeFactory(["a", "b"]);
const { add, store, tr, leases, st, asides, write, onStore } = f;
const [a, b] = f.lanes;
type Lane = typeof a;
const pid = String(process.pid);
// The foreman's session, as the tracker names it.
const FOREMAN = { FACTORY_TAG: "foreman1" };
// Every file under a folder: its path from there, with its bytes.
const snap = (dir: string) => new Map(fs.existsSync(dir) ? fs.readdirSync(dir, { recursive: true, withFileTypes: true }).filter((e) => e.isFile()).map((e) => {
  const p = path.join(e.parentPath, e.name);
  return [path.relative(dir, p), crypto.createHash("sha1").update(fs.readFileSync(p)).digest("hex")] as const;
}).sort() : []);
// A group's copy in a lane and on the store: both data paths.
const copyOf = (l: Lane, g: string) => ({ out: snap(l.at(`work/out/${g}`)), mod: snap(l.at(`mods/m-${g}`)) });
const storeCopy = (g: string) => ({ out: snap(st(`groups/${g}/out`)), mod: snap(st(`groups/${g}/mod`)) });
const stampOf = (g: string) => JSON.parse(readOr(st(`stamps/${g}.json`)) || "{}") as { unit?: string; host?: string };
const lease = (g: string) => (JSON.parse(tr(a, ["leases", "--json"]).stdout) as { id: string; host: string; stale: boolean; hold?: { by: string } }[]).find((l) => l.id === g);
const unsent = (l: Lane, g: string) => fs.existsSync(l.at(`work/.store/groups/${g}.unsent`));
// A sweep's workers writing outputs straight into work/, with no store command.
const byHand = (l: Lane, g: string) => {
  write(l.at(`work/out/${g}/model.bin`), "a model made by hand\n");
  write(l.at(`work/out/${g}/sub/stage.ok`), "built\n");
  write(l.at(`mods/m-${g}/mod.txt`), "the mod made by hand\n");
};

for (const g of ["f1", "f2", "f3", "f4", "f5"]) onStore(g);

describe("store hold: the lease held by hand, the store's copy down, the copy marked as owing a copy back", () => {
  let r = { code: 0, stdout: "", stderr: "" };
  test("hold", () => { r = store(a, ["hold", "f1"], FOREMAN); assert.equal(r.code, 0, r.stderr); has(r.stdout, "f1: held by hand on a"); });
  test("  this machine leases the group, held by hand by the foreman's session", () => { has(leases(), "f1=a"); assert.equal(lease("f1")?.hold?.by, "foreman1"); });
  test("  the store's copy is here", () => { assert.deepEqual(copyOf(a, "f1").out, storeCopy("f1").out); });
  test("  and the copy owes the store a copy back", () => { assert.ok(unsent(a, "f1")); has(store(a, ["status"]).stdout, "leased here, held by hand"); });
  test("  tracker leases says so, and how it ends", () => { has(tr(a, ["leases"]).stdout, "held by hand since 0 min ago by foreman1 (never stale: `just store give f1` on a gives it back)"); });
  test("hold again: held already, nothing changed", () => { r = store(a, ["hold", "f1"], FOREMAN); assert.equal(r.code, 0, r.stderr); has(r.stdout, "held by hand on a already (by foreman1"); });
  test("another machine can't hold it (exit 1), nor take its lease", () => {
    r = store(b, ["hold", "f1"]);
    assert.equal(r.code, 1); has(r.stderr, "f1 not held: Fighter f1 is leased by a, held by hand by foreman1");
    assert.notEqual(tr(b, ["lease", "take", "f1"]).code, 0);
  });
  test("a bare release doesn't end it: give does", () => {
    r = tr(a, ["lease", "release", "f1"]);
    assert.notEqual(r.code, 0); has(r.stderr, "held by hand (by foreman1): `just store give f1` copies its data back");
    assert.equal(tr(a, ["lease", "release", "--all"]).code, 0);
    has(leases(), "f1=a");
  });
  test("nor does the loop's look for idle leases", () => { hasnt(tr(a, ["lease", "idle"]).stdout, "f1"); has(tr(a, ["lease", "held"]).stdout, "f1"); });
});

// Done when, 1: hold, write outputs with no other marks, the time a lease goes stale passes, a
// lane's take: the outputs reach the store and stay here, nothing set aside or deleted.
describe("held, written by hand, past the time a lease goes stale, then a lane's take", () => {
  let hand = copyOf(a, "f1");
  test("an hour on, the held lease isn't stale", () => {
    byHand(a, "f1"); hand = copyOf(a, "f1");
    f.anHourLater();
    assert.equal(lease("f1")?.stale, false);
    has(tr(a, ["lease", "holder", "f1", "--fresh"]).stdout, "a");
  });
  test("  so another machine still can't take the group over", () => {
    add("f1/u1", "--reads", "none");
    const n = tr(b, ["next", "--json"], { FACTORY_LEASES: "1" });
    hasnt(n.stdout, '"id":"f1/u1"'); has(n.stdout + n.stderr, "leased by a");
    assert.notEqual(tr(b, ["lease", "take", "f1"]).code, 0);
  });
  let r = { code: 0, stdout: "", stderr: "" };
  test("a lane here takes the group for a unit, as the loop does under a lease held here", () => {
    r = store(a, ["take", "f1", "--unit", "f1/u1", "--mark", "f1/u1", pid]);
    assert.equal(r.code, 0, r.stderr);
    has(r.stderr, "f1: copied back after by hand (foreman1)");
  });
  test("  the outputs reached the store", () => { assert.deepEqual(storeCopy("f1"), hand); });
  test("  and stayed here, each as it was", () => { assert.deepEqual(copyOf(a, "f1"), hand); });
  test("  nothing set aside, and the copy is current", () => { assert.deepEqual(asides(a, "f1"), []); assert.ok(!unsent(a, "f1")); assert.match(store(a, ["status"]).stdout, /^f1\t.*\tcurrent/m); });
  test("  the store's stamp says it was the hold's", () => { assert.deepEqual([stampOf("f1").unit, stampOf("f1").host], ["by hand (foreman1)", "a"]); });
  test("  and the lease is still held by hand", () => { assert.equal(lease("f1")?.hold?.by, "foreman1"); });
  test("  the lane's session ends; giving its unit back leaves the held lease", () => {
    assert.equal(store(a, ["clean", "f1"]).code, 0);
    a.setup(["claim", "f1/u1"], { FACTORY_LEASES: "1" });
    a.setup(["unclaim", "f1/u1", "--release-lease"]);
    has(leases(), "f1=a");
  });
  test("  given back", () => { assert.equal(store(a, ["give", "f1"], FOREMAN).code, 0); hasnt(leases(), "f1="); });
});

// A hold's lease lost anyway (another machine forced it, its machine taken for gone): the next
// lease here is new, and its take copies the work back before anything comes down.
describe("a held lease forced away, then a lane here takes the group with a new lease", () => {
  let hand = copyOf(a, "f2");
  test("hold, write by hand", () => { assert.equal(store(a, ["hold", "f2"], FOREMAN).code, 0); byHand(a, "f2"); hand = copyOf(a, "f2"); });
  test("another machine forces the lease away", () => { assert.equal(tr(b, ["lease", "release", "f2", "--force", "--why", "a is gone"]).code, 0); hasnt(leases(), "f2="); });
  let r = { code: 0, stdout: "", stderr: "" };
  test("a lane here leases it and takes it new: the work goes to the store first", () => {
    assert.equal(tr(a, ["lease", "take", "f2"]).code, 0);
    r = store(a, ["take", "f2", "--new"]);
    assert.equal(r.code, 0, r.stderr);
    has(r.stderr, "f2: copied back after by hand (foreman1)");
    assert.deepEqual([storeCopy("f2"), copyOf(a, "f2"), asides(a, "f2")], [hand, hand, []]);
  });
  test("give refuses a lease that isn't held by hand: it's the lanes' (exit 1)", () => {
    r = store(a, ["give", "f2"]);
    assert.equal(r.code, 1); has(r.stderr, "its lease here isn't held by hand: it's the lanes'");
    has(leases(), "f2=a");
    assert.equal(tr(a, ["lease", "release", "f2"]).code, 0);
  });
});

// Done when, 2: hold, write, give: the store's stamp names the giver and the files match.
describe("store give: the copy back, stamped as the hold's, and the lease let go", () => {
  let r = { code: 0, stdout: "", stderr: "" };
  test("hold, write by hand, give", () => {
    assert.equal(store(a, ["hold", "f3"], FOREMAN).code, 0);
    byHand(a, "f3");
    r = store(a, ["give", "f3"], FOREMAN);
    assert.equal(r.code, 0, r.stderr);
    has(r.stdout, "f3: on the store and given back");
  });
  test("  the store's stamp names the session that held it, and its machine", () => { assert.deepEqual([stampOf("f3").unit, stampOf("f3").host], ["by hand (foreman1)", "a"]); });
  test("  the store's files are the copy here", () => { assert.deepEqual(storeCopy("f3"), copyOf(a, "f3")); has(readOr(st("groups/f3/out/model.bin")), "made by hand"); });
  test("  the lease is gone, and nothing is owed", () => { hasnt(leases(), "f3="); assert.ok(!unsent(a, "f3")); });
  test("  and the copy here is current", () => { assert.match(store(a, ["status"]).stdout, /^f3\t.*\tcurrent/m); assert.equal(store(a, ["safe", "f3"]).code, 0); });
  test("give with no lease here: refused (exit 1)", () => {
    r = store(a, ["give", "f3"]);
    assert.equal(r.code, 1); has(r.stderr, "a doesn't hold its lease");
  });
});

describe("store give refuses, and the hold stands", () => {
  let r = { code: 0, stdout: "", stderr: "" };
  test("over a store that moved on: nothing copied, and it says what to do", () => {
    assert.equal(store(a, ["hold", "f4"], FOREMAN).code, 0);
    byHand(a, "f4");
    const was = readOr(st("stamps/f4.json"));
    fs.writeFileSync(st("stamps/f4.json"), JSON.stringify({ unit: "f4/x", commit: "y", host: "b", at: "2026-02-01T00:00:00Z", bytes: 1 }) + "\n");
    r = store(a, ["give", "f4"]);
    fs.writeFileSync(st("stamps/f4.json"), was);
    assert.equal(r.code, 1);
    has(r.stderr, "the store's copy has moved on since the copy here was its (f4/x from b)");
    has(r.stderr, "`just store take f4 --new --keep` brings the store's copy down under the work here");
    assert.equal(readOr(st("groups/f4/out/model.bin")), "");
    assert.equal(lease("f4")?.hold?.by, "foreman1");
  });
  test("with a session working on the copy", () => {
    assert.equal(store(a, ["dirty", "f4", "f4/u", pid]).code, 0);
    r = store(a, ["give", "f4"]);
    fs.rmSync(a.at("work/.store/groups/f4.dirty.a-lane1"));
    assert.equal(r.code, 1); has(r.stderr, "a session or CI run in a-lane1 is working on f4's copy here");
    assert.equal(lease("f4")?.hold?.by, "foreman1");
  });
});

// Done when, 3: fleet on names a group still held by hand with an unsent copy.
describe("fleet on names a group still held by hand", () => {
  let r = { code: 0, stdout: "" };
  test("lanes held off for a sweep, f4 still held; fleet on", () => {
    a.setup(["lanes", "off", "--for", "a sweep"]);
    r = a.run("factory/fleet.sh", ["on"]);
    assert.equal(r.code, 0, r.stdout);
  });
  test("  it warns, naming the group, its holder, and that the copy isn't on the store", () => {
    has(r.stdout, "warning: a group's data is still held by hand:");
    has(r.stdout, "f4's data is still held by hand on a (by foreman1, since ");
    has(r.stdout, "and its copy here isn't on the store yet: `just store give f4` copies it back and lets the lease go");
  });
  test("  seen from another machine, it says where to give it back", () => {
    b.setup(["lanes", "off", "--for", "a sweep"]);
    r = b.run("factory/fleet.sh", ["on"]);
    has(r.stdout, "`just store give f4` on a copies it back");
    hasnt(r.stdout, "isn't on the store yet");
  });
  test("given back, fleet on says nothing of it", () => {
    assert.equal(store(a, ["give", "f4"], FOREMAN).code, 0);
    a.setup(["lanes", "off", "--for", "a sweep"]);
    r = a.run("factory/fleet.sh", ["on"]);
    hasnt(r.stdout, "held by hand");
  });
});

describe("store hold refuses", () => {
  let r = { code: 0, stdout: "", stderr: "" };
  test("over work the store never saw: the lease held, nothing copied down (exit 3)", () => {
    write(a.at("work/out/f5/model.bin"), "work nobody marked\n");
    r = store(a, ["hold", "f5"], FOREMAN);
    assert.equal(r.code, 3, r.stderr);
    has(r.stderr, "`just store take f5 --new --keep` keeps that work");
    assert.equal(readOr(a.at("work/out/f5/model.bin")), "work nobody marked\n");
    assert.equal(lease("f5")?.hold?.by, "foreman1");
  });
  test("  held again with nothing settled: refused again, not \"held already\"", () => {
    r = store(a, ["hold", "f5"], FOREMAN);
    assert.equal(r.code, 3, r.stdout + r.stderr); hasnt(r.stdout, "already");
    assert.equal(readOr(a.at("work/out/f5/model.bin")), "work nobody marked\n");
  });
  test("  once someone says which copy counts, hold again holds it", () => {
    assert.equal(store(a, ["take", "f5", "--new", "--keep"]).code, 0);
    r = store(a, ["hold", "f5"], FOREMAN);
    assert.equal(r.code, 0, r.stderr);
    assert.equal(store(a, ["give", "f5"], FOREMAN).code, 0);
    has(readOr(st("groups/f5/out/model.bin")), "work nobody marked");
  });
  test("a group another machine leases: nothing changed (exit 1)", () => {
    assert.equal(tr(b, ["lease", "take", "f5"]).code, 0);
    r = store(a, ["hold", "f5"]);
    assert.equal(r.code, 1); has(r.stderr, "f5 not held: Fighter f5 is leased by b");
    assert.equal(lease("f5")?.hold, undefined);
  });
});

// A hold whose run wrote nothing leaves the store's copy and stamp alone; one still held as the
// last lane here stops is copied back, and stays held.
describe("give with nothing written, and the lanes' leave under a hold", () => {
  let r = { code: 0, stdout: "", stderr: "" };
  test("hold and give with nothing written: the store's stamp is as it was", () => {
    f.group("f6"); onStore("f6");
    const was = readOr(st("stamps/f6.json"));
    assert.equal(store(a, ["hold", "f6"], FOREMAN).code, 0);
    r = store(a, ["give", "f6"], FOREMAN);
    assert.equal(r.code, 0, r.stderr);
    has(r.stderr, "nothing written since the copy here was the store's; nothing copied back");
    assert.equal(readOr(st("stamps/f6.json")), was);
    hasnt(leases(), "f6=");
  });
  test("held and written, the last lane here stops (leave): copied back, still held", () => {
    assert.equal(store(a, ["hold", "f6"], FOREMAN).code, 0);
    byHand(a, "f6");
    r = store(a, ["leave"]);
    assert.equal(r.code, 0, r.stderr);
    has(r.stderr, "f6: held by hand; its lease stays until `just store give f6`");
    assert.deepEqual(storeCopy("f6"), copyOf(a, "f6"));
    assert.equal(lease("f6")?.hold?.by, "foreman1");
  });
  test("  then given back", () => { assert.equal(store(a, ["give", "f6"], FOREMAN).code, 0); hasnt(leases(), "f6="); });
});

f.notBroken();
