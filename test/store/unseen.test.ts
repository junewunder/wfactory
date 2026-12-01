// Work here the store never saw: a copy down refuses to replace it. The incident it comes from: a
// lease taken by hand, outputs written with no store command and so no marks, the lease left to go
// stale, then a lane's take. The refusal is told once, and the loop gives the unit back. Someone
// then says which copy counts: take --keep puts the store's copy under the work and sends the work
// on with the next copy back; take --replace lets the store's copy replace it and keeps all of it
// (store.rebuilt files too) in a set that aside put-back puts back exactly. A path the store
// doesn't hold is never refused over; a copy that owes a copy back, and a store stamp with no
// time, are. Run: node --test test/store/
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { has, hasnt, chomp, readOr } from "../lib/index.ts";
import { EVENTS_PROBLEM, EVENTS_SUMMARY } from "../../runtime/src/fleet-help.ts";
import { storeFactory } from "./factory.ts";

const f = storeFactory(["a", "b", "c"]);
const { add, store, state, leases, st, asides, write, touch, group, tr } = f;
const [a, b, c] = f.lanes;
type Lane = typeof a;
const pid = String(process.pid);
// Every file under a folder: its path from there, with its bytes and its time.
const snap = (dir: string) => new Map(fs.existsSync(dir) ? fs.readdirSync(dir, { recursive: true, withFileTypes: true }).filter((e) => e.isFile()).map((e) => {
  const p = path.join(e.parentPath, e.name);
  return [path.relative(dir, p), `${crypto.createHash("sha1").update(fs.readFileSync(p)).digest("hex")} ${fs.statSync(p).mtimeMs}`] as const;
}).sort() : []);
// A group's whole copy in a lane: both its data paths.
type Copy = { out: Map<string, string>; mod: Map<string, string> };
const copyOf = (l: Lane, g: string): Copy => ({ out: snap(l.at(`work/out/${g}`)), mod: snap(l.at(`mods/m-${g}`)) });
const marksOf = (l: Lane, g: string) => fs.readdirSync(l.at("work/.store/groups")).filter((n) => n.startsWith(`${g}.`)).sort();
const count = (text: string, kind: string) => text.split("\n").filter((l) => l.split("\t")[3] === kind).length;
const WORK = Date.parse("2026-06-01T12:00:00"), LAST = Date.parse("2026-06-02T08:30:00"), OLD = Date.parse("2001-01-01T00:00:00");

a.setup(["project", "set", "store.rebuilt", JSON.stringify(["out/*.gen"])]);
// The store's copy of a group, months old: out/pad.bin, a file only the store has, and a mod folder.
const onStore = (g: string) => {
  f.onStore(g);
  write(st(`groups/${g}/mod/mod.txt`), "the store's mod\n");
  write(st(`groups/${g}/out/only-store.bin`), "made on another machine\n"); touch(st(`groups/${g}/out/only-store.bin`), OLD);
};
// Work by hand in a lane's checkout: outputs straight into work/, with no store command, so
// nothing marks the copy as worked on. What the copy holds then.
const byHand = (l: Lane, g: string) => {
  for (const [p, text, t] of [
    [`work/out/${g}/pad.bin`, "the build made by hand\n", WORK], [`work/out/${g}/model.bin`, "a model\n", WORK],
    [`work/out/${g}/sub/stage one.ok`, "built\n", LAST], [`work/out/${g}/names.gen`, "a step rebuilds this\n", WORK],
    [`mods/m-${g}/mod.txt`, "the mod made by hand\n", WORK],
  ] as const) { write(l.at(p), text); touch(l.at(p), t); }
  return copyOf(l, g);
};
// That work on top of the store's copy: the same, and the file only the store has.
const onTop = (hand: Copy, g: string): Copy => ({ mod: hand.mod, out: new Map([...hand.out, ["only-store.bin", snap(st(`groups/${g}/out`)).get("only-store.bin") ?? ""] as const].sort()) });

