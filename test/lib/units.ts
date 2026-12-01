// The units a test file's process starts (lanes, long jobs, capped runs, the daemon: systemd's,
// through the runtime) outlive that process if it dies before its after() hooks run: killed by a
// timeout, or by an agent stopping its run. Left loaded, a daemon unit with Restart= kept the
// user's manager busy restarting it with nothing to serve. So a file names the units it starts
// (ownUnits), and they are stopped once its process is gone, however it ended:
//   - ownUnits(prefix…): this process starts units named <prefix>.<kind> or <prefix>-…; the first
//     call leaves a reaper behind (a process of its own session, not this one's child for long)
//     that waits for this process to end, then sweeps. A record of what this process owns is
//     kept in the user's runtime folder (wf-test-units/<pid>-<start>) until the sweep has stopped it.
//   - sweep(): stops the units of every recorded owner that's gone, and forgets the failed ones,
//     and removes their daemon's service file from the test's own unit folder; a record whose
//     units couldn't be stopped (the manager not answering) stays for the next sweep. Each test
//     file's process starts one in the background as it loads this, if a record of a gone owner
//     (or of a gone sweeper) is there, so a run killed outright doesn't leave its units to the
//     next. By hand: `node test/lib/units.ts` (it says what it swept). The reaper runs this file
//     from the checkout it's in: one removed first (the pre-push hook's) sweeps before it goes.
// A prefix names this process's own units only (the test factories' names carry its pid): a
// sweep never stops a unit no test named.
// systemctl(): `systemctl --user <args>` (on macOS the same asked of the Os), which test/lib
// exports to the suites.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { platform } from "../../runtime/src/os.ts";

const SELF = fileURLToPath(import.meta.url);
const DARWIN = process.platform === "darwin";
const RUNTIME_DIR = process.env.XDG_RUNTIME_DIR || (DARWIN ? os.tmpdir() : `/run/user/${process.getuid!()}`);
// Where a test factory's daemon unit is written (FACTORY_DAEMON_UNIT_DIR), never enabled at login.
export const TEST_UNIT_DIR = path.join(RUNTIME_DIR, "systemd", "user");
export const RECORDS = path.join(RUNTIME_DIR, "wf-test-units");

// systemd's user manager: `systemctl --user <args>`, its output kept. On macOS, where a job is
// runtime/src/os/darwin.ts's, the same asked of the Os: stop and reset-failed take patterns of
// jobs (<name>.service, or <name>.* for its kinds). timeout: seconds before it's given up on
// (status null), for a manager that doesn't answer.
export const job = (unit: string) => unit.replace(/\.(service|\*)$/, "");
export const systemctl = (...a: string[]) => systemctlIn(0, ...a);
function systemctlIn(timeout: number, ...a: string[]) {
  if (!DARWIN) return spawnSync("systemctl", ["--user", ...a], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], ...(timeout ? { timeout: timeout * 1000, killSignal: "SIGKILL" as const } : {}) });
  const [verb, ...units] = a;
  if (verb === "stop") platform.stopJobs(...units.flatMap((u) => platform.runningJobs(job(u))));
  if (verb === "reset-failed") for (const n of units.flatMap((u) => platform.knownJobs(job(u)))) platform.forgetJob(n);
  return { status: 0, stdout: "", stderr: "" };
}

// Stops the units with these prefixes (<prefix>.<kind>, <prefix>-…), forgets the failed ones, and
// removes their service files from TEST_UNIT_DIR. Whether the manager answered both. (No
// daemon-reload: a unit whose file is gone is unloaded once it's stopped and forgotten.)
export function stopUnits(prefixes: string[], timeout = 120) {
  if (!prefixes.length) return true;
  const pats = prefixes.flatMap((p) => [`${p}.*`, `${p}-*`]);
  const ok = systemctlIn(timeout, "stop", ...pats).status === 0 && systemctlIn(timeout, "reset-failed", ...pats).status === 0;
  let files: string[] = [];
  try { files = fs.readdirSync(TEST_UNIT_DIR); } catch { /* none */ }
  for (const f of files) {
    if (prefixes.some((p) => f.startsWith(`${p}.`) || f.startsWith(`${p}-`))) fs.rmSync(path.join(TEST_UNIT_DIR, f), { force: true });
  }
  return ok;
}

