// heavy.ts's pure parts: sizes, a job's share and cap from its history, time left (by the
// holder's own project), and how a job's end reads. Run: node --test runtime/test/
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "heavy-unit-"));
process.on("exit", () => fs.rmSync(tmp, { recursive: true, force: true }));
fs.writeFileSync(path.join(tmp, "meminfo"), "MemTotal:       31457280 kB\nMemAvailable:   20971520 kB\n");
process.env.FACTORY_MEMINFO = path.join(tmp, "meminfo");
const { bytes, capOk, sizeArg, sizes, request, recordRun, left, reasonOf, endedText, nameOf } = await import("../src/heavy.ts");
const G = 1024 ** 3, M = 1024 ** 2;
// The project is the folder's name, less a lane clone's -lane<N>.
const env = (proj: string) => { const d = path.join(tmp, proj); fs.mkdirSync(d, { recursive: true }); return { FACTORY_JOBS_HOME: path.join(tmp, "jobs"), PWD: d } as NodeJS.ProcessEnv; };
const inDir = <T>(e: NodeJS.ProcessEnv, f: () => T) => { const was = process.cwd(); process.chdir(e.PWD!); try { return f(); } finally { process.chdir(was); } };

test("systemd sizes in bytes", () => {
  assert.equal(bytes("4G"), 4 * G); assert.equal(bytes("512M"), 512 * M); assert.equal(bytes("1.5G"), 1.5 * G); assert.equal(bytes("1024"), 1024);
  assert.equal(bytes("4g"), null, "systemd takes upper-case suffixes only");
  assert.equal(bytes("lots"), null);
});
test("caps systemd takes besides sizes", () => {
  assert.ok(capOk("50%")); assert.ok(capOk("12.5%")); assert.ok(capOk("infinity"));
  assert.ok(!capOk("4g")); assert.ok(!capOk("150%"), "over the machine"); assert.ok(!capOk("50.123%"), "systemd takes 2 decimals");
});
test("a size for systemd, whole MiB", () => { assert.equal(sizeArg(12 * G), "12G"); assert.equal(sizeArg(1.5 * G), "1536M"); assert.equal(sizeArg(10 * M + 1), "11M"); });
test("a share given is the share and the cap", () => { assert.deepEqual(inDir(env("a"), () => sizes("x", "12G", env("a"))), { reserve: 12 * G, cap: "12G" }); });
test("  as a share of the machine", () => { assert.equal(inDir(env("a"), () => sizes("x", "50%", env("a"))).reserve, 15 * G); });
test("never run: 4G, capped at 8G", () => { assert.deepEqual(inDir(env("a"), () => sizes("never", undefined, env("a"))), { reserve: 4 * G, cap: "8G" }); });
test("its last 3 peaks plus 20%, its cap at least 8G", () => {
  const e = env("b");
  inDir(e, () => { for (const p of [1, 10, 5, 2]) recordRun("job", { peak: p * G }, e); });
  // The last 3 are 10, 5 and 2: 10G plus 20%.
  assert.equal(inDir(e, () => request("job", e)), 12 * G);
  assert.deepEqual(inDir(e, () => sizes("job", undefined, e)), { reserve: 12 * G, cap: "12G" });
});
test("  a lane's clone shares its project's history", () => { assert.equal(inDir(env("b-lane2"), () => request("job", env("b-lane2"))), 12 * G); });
test("time left: by the holder's own project, null once past its time", () => {
  const e = env("c");
  inDir(e, () => recordRun("long", { secs: 1800 }, e));
  const now = Date.now(), since = now - 600 * 1000;
  // Asked from another project's checkout, about c's job.
  const other = env("d");
  assert.equal(inDir(other, () => left({ cmd: "long", since, project: "c" }, other, now)), 1200);
  assert.equal(inDir(other, () => left({ cmd: "long", since }, other, now)), null, "d has no such job");
  assert.equal(inDir(e, () => left({ cmd: "long", since: now - 2000 * 1000, project: "c" }, e, now)), null, "overdue: not known");
});
test("how a job ended", () => {
  assert.equal(reasonOf(0, false, false), "ok"); assert.equal(reasonOf(3, false, false), "exit"); assert.equal(reasonOf(139, false, false), "signal");
  assert.equal(reasonOf(137, true, true), "oom"); assert.equal(reasonOf(1, true, false), "machine");
});
test("  in words", () => {
  const e = { what: "w", cmd: "c", start: 0, end: 120000, cap: "8G", peak: 31457280 };
  assert.match(endedText("j", { ...e, reason: "signal", rc: 139 }), /^j: crashed, ended by SIGSEGV \(exit 139\)/);
  assert.match(endedText("j", { ...e, reason: "oom" }), /^j: killed at its memory cap \(8G, peak 30M\)/);
  assert.match(endedText("j", { ...e, reason: "machine" }), /^j: killed when the whole machine ran out of memory \(not at its cap of 8G/);
});
test("a capped run's name: its command's first word", () => { assert.equal(nameOf(["scripts/editor.sh", "x"]), "editor"); assert.equal(nameOf(["uv", "run"]), "uv"); });

// Room for one more session of a lane past its machine's count (loop-room.ts): a look at the
// machine, no turn taken. The machine here: 30G, 20G available, a reserve of 3G (no machines file).
test("room for more that takes no turn: the memory available must stay above the reserve with it", async () => {
  const { roomFor } = await import("../src/heavy.ts");
  const e = { ...env("room"), FACTORY_CPU_LOCKS: path.join(tmp, "cpu-room") };
  assert.equal(inDir(e, () => roomFor(4 * G, e)), "");
  assert.equal(inDir(e, () => roomFor(17 * G, e)), "");
  assert.match(inDir(e, () => roomFor(18 * G, e)), /^20G is available, and 18G more in use would leave less than the reserve of 3\.0G/);
});
test("  the budget's reservations must leave it room", async () => {
  const { roomFor } = await import("../src/heavy.ts");
  const e = { ...env("room"), FACTORY_CPU_LOCKS: path.join(tmp, "cpu-held") };
  fs.mkdirSync(e.FACTORY_CPU_LOCKS, { recursive: true });
  // A job of this process's (alive) holds 24G of the budget's 27G.
  fs.writeFileSync(path.join(e.FACTORY_CPU_LOCKS, "res-1.json"), JSON.stringify({ id: "1", what: "a build", cmd: "build", project: "room", lane: "room", root: "", name: "", mem: 24 * G, pid: process.pid, since: Date.now() }));
  assert.equal(inDir(e, () => roomFor(3 * G, e)), "");
  assert.match(inDir(e, () => roomFor(4 * G, e)), /^3\.0G of the budget's 27G is free, under the 4\.0G it needs; held by a build \(24G\)/);
});
test("  and no job may be waiting for memory: what's free is that job's first", async () => {
  const { roomFor } = await import("../src/heavy.ts");
  const e = { ...env("room"), FACTORY_CPU_LOCKS: path.join(tmp, "cpu-waits") };
  fs.mkdirSync(e.FACTORY_CPU_LOCKS, { recursive: true });
  const w = (why: string) => fs.writeFileSync(path.join(e.FACTORY_CPU_LOCKS, `wait-${process.pid}.json`), JSON.stringify({ what: "the landing check (room-lane1)", lane: "room-lane1", mem: 6 * G, since: Date.now(), why, pid: process.pid }));
  w("memory: needs 6.0G, and 2.0G of the budget's 27G is free");
  assert.equal(inDir(e, () => roomFor(1 * G, e)), "the landing check (room-lane1) waits for memory, and gets what's free first");
  // (One waiting for a slot, not for memory, takes none of it meanwhile.)
  w("waiting for the CPU: queued behind a build");
  assert.equal(inDir(e, () => roomFor(1 * G, e)), "");
});
test("  a claim just made on it counts as in use for a minute, its session still small", async () => {
  const { roomFor, roomTaken } = await import("../src/heavy.ts");
  const e = { ...env("room"), FACTORY_CPU_LOCKS: path.join(tmp, "cpu-taken") };
  // 20G available, 3G kept back: room for 17G more, and for 13G once another lane has claimed with 4G.
  assert.equal(inDir(e, () => roomFor(14 * G, e)), "");
  inDir(e, () => roomTaken(4 * G, e));
  assert.match(inDir(e, () => roomFor(14 * G, e)), /^20G is available, and 14G more in use, with 4\.0G for the session started in the last 60 s would leave less than the reserve of 3\.0G/);
  assert.equal(inDir(e, () => roomFor(13 * G, e)), "");
  // The same lane's next claim takes its place: a lane counts once, however often it claims.
  inDir(e, () => roomTaken(4 * G, e)); inDir(e, () => roomTaken(4 * G, e));
  assert.equal(inDir(e, () => roomFor(13 * G, e)), "");
  // A lane that has stopped since (no such process) doesn't count.
  const f = path.join(e.FACTORY_CPU_LOCKS, "room-taken");
  fs.writeFileSync(f, JSON.stringify([{ pid: 2 ** 22 + 12345, at: Date.now(), mem: 4 * G }]));
  assert.equal(inDir(e, () => roomFor(14 * G, e)), "");
  inDir(e, () => roomTaken(4 * G, e));
  // Past the minute (none here), it's in what's available, and not counted twice.
  const later = { ...e, FACTORY_SESSION_SETTLE: "0" };
  assert.equal(inDir(later, () => roomFor(14 * G, later)), "");
});

test("a memory-only turn takes no slot; a wait for one is logged when it ends", async () => {
  const { takeTurn } = await import("../src/heavy.ts");
  const e = { ...env("slots"), FACTORY_CPU_LOCKS: path.join(tmp, "cpu-slots"), FACTORY_HEAVY: "1", FACTORY_HEAVY_POLL: "0.05", FACTORY_RESERVE: "0" } as NodeJS.ProcessEnv;
  const first = await inDir(e, () => takeTurn({ what: "a long build", cmd: "build-never-timed", mem: G }, e));
  assert.ok(typeof first !== "string" && first.slot !== null, "a job never timed takes the slot");
  const warm = await inDir(e, () => takeTurn({ what: "a warm game", cmd: "game-never-timed", mem: G, memoryOnly: true }, e));
  assert.ok(typeof warm !== "string" && warm.slot === null, "memory-only: its turn at once, beside the slot's holder");
  const waiting = inDir(e, () => takeTurn({ what: "a second build", cmd: "build2-never-timed", name: "b2", mem: G }, e));
  await new Promise((r) => setTimeout(r, 1300));
  if (typeof first !== "string") first.give();
  const second = await waiting;
  assert.ok(typeof second !== "string" && second.slot !== null);
  const log = fs.readFileSync(path.join(e.FACTORY_JOBS_HOME!, "waits.jsonl"), "utf8").trim().split("\n").map((l) => JSON.parse(l));
  const r = log.find((x) => x.name === "b2");
  assert.ok(r && r.got && r.secs >= 1 && r.why.startsWith("waiting for the CPU"), JSON.stringify(log));
  assert.ok(!log.some((x) => x.what === "a warm game"), "a turn that came at once isn't logged");
  if (typeof warm !== "string") warm.give();
  if (typeof second !== "string") second.give();
});