// The incident. By hand: the lease, then the outputs; the lease goes stale; a lane claims a unit.
onStore("f3");
a.setup(["lease", "take", "f3"]);
const hand = byHand(a, "f3");
f.anHourLater();
add("f3/u1", "--reads", "none"); a.setup(["edit", "f3/u1", "--priority", "100"]);

describe("a lease taken by hand, outputs written with no marks, the lease left stale, then a lane's take", () => {
  let out = "";
  // A lane claims the unit (taking the stale lease over) and asks for its data.
  test("the lane's copy down is refused: the loop gives the unit back, and the group's lease stays on this machine", () => {
    out = a.loop(["--max", "1", "--hours", "0.004"]);
    has(out, "f3's data here holds work the store never saw; gave Unit u1 of f3 (f3/u1) back");
    assert.equal(state("f3/u1"), "ready");
    has(leases(), "f3=a");
  });
  test("  with no word of a store it couldn't reach: the store's own event told it", () => { hasnt(a.events(), "store-down"); });
  test("  the lane is offered no unit of the group while the refusal stands: one give-back, not one each look", () => {
    assert.equal(out.split("gave Unit u1 of f3").length - 1, 1);
    const n = tr(a, ["next", "--json"], { FACTORY_LEASES: "1" });
    hasnt(n.stdout, '"id":"f3/u1"'); has(n.stdout + n.stderr, "holds work the store never saw: none starts until someone says which copy counts");
  });
  test("  nor is another machine's lane, which would start from the store's older copy", () => {
    const n = tr(b, ["next", "--json"], { FACTORY_LEASES: "1" });
    hasnt(n.stdout, '"id":"f3/u1"'); has(n.stdout + n.stderr, "leased by a");
  });
  let r = { code: 0, stdout: "", stderr: "" };
  // The take as the loop runs it for a claimed unit, by itself, for its code and what it says.
  test("the take is refused, with a code of its own", () => {
    r = store(a, ["take", "f3", "--unit", "f3/u1", "--mark", "f3/u1", pid, "--new"]);
    assert.equal(r.code, 3, r.stderr);
  });
  test("  the outputs are still in work/, each as it was", () => { assert.deepEqual(copyOf(a, "f3"), hand); });
  test("  nothing is set aside, and nothing marks a session on the copy", () => { assert.deepEqual([asides(a, "f3"), marksOf(a, "f3")], [[], ["f3.refused"]]); });
  test("  the log says what it found", () => { has(r.stderr, "f3: the copy here holds 4 files the store never saw"); has(r.stderr, "nothing copied down over them"); });
  test("  an event names the group, the file count and the newest file's time", () => {
    has(a.events(), "\tstore-unseen\tf3's copy on a holds 4 files the store never saw");
    has(a.events(), "the newest, out/sub/stage one.ok, is from 2026-06-02 08:30)");
  });
  test("  and the two ways out, on that machine", () => { has(a.events(), "`just store take f3 --new --keep` keeps that work"); has(a.events(), "`just store take f3 --new --replace` lets the store's copy replace it"); });
  test("  which wakes the overseer, and is listed with what went wrong", () => { assert.ok(!EVENTS_SUMMARY.includes("store-unseen")); assert.ok(EVENTS_PROBLEM.includes("store-unseen")); });
  test("  a CI run's take is refused the same way, and marks nothing", () => {
    assert.equal(store(a, ["take", "f3", "--mark", "ci", pid, "--new"]).code, 3);
    assert.deepEqual([copyOf(a, "f3"), marksOf(a, "f3")], [hand, ["f3.refused"]]);
  });
  test("  with the outputs still as they were", () => { assert.deepEqual(copyOf(a, "f3"), hand); });
  test("  and the refusal told once, for as long as what it found is the same", () => { assert.equal(count(a.events(), "store-unseen"), 1); });
  test("  a file changed since is told again", () => {
    touch(a.at("work/out/f3/model.bin"), LAST + 60e3);
    assert.equal(store(a, ["take", "f3", "--unit", "f3/u1", "--new"]).code, 3);
    assert.equal(count(a.events(), "store-unseen"), 2);
    touch(a.at("work/out/f3/model.bin"), WORK);
  });
});

