// Work here the store never saw: a copy down refuses to replace it. The incident it comes from: a
// lease taken by hand, outputs written with no store command and so no marks, the lease left to go
// stale, then a lane's take. The refusal is told once, and the loop gives the unit back; a copy
// that owes a copy back, and a store stamp with no time, are refused the same way. By hand, take
// --replace copies down anyway and keeps all of what it replaces (store.rebuilt files too), and
// aside put-back puts that set back exactly, to reach the store with the next copy back.
// Run: node --test test/store/
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { has, hasnt, chomp, readOr } from "../lib/index.ts";
import { EVENTS_SUMMARY } from "../../runtime/src/fleet-help.ts";
import { storeFactory } from "./factory.ts";

const f = storeFactory(["a", "b"]);
const { add, store, state, leases, st, asides, write, touch } = f;
const [a, b] = f.lanes;
type Lane = typeof a;
const pid = String(process.pid);
// Every file under a folder: its path from there, with its bytes and its time.
const snap = (dir: string) => new Map(fs.existsSync(dir) ? fs.readdirSync(dir, { recursive: true, withFileTypes: true }).filter((e) => e.isFile()).map((e) => {
  const p = path.join(e.parentPath, e.name);
  return [path.relative(dir, p), `${crypto.createHash("sha1").update(fs.readFileSync(p)).digest("hex")} ${fs.statSync(p).mtimeMs}`] as const;
}).sort() : []);
// A group's whole copy in a lane: both its data paths.
const copyOf = (l: Lane, g: string) => ({ out: snap(l.at(`work/out/${g}`)), mod: snap(l.at(`mods/m-${g}`)) });
const marksOf = (l: Lane, g: string) => fs.readdirSync(l.at("work/.store/groups")).filter((n) => n.startsWith(`${g}.`)).sort();
const count = (text: string, kind: string) => text.split("\n").filter((l) => l.split("\t")[3] === kind).length;

a.setup(["project", "set", "store.rebuilt", JSON.stringify(["out/*.gen"])]);
// The store's copy of f3, six months old: out/pad.bin and a mod folder, stamped by another machine.
f.onStore("f3");
write(st("groups/f3/mod/mod.txt"), "the store's mod\n");
const WORK = Date.parse("2026-06-01T12:00:00"), LAST = Date.parse("2026-06-02T08:30:00");

// By hand: the lease, then outputs straight into work/, with no store command. Nothing marks the
// copy as worked on, and the lease goes stale.
a.setup(["lease", "take", "f3"]);
for (const [p, text, t] of [
  ["work/out/f3/pad.bin", "the build made by hand\n", WORK], ["work/out/f3/model.bin", "a model\n", WORK],
  ["work/out/f3/sub/stage one.ok", "built\n", LAST], ["work/out/f3/names.gen", "a step rebuilds this\n", WORK],
  ["mods/m-f3/mod.txt", "the mod made by hand\n", WORK],
] as const) { write(a.at(p), text); touch(a.at(p), t); }
const byHand = copyOf(a, "f3");
f.anHourLater();
add("f3/u1", "--reads", "none"); a.setup(["edit", "f3/u1", "--priority", "100"]);

describe("a lease taken by hand, outputs written with no marks, the lease left stale, then a lane's take", () => {
  let r = { code: 0, stdout: "", stderr: "" };
  // As the loop runs it for a unit claimed with a new lease.
  test("the take is refused, with the code the loop gives the unit back on", () => {
    r = store(a, ["take", "f3", "--unit", "f3/u1", "--mark", "f3/u1", pid, "--new"]);
    assert.equal(r.code, 2, r.stderr);
  });
  test("  the outputs are still in work/, each as it was", () => { assert.deepEqual(copyOf(a, "f3"), byHand); });
  test("  nothing is set aside, and nothing marks a session on the copy", () => { assert.deepEqual([asides(a, "f3"), marksOf(a, "f3")], [[], ["f3.refused"]]); });
  test("  the log says what it found", () => { has(r.stderr, "f3: the copy here holds 4 files the store never saw"); has(r.stderr, "nothing copied down over them"); });
  test("  an event names the group, the file count and the newest file's time", () => {
    has(a.events(), "\tstore-unseen\tf3's copy on a holds 4 files the store never saw");
    has(a.events(), "the newest, out/sub/stage one.ok, is from 2026-06-02 08:30)");
  });
  test("  and the ways out, on that machine", () => { has(a.events(), "`just store take f3 --new --replace`"); has(a.events(), "`just store aside put-back <set>`"); });
  test("  which wakes the overseer", () => { assert.ok(!EVENTS_SUMMARY.includes("store-unseen")); });
  test("the loop gives the unit back at each try", () => {
    a.loop(["--max", "1", "--hours", "0.004"]);
    has(a.events(), "store-down\tcouldn't copy f3's data down to a for Unit u1 of f3 (f3/u1)");
    assert.equal(state("f3/u1"), "ready");
  });
  test("  with the outputs still as they were", () => { assert.deepEqual(copyOf(a, "f3"), byHand); });
  test("  and the refusal told once, for as long as what it found is the same", () => { assert.equal(count(a.events(), "store-unseen"), 1); });
  test("  a file changed since is told again", () => {
    touch(a.at("work/out/f3/model.bin"), LAST + 60e3);
    assert.equal(store(a, ["take", "f3", "--unit", "f3/u1", "--new"]).code, 2);
    assert.equal(count(a.events(), "store-unseen"), 2);
    touch(a.at("work/out/f3/model.bin"), WORK);
  });
});

