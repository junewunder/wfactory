// take: a claimed unit's data here, with room made for it in this machine's cache.
import path from "node:path";
import { lock, unlock } from "./sys.ts";
import { busyHere, leaseHere } from "./store-aside.ts";
import { copyDown, tend } from "./store-copy.ts";
import { ciStart, dirty, gf, glock, ready, used, workedOn } from "./store-local.ts";
import { copy } from "./store-remote.ts";
import { isFile, L, log, mkdirp, rm, touch } from "./store-util.ts";
import { room } from "./store-cache.ts";
import { data } from "./store-tracker.ts";

// take <group> --unit <id> [--new] [--replace | --keep] [--mark <unit> <pid>]. The locks it takes
// are held until the command ends. --replace, --keep: someone's say-so that the copy down may go
// over work here the store never saw (copyDown), which is kept aside, or put back on top of it.
export function take(args: string[]): number {
  const g = args[0] ?? "";
  let unit = "", isNew = false, over: "" | "replace" | "keep" = "", mark: [string, string] | null = null;
  for (let i = 1; i < args.length;) {
    if (args[i] === "--unit") { unit = args[i + 1] ?? ""; i += 2; }
    else if (args[i] === "--new") { isNew = true; i++; }
    else if (args[i] === "--replace" || args[i] === "--keep") { over = args[i] === "--keep" ? "keep" : "replace"; i++; }
    else if (args[i] === "--mark") { mark = [args[i + 1] ?? "", args[i + 2] ?? ""]; i += 3; }
    else i++;
  }
  // Someone's say-so is about a copy down: it's done whether or not the lease is new.
  if (over) isNew = true;
  // A lease held here already: the copy here is the newest once a take under it finished.
  // Waiting on the group's lock waits for another lane's copy down still under way.
  if (!isNew) {
    const gl = glock(g);
    tend(g);
    if (ready(g)) log(`${g}: leased here already; the copy here is the newest`);
    // Worked on here (by a lane, or a copy back that didn't finish): newer than the store's.
    // (Also how a lease held from before .ready marks existed carries on.)
    // (Not one a copy down was refused over: that waits for someone to say, and is asked again.)
    else if (workedOn(g) && !isFile(gf(g, "refused"))) { touch(gf(g, "ready")); log(`${g}: leased here and worked on here; the copy here is the newest`); }
    else { unlock(gl); log(`${g}: leased here, but no copy down under this lease finished; copying down`); isNew = true; }
  }
  if (isNew) {
    // One copy down at a time on this machine, so two lanes can't both fill the last of the
    // cache. The cache lock comes before the group's, always.
    const cl = lock(`${L}/lock`);
    glock(g);
    tend(g);
    rm(gf(g, "ready"));
    // Kept work goes back over the copy and on to the store: only where it can.
    const no = over === "keep" ? busyHere(g) || leaseHere(g) : "";
    if (no) { console.error(`store: take --keep: nothing copied: ${no}`); return 2; }
    // Room is made only for a copy down that goes ahead: 1, no room; 3, refused over work here the
    // store never saw; anything else that isn't 0 is a failure.
    const rc = copyDown(g, [], undefined, false, over, () => room(g));
    if (rc !== 0) return rc === 1 || rc === 3 ? rc : 2;
    unlock(cl);
  }
  used(g);
  // Once all is here, the session's (or CI run's) mark, under the group's lock: no put-back can
  // start in between.
  // A CI run: whether the copy is the store's as it starts, for what it writes (clean --since).
  if (mark?.[0] === "ci") { const d = data([g]); if (!d) return 2; ciStart(g, d); }
  if (!unit) { if (mark) dirty(g, ...mark); return 0; }
  const d = data([g]), ui = d && data(["--unit", unit]);
  if (!d || !ui) return 2;
  for (const i of ui.inputs ?? []) {
    if (!i.input) continue;
    const mk = `${L}/inputs/${i.input}/${i.rel.replace(/\//g, "_")}.ok`;
    if (isFile(mk)) continue;
    const il = lock(`${L}/lock-input`);
    try {
      if (!isFile(mk)) {
        log(`input ${i.input}: copying down ${i.rel}`);
        if (!copy(`${d.remote}/inputs/${i.input}/${i.rel}/`, `${i.local}/`)) return 2;
        mkdirp(path.dirname(mk)); touch(mk);
      }
    } finally { unlock(il); }
  }
  if (mark) dirty(g, ...mark);
  return 0;
}