// Someone says the work here counts: one command, so no lane can take the group in between. The
// store's copy comes down under it, and the work goes to the store with the next copy back.
describe("take --keep: the store's copy comes down under the work, which then goes to the store", () => {
  test("not while a session here is working on the copy", () => {
    assert.equal(store(a, ["dirty", "f3", "f3/u1", pid]).code, 0);
    const r = store(a, ["take", "f3", "--new", "--keep"]);
    fs.rmSync(a.at("work/.store/groups/f3.dirty.a-lane1"));
    assert.equal(r.code, 2); has(r.stderr, "a session or CI run in a-lane1 is working on f3's copy here");
    assert.deepEqual(copyOf(a, "f3"), hand);
  });
  test("the copy down goes ahead", () => {
    const r = store(a, ["take", "f3", "--new", "--keep"]);
    assert.equal(r.code, 0, r.stderr);
    has(r.stderr, "copying down over 4 files the store never saw, as asked (--keep)");
    has(r.stderr, "put back over the copy here (5 files");
  });
  test("  the copy is the work, each file as it was, with the file only the store had", () => { assert.deepEqual(copyOf(a, "f3"), onTop(hand, "f3")); });
  test("  nothing is left aside, and no event says anything was", () => { assert.deepEqual(asides(a, "f3"), []); assert.equal(count(a.events(), "store-aside"), 0); });
  test("  this machine still holds the group's lease", () => { has(leases(), "f3=a"); });
  test("  and the copy owes the store a copy back, so nothing replaces it or releases the lease", () => {
    assert.ok(fs.existsSync(a.at("work/.store/groups/f3.unsent")));
    has(store(a, ["status"]).stdout, "worked on since its last copy back, leased here");
  });
  test("  which the next look sends: the work is on the store", () => {
    assert.equal(store(a, ["release-idle"]).code, 0);
    assert.equal(`${readOr(st("groups/f3/out/model.bin"))}${readOr(st("groups/f3/out/names.gen"))}${readOr(st("groups/f3/mod/mod.txt"))}${readOr(st("groups/f3/out/only-store.bin"))}`, "a model\na step rebuilds this\nthe mod made by hand\nmade on another machine\n");
    assert.equal(f.stamp("f3"), "work kept by hand");
  });
  test("  after which a take trusts the copy here", () => {
    const t = store(a, ["take", "f3", "--unit", "f3/u1", "--new"]);
    assert.equal(t.code, 0, t.stderr);
    assert.deepEqual(copyOf(a, "f3"), onTop(hand, "f3"));
  });
  test("  and once this machine's lanes have stopped and let the lease go, another machine is offered the unit", () => {
    assert.equal(store(a, ["leave"]).code, 0);
    hasnt(leases(), "f3=");
    has(tr(b, ["next", "--json"], { FACTORY_LEASES: "1" }).stdout, '"id":"f3/u1"');
  });
});