// Someone says the store's copy may come down: all of what it replaces or deletes is kept, the
// files a pipeline step rebuilds too, so the set is the whole of the work.
let set = "";
describe("take --replace: the store's copy comes down, and all of what it replaced is kept", () => {
  test("the copy down goes ahead", () => {
    const r = store(a, ["take", "f3", "--new", "--replace"]);
    set = path.basename(asides(a, "f3")[0] ?? "");
    assert.equal(r.code, 0, r.stderr); has(r.stderr, "copying down over 4 files the store never saw, as asked (--replace)");
  });
  test("  the copy here is the store's", () => {
    assert.ok(fs.readFileSync(a.at("work/out/f3/pad.bin")).equals(fs.readFileSync(st("groups/f3/out/pad.bin"))));
    assert.equal(`${readOr(a.at("mods/m-f3/mod.txt"))}${fs.existsSync(a.at("work/out/f3/model.bin"))}`, "the store's mod\nfalse");
  });
  test("  one set, of the kind nothing accounts for", () => { assert.equal(`${asides(a, "f3").length} ${chomp(readOr(a.at(`work/.store/aside/${set}/.kind`)))}`, "1 check"); });
  test("  holding every file as it was, the one a pipeline step rebuilds too", () => {
    assert.deepEqual({ out: snap(a.at(`work/.store/aside/${set}/out`)), mod: snap(a.at(`work/.store/aside/${set}/mod`)) }, byHand);
  });
  test("  its event says how to put it back", () => {
    has(a.events(), "store-aside\tf3's copy on a wasn't all on the store (it held work the store never saw, and was copied down over as asked); the copy down replaced or deleted 5 files");
    has(a.events(), `\`just store aside put-back ${set}\` there puts it back over the copy`);
  });
  test("  the rule leaves it", () => { store(a, ["aside", "sort"]); assert.ok(fs.existsSync(a.at(`work/.store/aside/${set}`))); });
});

describe("aside put-back: a set nothing accounts for goes back over the group's copy", () => {
  test("put back", () => {
    a.setup(["lease", "take", "f3"]);   // the lane that gave the unit back has stopped, and its lease went with it
    const r = store(a, ["aside", "put-back", set]);
    assert.equal(r.code, 0, r.stderr); has(r.stderr, `${set}: put back over f3's copy here (5 files`);
  });
  test("  the copy is exactly what was set aside: the same files, bytes and times", () => { assert.deepEqual(copyOf(a, "f3"), byHand); });
  test("  the set is gone", () => { assert.deepEqual(asides(a, "f3"), []); });
  test("  and the copy owes the store a copy back, so nothing replaces it or releases its lease", () => {
    assert.ok(fs.existsSync(a.at("work/.store/groups/f3.unsent")));
    has(store(a, ["status"]).stdout, "worked on since its last copy back, leased here");
  });
  test("  which the next look sends: the work is on the store", () => {
    assert.equal(store(a, ["release-idle"]).code, 0);
    assert.equal(`${readOr(st("groups/f3/out/model.bin"))}${readOr(st("groups/f3/out/names.gen"))}${readOr(st("groups/f3/mod/mod.txt"))}`, "a model\na step rebuilds this\nthe mod made by hand\n");
    assert.equal(f.stamp("f3"), `the put-back of ${set}`);
  });
  test("  after which a take trusts the copy here", () => {
    const t = store(a, ["take", "f3", "--unit", "f3/u1", "--new"]);
    assert.equal(t.code, 0, t.stderr);
    assert.deepEqual(copyOf(a, "f3"), byHand);
  });
});