interface Owner { pid: number; start: string; prefixes: string[] }
const recordOf = (pid: number, start: string) => path.join(RECORDS, `${pid}-${start}`);
// Has the process this record names ended (gone, a zombie, or its pid taken by a later one)?
const gone = (pid: number, start: string) => platform.processEnded(pid) || platform.processStart(pid) !== start;

let mine: Owner | null = null;
// This process starts units with these prefixes: they're stopped once it's gone.
export function ownUnits(...prefixes: string[]) {
  if (!mine) {
    mine = { pid: process.pid, start: platform.processStart(process.pid), prefixes: [] };
    fs.mkdirSync(RECORDS, { recursive: true });
    // The reaper: in a session of its own, so a kill of this process's group (a timeout's) doesn't
    // reach it, and its output nowhere, so the test runner doesn't wait for it.
    const r = spawn("sh", ["-c", 'node=$1 self=$2; shift 2; "$@"; exec "$node" "$self"', "wf-test-reaper", process.execPath, SELF, ...platform.untilEnds(process.pid)],
      { detached: true, stdio: "ignore" });
    r.on("error", () => {}); r.unref();
  }
  for (const p of prefixes) if (!mine.prefixes.includes(p)) mine.prefixes.push(p);
  const f = recordOf(mine.pid, mine.start);
  fs.writeFileSync(`${f}.new`, JSON.stringify(mine) + "\n"); fs.renameSync(`${f}.new`, f);
}

// Stops the units of every recorded owner that's gone. What it swept, a line each.
export function sweep(): string[] {
  let names: string[] = [];
  try { names = fs.readdirSync(RECORDS); } catch { return []; }
  const said: string[] = [];
  for (const n of names) {
    // A record being swept is <record>.sweep-<pid> <start> of its sweeper; one whose sweeper is
    // gone is taken over.
    const m = /^(\d+-\d+)(?:\.sweep-(\d+)-(\d+))?$/.exec(n);
    if (!m) continue;
    if (m[2] && !gone(Number(m[2]), m[3])) continue;
    let o: Owner;
    try { o = JSON.parse(fs.readFileSync(path.join(RECORDS, n), "utf8")); } catch { continue; }
    if (!gone(o.pid, o.start)) continue;
    // Taken by renaming it, so two sweeps never sweep one record.
    const taken = path.join(RECORDS, `${m[1]}.sweep-${process.pid}-${platform.processStart(process.pid)}`);
    try { fs.renameSync(path.join(RECORDS, n), taken); } catch { continue; }
    if (stopUnits(o.prefixes)) { fs.rmSync(taken, { force: true }); said.push(`swept ${o.prefixes.join(", ")} (test process ${o.pid}, gone)`); }
    else { fs.renameSync(taken, path.join(RECORDS, m[1])); said.push(`couldn't stop ${o.prefixes.join(", ")}: the manager didn't answer; left for the next sweep`); }
  }
  return said;
}

// Is a record of a gone owner there, or one whose sweeper is gone?
function leftovers() {
  let names: string[] = [];
  try { names = fs.readdirSync(RECORDS); } catch { return false; }
  return names.some((n) => {
    const m = /^(\d+)-(\d+)(?:\.sweep-(\d+)-(\d+))?$/.exec(n);
    if (!m) return false;
    return m[3] ? gone(Number(m[3]), m[4]) : Number(m[1]) !== process.pid && gone(Number(m[1]), m[2]);
  });
}

const main = (() => { try { return !!process.argv[1] && fs.realpathSync(process.argv[1]) === SELF; } catch { return false; } })();
if (main) {
  for (const l of sweep()) console.log(l);
} else if (leftovers()) {
  const r = spawn(process.execPath, [SELF], { detached: true, stdio: "ignore" });
  r.on("error", () => {}); r.unref();
}