// The work kept is what changed here. A file still as the copy was stamped is the store's own
// older copy: another machine's newer one takes its place, and isn't put back over.
describe("take --keep over a copy the store has moved on from", () => {
  // A copy stamped from the store; then another machine rebuilds pad.bin and names.gen (which a
  // pipeline step rebuilds) and copies back; then a file is written here by hand. mark: the copy
  // here owes a copy back as well.
  const movedOn = (g: string, mark: boolean) => {
    group(g); f.onStore(g);
    write(st(`groups/${g}/out/names.gen`), "names, first build\n"); touch(st(`groups/${g}/out/names.gen`), OLD);
    assert.equal(store(c, ["take", g, "--new"]).code, 0);
    for (const [p, text] of [["pad.bin", "rebuilt on another machine\n"], ["names.gen", "names, rebuilt on another machine\n"]]) { write(st(`groups/${g}/out/${p}`), text); touch(st(`groups/${g}/out/${p}`), Date.parse("2026-03-01T00:00:00Z")); }
    write(st(`stamps/${g}.json`), `{"unit":"${g}/other","commit":"y","host":"d","at":"2026-03-02T00:00:00Z","bytes":27}\n`);
    write(c.at(`work/out/${g}/hand.txt`), "written by hand since\n");
    if (mark) write(c.at(`work/.store/groups/${g}.unsent`), "");
    assert.equal(store(c, ["take", g, "--new"]).code, 3);
    const r = store(c, ["take", g, "--new", "--keep"]);
    assert.equal(r.code, 0, r.stderr);
  };
  const files = (dir: string) => ["pad.bin", "names.gen", "hand.txt"].map((p) => readOr(path.join(dir, p))).join("");
  const WANT = "rebuilt on another machine\nnames, rebuilt on another machine\nwritten by hand since\n";
  test("the file changed here is kept, and the files another machine rebuilt since are the store's", () => {
    movedOn("f9", false);
    assert.equal(`${files(c.at("work/out/f9"))}${asides(c, "f9").length}`, `${WANT}0`);
  });
  test("  and so on the store, after the copy back", () => {
    assert.equal(store(c, ["release-idle"]).code, 0);
    assert.equal(files(st("groups/f9/out")), WANT);
  });
  test("the same when the copy here owed a copy back", () => {
    movedOn("f10", true);
    assert.equal(`${files(c.at("work/out/f10"))}${asides(c, "f10").length}`, `${WANT}0`);
    assert.equal(store(c, ["release-idle"]).code, 0);
    assert.equal(files(st("groups/f10/out")), WANT);
  });
});

// The say-so covers whatever the copy holds: work with old times, which no copy down is refused
// over (unworked, each file older than the store's, it would be deleted as older copies), is kept too.
describe("take --keep over work with old times", () => {
  test("keeps it, though nothing in it counts as unseen", () => {
    group("f11"); f.onStore("f11");
    write(c.at("work/out/f11/pad.bin"), "an old build\n"); touch(c.at("work/out/f11/pad.bin"), OLD);
    const r = store(c, ["take", "f11", "--new", "--keep"]);
    assert.equal(r.code, 0, r.stderr);
    assert.equal(`${readOr(c.at("work/out/f11/pad.bin"))}${fs.existsSync(c.at("work/.store/groups/f11.unsent"))}`, "an old build\ntrue");
    hasnt(c.events(), "older copies only");
  });
  test("not on a machine when another holds the group's lease: nothing is copied", () => {
    group("f12"); f.onStore("f12");
    a.setup(["lease", "take", "f12"]);
    write(c.at("work/out/f12/pad.bin"), "built here\n");
    const r = store(c, ["take", "f12", "--new", "--keep"]);
    a.setup(["lease", "release", "f12"]);
    assert.equal(r.code, 2); has(r.stderr, "another machine holds f12's lease");
    assert.equal(readOr(c.at("work/out/f12/pad.bin")), "built here\n");
  });
  test("a file here where the store has a folder: the work stays in its set, and an event says so", () => {
    group("f13"); f.onStore("f13");
    write(st("groups/f13/out/thing/inner.txt"), "the store's folder\n"); touch(st("groups/f13/out/thing/inner.txt"), OLD);
    write(c.at("work/out/f13/thing"), "a file here\n");
    const r = store(c, ["take", "f13", "--new", "--keep"]);
    const [kept = ""] = asides(c, "f13");
    assert.equal(r.code, 2);
    assert.equal(`${readOr(path.join(kept, "out/thing"))}${chomp(readOr(path.join(kept, ".kind")))}`, "a file here\ncheck");
    has(c.events(), "store-unseen\tf13's copy on c was copied down over as asked (--keep), but putting the work it held back on top failed: out/thing is a file in one and a folder in the other");
    has(c.events(), `\`just store aside put-back ${path.basename(kept)}\``);
  });
});