// What put-back refuses, with nothing changed: a set of another kind, a machine without the
// group's lease, and a copy here that isn't the store's current one.
describe("aside put-back refuses where the set couldn't reach the store", () => {
  const mk = (name: string, kind: string) => { write(b.at(`work/.store/aside/${name}/out/w.txt`), "work\n"); write(b.at(`work/.store/aside/${name}/.kind`), `${kind}\n`); };
  const check = "f5-20200101-000000", unm = "f5-20200102-000000";
  const kept = (name: string) => readOr(b.at(`work/.store/aside/${name}/out/w.txt`)) === "work\n" && !fs.existsSync(b.at("work/out/f5/w.txt"));
  test("a unit's own unfinished outputs (kind unmerged): they go back when it's claimed again", () => {
    f.onStore("f5");
    mk(check, "check"); mk(unm, "unmerged"); write(b.at(`work/.store/aside/${unm}/.units`), "f5/x\n");
    const r = store(b, ["aside", "put-back", unm]);
    assert.equal(r.code, 1); has(r.stderr, "the unfinished outputs of f5/x"); assert.ok(kept(unm));
  });
  test("a machine that doesn't hold the group's lease", () => {
    const r = store(b, ["aside", "put-back", check]);
    assert.equal(r.code, 1); has(r.stderr, "b doesn't hold f5's lease"); has(r.stderr, "`just tracker lease take f5` first"); assert.ok(kept(check));
  });
  test("a copy here that isn't the store's current one", () => {
    b.setup(["lease", "take", "f5"]);
    const r = store(b, ["aside", "put-back", check]);
    assert.equal(r.code, 1); has(r.stderr, "the copy here isn't the store's current one"); has(r.stderr, "`just store take f5 --new` first"); assert.ok(kept(check));
  });
  test("once it is, the set goes back", () => {
    assert.equal(store(b, ["take", "f5", "--new"]).code, 0);
    assert.equal(store(b, ["aside", "put-back", check]).code, 0);
    assert.equal(readOr(b.at("work/out/f5/w.txt")), "work\n");
  });
  test("anything but a set's name is refused", () => { assert.equal(store(b, ["aside", "put-back", "../groups"]).code, 2); });
});

// A copy that owes the store a copy back, after the store moved on (this machine's lease lapsed and
// another's work landed): set aside by the copy down as before when its files are older than the
// store's copy, refused when they're newer.
describe("a copy that owes a copy back to a store that moved on", () => {
  test("with a file newer than the store's copy, the copy down is refused", () => {
    write(b.at("work/out/f4/pad.bin"), crypto.randomBytes(1000));
    b.setup(["lease", "take", "f4"]);
    assert.equal(store(b, ["up", "f4", "seed", "x"]).code, 0);
    write(b.at("work/out/f4/late.txt"), "written after the other machine's copy back\n");
    write(b.at("work/.store/groups/f4.unsent"), "");
    write(st("stamps/f4.json"), '{"unit":"f4/z","commit":"x","host":"c","at":"2026-01-02T00:00:00Z","bytes":10}\n');
    const r = store(b, ["take", "f4", "--new"]);
    assert.equal(r.code, 2, r.stderr); has(b.events(), "store-unseen\tf4's copy on b holds 1 file the store never saw");
  });
  test("  the file and the copy back owed stay", () => { assert.equal(`${readOr(b.at("work/out/f4/late.txt")).length > 0} ${fs.existsSync(b.at("work/.store/groups/f4.unsent"))} ${asides(b, "f4").length}`, "true true 0"); });
  test("with the store's copy the newer one, it's set aside as before", () => {
    write(st("stamps/f4.json"), '{"unit":"f4/z","commit":"x","host":"c","at":"2031-01-01T00:00:00Z","bytes":10}\n');
    assert.equal(store(b, ["take", "f4", "--new"]).code, 0);
    has(asides(b, "f4").map((x) => readOr(path.join(x, "out/late.txt"))).join(""), "written after");
  });
});

// A copy back cut short on another machine leaves a stamp with no time: no file here can be shown
// older than the store's copy, so each one changed here counts.
describe("a store stamp with no time (another machine's copy back cut short)", () => {
  test("a copy down over files changed here is refused, however old they are", () => {
    f.onStore("f1");
    write(st("stamps/f1.json"), '{"copying":"f1/q","host":"c"}\n');
    write(b.at("work/out/f1/old.txt"), "old work\n"); touch(b.at("work/out/f1/old.txt"), Date.parse("2001-01-01T00:00:00"));
    const r = store(b, ["take", "f1", "--new"]);
    assert.equal(r.code, 2, r.stderr); has(b.events(), "f1's copy on b holds 1 file the store never saw"); has(b.events(), "its stamp without a time");
  });
  test("  and nothing says the torn copy was copied down", () => { hasnt(b.events(), "store-torn"); assert.equal(readOr(b.at("work/out/f1/old.txt")), "old work\n"); });
});

test("the leases are as the tests left them", () => { has(leases(), "f3=a"); });
f.notBroken();