// Or the store's copy counts: it comes down, and all of what it replaces or deletes is kept, the
// files a pipeline step rebuilds too, so the set is the whole of the work and can be put back.
let set = "", hand2 = hand;
describe("take --replace: the store's copy comes down, and all of what it replaced is kept", () => {
  test("refused first, as on any machine", () => {
    onStore("f2");
    hand2 = byHand(b, "f2");
    assert.equal(store(b, ["take", "f2", "--new"]).code, 3);
    assert.deepEqual(copyOf(b, "f2"), hand2);
  });
  test("asked to replace it, the copy down goes ahead", () => {
    const r = store(b, ["take", "f2", "--new", "--replace"]);
    set = path.basename(asides(b, "f2")[0] ?? "");
    assert.equal(r.code, 0, r.stderr); has(r.stderr, "copying down over 4 files the store never saw, as asked (--replace)");
  });
  test("  the copy here is the store's", () => {
    assert.ok(fs.readFileSync(b.at("work/out/f2/pad.bin")).equals(fs.readFileSync(st("groups/f2/out/pad.bin"))));
    assert.equal(`${readOr(b.at("mods/m-f2/mod.txt"))}${fs.existsSync(b.at("work/out/f2/model.bin"))}`, "the store's mod\nfalse");
  });
  test("  one set, of the kind nothing accounts for", () => { assert.equal(`${asides(b, "f2").length} ${chomp(readOr(b.at(`work/.store/aside/${set}/.kind`)))}`, "1 check"); });
  test("  holding every file as it was, the one a pipeline step rebuilds too", () => {
    assert.deepEqual({ out: snap(b.at(`work/.store/aside/${set}/out`)), mod: snap(b.at(`work/.store/aside/${set}/mod`)) }, hand2);
  });
  test("  its event says how to put it back", () => {
    has(b.events(), "store-aside\tf2's copy on b wasn't all on the store (it held work the store never saw, and was copied down over as asked); the copy down replaced or deleted 5 files");
    has(b.events(), `\`just store aside put-back ${set}\` there puts it back over the copy`);
  });
  test("  the rule leaves it", () => { store(b, ["aside", "sort"]); assert.ok(fs.existsSync(b.at(`work/.store/aside/${set}`))); });
});

describe("aside put-back: a set nothing accounts for goes back over the group's copy", () => {
  test("put back", () => {
    const r = store(b, ["aside", "put-back", set]);
    assert.equal(r.code, 0, r.stderr); has(r.stderr, `f2: ${set} put back over the copy here (5 files`);
  });
  test("  every file of the set is in the copy as it was set aside (bytes and times), beside the one only the store had", () => { assert.deepEqual(copyOf(b, "f2"), onTop(hand2, "f2")); });
  test("  the set is gone", () => { assert.deepEqual(asides(b, "f2"), []); });
  test("  the group's lease was taken for it, and the copy owes the store a copy back", () => {
    has(leases(), "f2=b");
    assert.ok(fs.existsSync(b.at("work/.store/groups/f2.unsent")));
  });
  test("  which the next look sends: the work is on the store", () => {
    assert.equal(store(b, ["release-idle"]).code, 0);
    assert.equal(`${readOr(st("groups/f2/out/model.bin"))}${readOr(st("groups/f2/out/names.gen"))}${readOr(st("groups/f2/mod/mod.txt"))}`, "a model\na step rebuilds this\nthe mod made by hand\n");
    assert.equal(f.stamp("f2"), `the put-back of ${set}`);
  });
});

// What put-back refuses, with nothing changed: a set of another kind, another machine's lease, a
// copy here that isn't the store's current one, and one holding anything the store lacks (the set
// would go over it).
describe("aside put-back refuses where the set could go over work, or couldn't reach the store", () => {
  const mk = (name: string, kind: string) => { write(b.at(`work/.store/aside/${name}/out/w.txt`), "work\n"); write(b.at(`work/.store/aside/${name}/.kind`), `${kind}\n`); };
  const check = "f5-20200101-000000", unm = "f5-20200102-000000";
  const kept = (name: string) => readOr(b.at(`work/.store/aside/${name}/out/w.txt`)) === "work\n" && !fs.existsSync(b.at("work/out/f5/w.txt"));
  const refused = (name: string, why: string) => { const r = store(b, ["aside", "put-back", name]); assert.equal(r.code, 1, r.stderr); has(r.stderr, why); assert.ok(kept(name), "the set or the copy changed"); };
  test("a unit's own unfinished outputs (kind unmerged): they go back when it's claimed again", () => {
    onStore("f5");
    mk(check, "check"); mk(unm, "unmerged"); write(b.at(`work/.store/aside/${unm}/.units`), "f5/x\n");
    refused(unm, "the unfinished outputs of f5/x");
  });
  test("a copy here that isn't the store's current one", () => { refused(check, "the copy here isn't the store's current one"); has(store(b, ["aside", "put-back", check]).stderr, "`just store take f5 --new` first"); });
  test("a file in the copy changed since it was the store's", () => {
    assert.equal(store(b, ["take", "f5", "--new"]).code, 0);
    const kept2 = "f5-20200103-000000";   // a set that would go over pad.bin
    write(b.at(`work/.store/aside/${kept2}/out/pad.bin`), "work\n"); write(b.at(`work/.store/aside/${kept2}/.kind`), "check\n");
    const was = fs.readFileSync(b.at("work/out/f5/pad.bin")), t = fs.statSync(b.at("work/out/f5/pad.bin")).mtimeMs;
    write(b.at("work/out/f5/pad.bin"), "changed by hand\n");
    const r = store(b, ["aside", "put-back", kept2]);
    assert.equal(r.code, 1, r.stderr); has(r.stderr, "it would go over 1 file here that changed since the copy was the store's (out/pad.bin)");
    assert.equal(readOr(b.at("work/out/f5/pad.bin")), "changed by hand\n");
    write(b.at("work/out/f5/pad.bin"), was); touch(b.at("work/out/f5/pad.bin"), t);
    fs.rmSync(b.at(`work/.store/aside/${kept2}`), { recursive: true });
  });
  test("a unit's outputs waiting to land in the copy", () => {
    write(b.at("work/.store/groups/f5.unmerged.f5+y"), "f5/y\tc\n");
    refused(check, "the copy here holds the outputs of f5/y, waiting to land");
    fs.rmSync(b.at("work/.store/groups/f5.unmerged.f5+y"));
  });
  test("a copy back already owed", () => {
    write(b.at("work/.store/groups/f5.unsent"), "");
    refused(check, "the copy here owes the store a copy back already");
    fs.rmSync(b.at("work/.store/groups/f5.unsent"));
  });
  test("a session working on the copy", () => {
    assert.equal(store(b, ["dirty", "f5", "f5/z", pid]).code, 0);
    refused(check, "a session or CI run in b-lane1 is working on f5's copy here");
    fs.rmSync(b.at("work/.store/groups/f5.dirty.b-lane1"));
  });
  test("another machine holds the group's lease", () => {
    b.setup(["lease", "release", "f5"]); a.setup(["lease", "take", "f5"]);
    refused(check, "another machine holds f5's lease");
    a.setup(["lease", "release", "f5"]);
  });
  test("with none of those, the set goes back (over a file of its own already there: a put-back cut short, tried again)", () => {
    write(b.at("work/out/f5/w.txt"), "work\n");
    const r = store(b, ["aside", "put-back", check]);
    has(leases(), "f5=b");
    assert.equal(r.code, 0, r.stderr);
    assert.equal(readOr(b.at("work/out/f5/w.txt")), "work\n");
  });
  test("anything but a set's name is refused", () => { assert.equal(store(b, ["aside", "put-back", "../groups"]).code, 2); });
});

// A copy down leaves a data path the store doesn't hold alone, so a file there is nothing it would
// replace: a laptop that had just the mod folder copies down as before.
describe("a file in a data path the store doesn't hold for the group", () => {
  test("isn't refused over: the copy down goes ahead, and the file stays", () => {
    f.onStore("f1");
    write(c.at("mods/m-f1/mine.txt"), "made here just now\n");
    const r = store(c, ["take", "f1", "--new"]);
    assert.equal(r.code, 0, r.stderr);
    assert.equal(`${readOr(c.at("mods/m-f1/mine.txt"))}${fs.existsSync(c.at("work/out/f1/pad.bin"))} ${asides(c, "f1").length}`, "made here just now\ntrue 0");
    hasnt(c.events(), "f1's copy on c holds");
  });
});

// A copy that owes the store a copy back, after the store moved on (this machine's lease lapsed and
// another's work landed): refused when its files are newer than the store's copy. (Older, it's set
// aside by the copy down as before: putback.test.ts, "the store moved on".)
describe("a copy that owes a copy back to a store that moved on", () => {
  test("with a file newer than the store's copy, the copy down is refused", () => {
    write(c.at("work/out/f4/pad.bin"), crypto.randomBytes(1000));
    c.setup(["lease", "take", "f4"]);
    assert.equal(store(c, ["up", "f4", "seed", "x"]).code, 0);
    write(c.at("work/out/f4/late.txt"), "written after the other machine's copy back\n");
    write(c.at("work/.store/groups/f4.unsent"), "");
    write(st("stamps/f4.json"), '{"unit":"f4/z","commit":"x","host":"d","at":"2026-01-02T00:00:00Z","bytes":10}\n');
    const r = store(c, ["take", "f4", "--new"]);
    assert.equal(r.code, 3, r.stderr); has(c.events(), "store-unseen\tf4's copy on c holds 1 file the store never saw");
  });
  test("  and stays refused at a take under the same lease (no --new), though the copy is worked on", () => {
    const r = store(c, ["take", "f4"]);
    assert.equal(r.code, 3, r.stderr); hasnt(r.stderr, "the copy here is the newest");
  });
  test("  the file and the copy back owed stay", () => { assert.equal(`${readOr(c.at("work/out/f4/late.txt")).length > 0} ${fs.existsSync(c.at("work/.store/groups/f4.unsent"))} ${asides(c, "f4").length}`, "true true 0"); });
  test("once refused it stays refused, though another machine's copy back makes the store's copy the newer one", () => {
    write(st("stamps/f4.json"), '{"unit":"f4/z","commit":"x","host":"d","at":"2031-01-01T00:00:00Z","bytes":10}\n');
    assert.equal(store(c, ["take", "f4", "--new"]).code, 3);
    has(c.events(), "f4's copy on c holds work the store never saw (1 file when a copy down was first refused over it");
    has(c.events(), "the store's copy has been written again since: f4/z from d");
    assert.equal(`${readOr(c.at("work/out/f4/late.txt")).length > 0} ${asides(c, "f4").length}`, "true 0");
  });
  test("  until someone says: asked to replace it, the copy down keeps it", () => {
    assert.equal(store(c, ["take", "f4", "--new", "--replace"]).code, 0);
    has(asides(c, "f4").map((x) => readOr(path.join(x, "out/late.txt"))).join(""), "written after");
    assert.ok(!fs.existsSync(c.at("work/.store/groups/f4.refused")));
  });
});

// The same for a build by hand that nothing marks: once the store's files are the newer ones, a
// copy down would take it for older copies and delete it. Refused before, it isn't.
describe("a build by hand, refused, then overtaken by another machine's copy back", () => {
  test("is still refused, and still there", () => {
    group("f14"); f.onStore("f14");
    write(c.at("work/out/f14/pad.bin"), "built by hand\n");
    // (With no room in the cache for it either: refused first, so no other group's copy is deleted to make room.)
    assert.equal(store(c, ["take", "f14", "--new"], { FACTORY_CACHE: "1K" }).code, 3);
    touch(st("groups/f14/out/pad.bin"), Date.parse("2030-12-31T00:00:00Z"));
    write(st("stamps/f14.json"), '{"unit":"f14/z","commit":"x","host":"d","at":"2031-01-01T00:00:00Z","bytes":10}\n');
    assert.equal(store(c, ["take", "f14", "--new"]).code, 3);
    assert.equal(readOr(c.at("work/out/f14/pad.bin")), "built by hand\n");
  });
  test("  and kept when the copy down is asked for", () => {
    assert.equal(store(c, ["take", "f14", "--new", "--replace"]).code, 0);
    assert.equal(asides(c, "f14").map((x) => readOr(path.join(x, "out/pad.bin"))).join(""), "built by hand\n");
    hasnt(c.events(), "older copies only");
  });
});

// A copy back cut short on another machine leaves a stamp with no time: no file here can be shown
// older than the store's copy, so each one changed here counts.
describe("a store stamp with no time (another machine's copy back cut short)", () => {
  test("a copy down over files changed here is refused, however old they are", () => {
    group("f8"); f.onStore("f8");
    write(st("stamps/f8.json"), '{"copying":"f8/q","host":"d"}\n');
    write(c.at("work/out/f8/old.txt"), "old work\n"); touch(c.at("work/out/f8/old.txt"), OLD);
    const r = store(c, ["take", "f8", "--new"]);
    assert.equal(r.code, 3, r.stderr); has(c.events(), "f8's copy on c holds 1 file the store never saw"); has(c.events(), "its stamp without a time");
  });
  test("  and nothing says the torn copy was copied down", () => { hasnt(c.events(), "store-torn"); assert.equal(readOr(c.at("work/out/f8/old.txt")), "old work\n"); });
});

// A group's CI is due on a copy that holds work the store never saw: the loop gives the run back
// as it does a unit, the lease kept, and the tracker offers that machine no CI of the group after.
describe("a CI run's copy down, refused in the loop", () => {
  let out = "";
  test("the run is given back, the lease stays, and nothing says the store couldn't be reached", () => {
    f.drop("f3/u1");
    f.editMain("tracker/project.json", (j) => { j.ci = { steps: { drill: { cmd: "echo drilled" } } }; j.min_unit_minutes = 0; });
    group("f15"); onStore("f15"); a.setup(["edit-group", "f15", "--ci", "drill"]);
    add("f15/c1", "--reads", "none", "--data", "none"); a.setup(["done", "f15/c1", "--evidence", "test"]);
    write(a.at("work/out/f15/pad.bin"), "built by hand\n");
    out = a.loop(["--max", "1", "--hours", "0.004"]);
    has(out, "ci: f15's data here holds work the store never saw; Fighter f15's CI waits until someone says which copy counts");
    has(leases(), "f15=a");
    hasnt(a.events(), "store-down");
    assert.equal(readOr(a.at("work/out/f15/pad.bin")), "built by hand\n");
  });
  test("  once, not at each look: the tracker says why the CI doesn't run there", () => {
    assert.equal(out.split("f15's data here holds work").length - 1, 1);
    has(tr(a, ["ci-next", "--json"], { FACTORY_LEASES: "1" }).stdout, "its data on a holds work the store never saw");
  });
});

f.notBroken();
