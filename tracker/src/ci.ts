// Group CI: a step that verifies or ships a group's finished work (a reproducibility drill, a
// publish), run on the group as a whole once it's done for the night, never a unit anyone
// reopens. A group opts in with "ci": { "steps": [...] }, naming steps defined once in
// project.json ("ci": { "steps": { "drill": { "cmd": "…" }, "publish": { "cmd": "…" } } }).
// The group keeps ci.passed (the last pass: commit, time, evidence, the steps it ran, and
// which units were done and open then, and a hash of each step's command), ci.failed (a failure since; known, if it failed again
// on the same step after its ci-fix was done), ci.norun (a run that couldn't run to a result: a step
// out of time, killed, or one that said it didn't run; no verdict on the group's work), ci.running, and ci.touched (the latest change
// from outside the group to what its build makes: ci-touch, or the loop's ci.affected hook).
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { ctx, git } from "./ctx.ts";
import { claimPid, procStart } from "./proc.ts";
import { codeHead, log, readLog, touch } from "./store.ts";
import { now, plural, since as timeOf } from "./text.ts";
import { addNote, expand, matches, MAX_TITLE, name } from "./names.ts";
import { beatsHere, capsOk, hostBeatAge, claimAlive, dataGroup, dataPaths, hasStore, newerIn, heldHere, liveLease, lockHeld, refusedHere, resTitle, resourceBusy } from "./machine.ts";
import { derive, LABEL, scopeGroups, sentence, SETTLED } from "./status.ts";
import { fill } from "./templates.ts";
import { waitsOnCi } from "./checks.ts";
import type { CiCut, CiFail, CiNorun, CiPass, CiRun, CiTouch, Group, State, Status, Unit } from "./types.ts";

const CI_RETRY_MS = 6 * 3600e3;
// A run given back twice for the same unmet condition is looked at again after this long.
const UNMET_RETRY_MS = 3600e3;
// What a ci-fix a pass settled is recorded done with (ciFixPassed).
const PASS_SETTLED = "CI passed since";
export const publishing = (T: State) => T.project.publish !== "off";
// A step that ships (publish: true, or named publish) is skipped while publishing is off.
const shipsStep = (T: State, s: string) => T.project.ci?.steps?.[s]?.publish ?? s === "publish";
export const ciSteps = (T: State, g: Group) => (g.ci?.steps || []).filter((s) => publishing(T) || !shipsStep(T, s));

// Done for the night: nothing more happens to it without the owner. Done, dropped, parked, stuck,
// waiting on the owner, or waiting on needs that are all done for the night too (in any group).
// In last call (the loop's FACTORY_LAST_CALL=1) the lanes take no new units of a group whose CI
// runs there (or on its data), so only work in flight is left: a session on it, or a finished
// branch not on main yet.
const NIGHT_DONE = new Set<Status>(["done", "dropped", "parked", "stuck", "you"]);
function nightDone(T: State, u: Unit, memo: Map<string, boolean>, seen = new Set<string>()): boolean {
  if (ctx.LAST_CALL) return !["doing", "merging"].includes(derive(T, u).s);
  if (memo.has(u.id)) return memo.get(u.id)!;
  if (seen.has(u.id)) return true; // a needs cycle can't move
  seen.add(u.id);
  const d = derive(T, u);
  const out = NIGHT_DONE.has(d.s) || (d.s === "waiting" && (d.unmet || []).every((n) => "missing" in n || nightDone(T, n, memo, seen)));
  memo.set(u.id, out);
  return out;
}
// The units a group's CI covers: its own, and those of other groups that work on its data
// (--data <group>), so finishing, reopening or adding one makes its CI stale too.
// Not those that come after it (ciAfter).
export const ciUnits = (T: State, g: Group) => [...g.units, ...T.groups.filter((x) => x !== g).flatMap((x) => x.units.filter((u) => dataGroup(T, u) === g.id))].filter((u) => u.kind !== "gate" && !ciAfter(T, u));
// A unit that comes after its group's CI (project.json ci.after: selectors, e.g. "*/finish"): it
// uses what CI ships (a finish line that plays the published build), so it isn't work CI waits for.
// With only such units open, CI is due at once, not when ci_every runs out or at last call; and
// finishing one changes nothing CI builds, so it doesn't make CI stale.
export const ciAfter = (T: State, u: Unit) => [T.project.ci?.after ?? []].flat().some((s) => matches(T, String(s), u));
// Why the last pass no longer covers the group ("" if it still does), and since when: the first
// unit finished since. A unit reopened or added, or a step the pass skipped, changes no code
// until a unit is done, so it brings CI due only once the group is done for the night (Infinity).
// touch: only a change from outside the group (ci-touch) made it stale.
function ciStaleWhy(T: State, g: Group, units: Unit[]): { why: string; since: number; touch?: true } {
  const p = g.ci!.passed;
  const at = (u: Unit) => Date.parse(u.record!.at);
  if (!p) {
    const done = units.filter((u) => derive(T, u).s === "done");
    return { why: "it hasn't passed yet", since: Math.min(...done.map(at)) };
  }
  const since = Date.parse(p.at);
  const known = new Set([...(p.done || []), ...(p.open || [])]);
  // (A ci-fix a pass settled changed no code: another group's pass settling a shared fix isn't news here.)
  const after = units.filter((u) => ["done", "review"].includes(u.record?.state ?? "") && u.record!.evidence !== PASS_SETTLED && (u.record!.at > p.at || !(p.done || []).includes(u.id)));
  if (after.length) return { why: `${after.length === 1 ? name(after[0]) : plural(after.length, "unit")} finished since it passed`, since: Math.max(since, Math.min(...after.map(at))) };
  // Work outside the group that changed its build (ci-touch) counts as a unit of its own finishing.
  const t = touchedSince(g.ci!.touched, p);
  const touched = t ? { why: touchText(t), since: Math.max(since, Date.parse(t.at)) } : null;
  const other = ciStaleOther(T, g, units, p, known);
  if (touched) return other.why ? touched : { ...touched, touch: true };
  return other;
}
// The reasons a pass no longer covers a group that change no code until a unit is done (Infinity).
function ciStaleOther(T: State, g: Group, units: Unit[], p: CiPass, known: Set<string>): { why: string; since: number } {
  const since = Date.parse(p.at);
  const reopened = units.filter((u) => (p.done || []).includes(u.id) && !["done", "dropped"].includes(u.record?.state ?? ""));
  if (reopened.length) return { why: `${reopened.length === 1 ? name(reopened[0]) : plural(reopened.length, "unit")} reopened since it passed`, since: Infinity };
  const added = units.filter((u) => !known.has(u.id) && u.record?.state !== "dropped");
  if (added.length) return { why: `${added.length === 1 ? name(added[0]) : plural(added.length, "unit")} added since it passed`, since: Infinity };
  const skipped = ciSteps(T, g).filter((s) => !(p.steps || []).includes(s));
  if (skipped.length) return { why: `its last pass didn't run ${skipped.join(", ")}`, since: Infinity };
  // A step's command changed in project.json: a tracker-only commit, which no ci.affected hook
  // sees. (A pass from before the hashes were recorded isn't compared.)
  const changed = cmdsChanged(T, g, p.cmds);
  if (changed.length) return { why: `the command of its ${changed.join(", ")} step${changed.length > 1 ? "s" : ""} changed since it passed`, since: Infinity };
  return { why: "", since };
}
// A touch (ci-touch) that's news since a run: recorded after it (the same second too, for a
// failure, as for units), and its commit not already in the commit that run tested.
function touchedSince(t: CiTouch | undefined, run: { at: string; commit?: string }, sameSecond = false): CiTouch | null {
  if (!t || (sameSecond ? t.at < run.at : t.at <= run.at)) return null;
  return t.commit && run.commit && hasCommit(run.commit, t.commit) ? null : t;
}
// Is commit a in b's history (main's commits, which the state's clone has too)? Asked once per pair per command.
const ancestry = new Map<string, boolean>();
function hasCommit(b: string, a: string) {
  const k = `${a} ${b}`;
  if (!ancestry.has(k)) ancestry.set(k, git(["-C", ctx.SDIR, "merge-base", "--is-ancestor", a, b]).status === 0);
  return ancestry.get(k)!;
}
const touchText = (t: CiTouch) => `${t.why}${t.commit ? ` (${short(t.commit)})` : ""}`;
// Record that work outside g changed its build (ci-touch, ci-affected): the latest is kept. quiet:
// the caller logs it, with the other groups the same change touched (ci-affected: one line per
// reason, not per group; 2026-10-29: 757 of 30 hours' 1303 log lines were one per fighter).
export function ciTouch(T: State, g: Group, why: string, commit?: string, quiet = false) {
  g.ci!.touched = { at: now(), by: ctx.TAG, ...(commit ? { commit } : {}), why };
  T.dirty.add("group:" + g.id); T._memo = null;
  if (!quiet) log(T, "ci-touch", null, `${g.title}: CI touched: ${why}`, { more: { group: g.id } });
}

// The checks before a unit lands (project.json ci.land), as the loop runs them, in order: its
// group's (or its data group's) command, then each other group's whose data it wrote here (#149):
// with a store, a group with data whose copy on this machine has a file written since the round
// began. Not a group another unit or CI run here has at work, or one with outputs here that
// haven't landed (they may be what changed it; the store's marks say), nor one too big to tell:
// those are named as skipped, as is a group
// without CI, or whose CI stands failed (no pass since) or has its ci-fix open: every unit would
// be held for a fault the fix is for. (Copied down since: the loop copies down only a unit's own
// data group, so another group copied down meanwhile was another lane's or CI's doing.) since
// (FACTORY_UNIT_SINCE): when the current round of work on it began, its first claim since it
// last landed or was reopened from done (u.round), not its latest claim: a second attempt after
// a failed check must still see what the first left. A unit claimed before rounds were
// recorded: its first claim in the log since it last landed.
export type CiLandCheck = { group: string; title: string; cmd: string; timeout: number; own: boolean };
export type CiLand = { since: string; checks: CiLandCheck[]; skipped: { group: string; why: string }[]; why?: string };
export function ciLand(T: State, u: Unit): CiLand {
  let since = u.round;
  if (!since) {
    const mine = (readLog() || []).filter((e) => e.id === u.id);
    const after = mine.slice(mine.map((e) => e.cmd).lastIndexOf("merged") + 1);
    since = after.find((e) => e.cmd === "claim")?.at || u.record?.at || now();
  }
  const land = T.project.ci?.land, r: CiLand = { since, checks: [], skipped: [] };
  if (!land?.cmd) return { ...r, why: "no ci.land in tracker/project.json" };
  const own = T.groupById.get(dataGroup(T, u) || T.groupOf.get(u.id)?.id || "");
  const one = (g: Group) => {
    if (!g.ci) { r.skipped.push({ group: g.id, why: `${g.title} has no CI` }); return; }
    if (failing(g)) { r.skipped.push({ group: g.id, why: `${g.title}'s CI ${g.ci.failed!.known ? "is known failing" : "is broken"}` }); return; }
    const fix = [T.byId.get(`${g.id}/ci-fix`), ...sharedFixes(T, g)].find((x) => x && !["done", "dropped"].includes(derive(T, x).s));
    if (fix) { r.skipped.push({ group: g.id, why: `${name(fix)} is open` }); return; }
    r.checks.push({ group: g.id, title: g.title, cmd: fill(land.cmd, { ...(g.params || {}), group: g.id }), timeout: land.timeout ?? 15, own: g === own });
  };
  if (own) one(own); else r.skipped.push({ group: "", why: "its group has no CI" });
  if (!hasStore(T)) return r;
  const cut = Date.parse(since), busy = busyGroups(T, u.id), marked = storeMarked(u.id);
  for (const g of T.groups) {
    if (!g.data || g.id === own?.id) continue;
    const w = dataPaths(T, g).map((p) => newerIn(p.local, cut, null));
    if (!w.includes(true)) {
      if (w.includes(null)) r.skipped.push({ group: g.id, why: `${g.title}: too many files here to tell whether it wrote any (over 200,000)` });
      continue;
    }
    if (busy.has(g.id) || marked.has(g.id)) r.skipped.push({ group: g.id, why: `${g.title}: another unit or CI run here has its data at work, or outputs in it waiting to land` });
    else one(g);
  }
  return r;
}
// The groups other work on this machine has at work, besides unit except (tracker busy): a unit
// claimed here or waiting here to land, or one a lane here holds the lock of (its group and its
// data group; not a merge unit, whose work is its unit's, nor the caller's own claim), and CI
// running here (but a CI step's own run, FACTORY_CI_GROUP).
export function busyGroups(T: State, except: string | null) {
  const gs = new Set<string>(), { TAG, HOST } = ctx;
  for (const u of T.byId.values()) {
    const r = u.record, ug = T.groupOf.get(u.id)?.id;
    if (u.id === except || ug === "merge") continue;
    if (r?.state === "claimed" && r.by === TAG && TAG !== "manual") continue;
    const here = r?.host === HOST && (r.state === "claimed" || derive(T, u).s === "merging");
    // its own group, and the group whose data it works in (data: mira on an effects unit)
    if (here || lockHeld("unit", u.id)) { if (ug) gs.add(ug); const dg = dataGroup(T, u); if (dg) gs.add(dg); }
  }
  for (const g of T.groups) if (g.id !== ctx.env.FACTORY_CI_GROUP && ((g.ci?.running?.host === HOST && claimAlive(T, g.ci.running)) || lockHeld("ci", g.id))) gs.add(g.id);
  return gs;
}
// The groups whose copy here the store has marked as another's (store.sh: work/.store/groups/):
// a session or CI run working on it (<g>.dirty.<lane>, its unit first), or outputs of a unit that
// haven't landed (<g>.unmerged.<unit>), other than unit u's.
function storeMarked(u: string) {
  const dir = path.join(ctx.ROOT, "work/.store/groups"), gs = new Set<string>();
  let names: string[] = [];
  try { names = fs.readdirSync(dir); } catch { return gs; }
  for (const n of names) {
    // (Group IDs have no dots; units and lane folders may.)
    const m = /^([^.]+)\.(dirty|unmerged)\./.exec(n);
    if (!m) continue;
    let who = "";
    try { who = fs.readFileSync(path.join(dir, n), "utf8").split("\t")[0].trim(); } catch { continue; }
    if (who !== u) gs.add(m[1]);
  }
  return gs;
}

// How long CI may stay stale while its group still has work before it comes due: ci_every minutes.
export const ciEveryMs = (T: State) => (Number.isFinite(T.project.ci_every) ? Number(T.project.ci_every) : 120) * 60e3;
// How long CI of a group with no work left may stay stale mid-run when only changes from outside
// it (ci-touch: a shared merge) made it so: ci_idle_every minutes after its last pass, 0 = only in
// last call; null (unset) = due at once. Without it, a finished group rebuilt after every shared merge.
export const ciIdleEveryMs = (T: State) => (Number.isFinite(T.project.ci_idle_every) ? Number(T.project.ci_idle_every) * 60e3 : null);
// An open unit of the group that waits on its CI: one that comes after it (ci.after), or one whose
// why (stuck, blocked) or last note waits on CI ("needs DK's CI rebuild", "once CI has run").
// Its CI isn't held back by ci_idle_every.
// Not one set aside (parked, postponed) or the owner's: that one isn't waiting on CI tonight. A
// ci.after unit counts once it could start (not while it waits on other units, a gate say).
export function ciWaiter(T: State, g: Group): Unit | null {
  const all = [...g.units, ...T.groups.filter((x) => x !== g).flatMap((x) => x.units.filter((u) => dataGroup(T, u) === g.id))].filter((u) => u.kind !== "gate");
  return all.find((u) => {
    const s = derive(T, u).s;
    if (["done", "dropped", "parked", "you"].includes(s)) return false;
    if (ciAfter(T, u)) return s !== "waiting";
    return waitsOnCi(u.record?.why ?? "") || waitsOnCi(u.notes?.at(-1)?.text ?? "");
  }) ?? null;
}
// Can any unit in the run's scope still move tonight? Once none can, the lanes are about to stop
// before last call, and CI ci_idle_every holds would otherwise go unrun this run.
function scopeMoves(T: State) {
  const memo = new Map<string, boolean>();
  return scopeGroups(T).some((x) => x.units.some((u) => u.kind !== "gate" && !nightDone(T, u, memo)));
}
export type CiState =
  | { s: "off"; why?: string }
  | { s: "passed" }
  | { s: "stale"; why: string; left: Unit[]; at: number; idle?: true }
  | { s: "due"; why: string; left: Unit[] }
  | { s: "running"; run: CiRun }
  | { s: "broken"; failed: CiFail }
  | { s: "known"; failed: CiFail; why: string }
  | { s: "norun"; norun: CiNorun };
// A group's CI: off, passed, stale (changed, and the group still has work tonight), due (changed,
// and the group is done for the night, or it has been stale ci_every minutes), running, broken
// (the last run failed), known failing (it failed again after its ci-fix was done: like broken,
// it holds nothing, and nothing more is filed until something changes), couldn't run (norun: its last
// run didn't get to a result, by a step out of time, killed, or twice not run for the same reason:
// no verdict on the group's work, so nothing is filed and nothing held, and it isn't run again until
// something changes). Stale has `at`: when it comes due. Due CI with work left (`left`) comes
// before the group's new units (ciFirst). In last call it waits for the work in flight instead.
export function ciState(T: State, g: Group): CiState {
  const c = ciStateRun(T, g);
  // A run that couldn't run isn't tried again (due or stale as it would be) until something
  // changes: each try costs a lane the step's time limit, or a claim and a push, for the same end.
  const n = c.s === "due" || c.s === "stale" ? norunNow(g) : null;
  return n && norunHolds(n) && !norunRetry(T, g, n) ? { s: "norun", norun: n } : c;
}
// A group's run that couldn't run, if it's the latest of its runs (a pass or a failure clears it; a
// merge of two machines' writes can keep both).
export function norunNow(g: Group): CiNorun | null {
  const ci = g.ci, n = ci?.norun;
  return n && (!ci!.passed || n.at >= ci!.passed.at) && (!ci!.failed || n.at >= ci!.failed.at) ? n : null;
}
// One that keeps CI from running again: a step out of time or killed (its next try costs its whole
// time limit again), or one not run twice in a row for the same reason (the first is given back
// and tried again after the lane's wait, as the condition may be gone by then).
const norunHolds = (n: CiNorun) => n.kind !== "unmet" || n.n >= 2;
// What makes a run that couldn't run worth trying again ("" if nothing yet): a retry asked for, a
// step's command changed, a unit of the group done or a change from outside since the run started,
// or time: an hour for a condition unmet (it's the machine's, and may be gone), and for a step out
// of time or killed, 6 hours once main has moved, as for a failure.
function norunRetry(T: State, g: Group, n: CiNorun) {
  if (n.retry === n.at) return "a retry was asked for";
  if (cmdsChanged(T, g, n.cmds).length) return "a step's command changed";
  const since = n.ran || n.at;
  if ([...ciUnits(T, g), ...sharedFixes(T, g)].some((u) => derive(T, u).s === "done" && u.record!.at > since && u.record!.evidence !== PASS_SETTLED)) return "a unit finished since";
  if (touchedSince(g.ci!.touched, { at: since, commit: n.commit })) return "a change outside the group since";
  const age = Date.now() - Date.parse(n.at);
  if (n.kind === "unmet") return age >= UNMET_RETRY_MS ? "an hour passed" : "";
  const head = codeHead();
  return head && !(n.commit && head.startsWith(n.commit)) && age >= CI_RETRY_MS ? "main has moved" : "";
}
// The state by its runs with a result (and the one in progress).
function ciStateRun(T: State, g: Group): CiState {
  const ci = g.ci;
  if (!ci) return { s: "off" };
  const units = ciUnits(T, g);
  const r = ci.running;
  if (r && claimAlive(T, r)) return { s: "running", run: r };
  // A group's needs hold its CI as they hold its units (a gate in front of a module holds its publish).
  const held = (g.needs || []).filter((n) => { const x = T.byId.get(n); return !x || !SETTLED.has(derive(T, x).s); });
  if (held.length) return { s: "off", why: `it waits on ${held.map((n) => { const x = T.byId.get(n); return x ? name(x) : n; }).join(", ")}` };
  if (!units.some((u) => derive(T, u).s === "done")) return { s: "off", why: "nothing done yet" };
  if (!ciSteps(T, g).length) return { s: "off", why: (ci.steps || []).length ? "publishing is off, and it only publishes" : "no steps" };
  const memo = new Map<string, boolean>();
  const left = units.filter((u) => !nightDone(T, u, memo));
  const lost = r ? `its last run (session ${r.by}${r.host ? " on " + r.host : ""}) stopped without a result; ` : "";
  const every = ciEveryMs(T);
  // since: when the change it's for happened; null: due now (a retry, its ci-fix done).
  const go = (why: string, since: number | null): CiState => {
    if (!left.length) return { s: "due", why: lost + why, left };
    const at = since === null ? -Infinity : since + every;
    if (!ctx.LAST_CALL && every > 0 && Date.now() >= at) return { s: "due", why: `${lost}${why}${since === null ? "" : `, ${ago(since)} ago`}`, left };
    return { s: "stale", why: lost + why, left, at: ctx.LAST_CALL || every <= 0 ? Infinity : at };
  };
  // A failure counts until a later pass (a merge of two machines' writes can keep both).
  const f = ci.failed && (!ci.passed || ci.failed.at >= ci.passed.at) ? ci.failed : null;
  if (f) {
    const head = codeHead();
    // The retry names the failure it's for, so a newer failure merged in isn't retried.
    if (f.retry === f.at) return go("a retry was asked for", null);
    // A step's command changed since (the fix may be the command itself): tried again now.
    const changed = cmdsChanged(T, g, f.cmds);
    if (changed.length) return go(`the command of its ${changed.join(", ")} step${changed.length > 1 ? "s" : ""} changed since it failed`, null);
    // A unit finished since (its ci-fix, say): try again now, not in 6 hours. Times are to the
    // second, so the same second counts: a needless retry is cheaper than 6 hours broken.
    // (Known failing judged its ci-fix's done already: that one counts only if done again.)
    // Another group's ci-fix this group's failure joined (it lists the group in also) counts as its own.
    // Its fix in flight (a session on it, or finished and not on main yet): CI waits for it to
    // land. Main hasn't got the fix, so a run now, for a unit done or a touch from outside, fails
    // the same way and runs again when the fix lands.
    if (fixInFlight(T, g)) return f.known ? { s: "known", failed: f, why: f.known } : { s: "broken", failed: f };
    const fixed = [...units, ...sharedFixes(T, g)].filter((u) => derive(T, u).s === "done" && u.record!.at >= f.at && !(f.known && u.tags?.includes("ci-fix") && u.record!.at <= f.at));
    // Its ci-fix, done, is what it waited for: that runs it again at once.
    if (fixed.some((u) => u.tags?.includes("ci-fix"))) return go(`${name(fixed.find((u) => u.tags?.includes("ci-fix"))!)} finished since it failed`, null);
    if (fixed.length) return go(`${fixed.length === 1 ? name(fixed[0]) : plural(fixed.length, "unit")} finished since it failed`, Math.min(...fixed.map((u) => Date.parse(u.record!.at))));
    // A change from outside the group since (shared code moved): tried again as for a unit of its own.
    const t = touchedSince(ci.touched, f, true);
    if (t) return go(`${touchText(t)} since it failed`, Date.parse(t.at));
    if (head && !(f.commit && head.startsWith(f.commit)) && Date.now() - Date.parse(f.at) >= CI_RETRY_MS) return go("main has moved since it failed", null);
    return f.known ? { s: "known", failed: f, why: f.known } : { s: "broken", failed: f };
  }
  const st = ciStaleWhy(T, g, units);
  if (!st.why) return { s: "passed" };
  // A group with no work left that only a shared change made stale waits ci_idle_every after its
  // last pass (or for last call), unless a unit of it waits on its CI, or nothing in the run's
  // scope can move tonight (the lanes would stop before last call without running it).
  const idle = ciIdleEveryMs(T);
  if (st.touch && !left.length && !ctx.LAST_CALL && idle !== null && !ciWaiter(T, g) && scopeMoves(T)) {
    const at = idle > 0 ? Math.max(st.since, Date.parse(ci.passed!.at) + idle) : Infinity;
    if (Date.now() < at) return { s: "stale", why: lost + st.why, left, at, idle: true };
    return { s: "due", why: `${lost}${st.why}, and ${ago(Date.parse(ci.passed!.at))} since it passed`, left };
  }
  return go(st.why, st.since);
}
// "2 h 10 min" since a time.
function ago(t: number) {
  const m = Math.max(0, Math.round((Date.now() - t) / 60e3));
  return m < 60 ? `${m} min` : `${Math.floor(m / 60)} h${m % 60 ? ` ${m % 60} min` : ""}`;
}
// Due CI that runs before any new unit of its group (or one working on its data), as long as a
// lane will run it: this one (a busy resource aside), or the machine it's pinned to or its data is
// leased to, or (with neither) another that can do its steps, while that machine's heartbeat is
// fresh. (A machine beats while its loop has claims, CI or leases there, so one whose lanes have
// sat idle half an hour reads as down: the units here go on, and it runs the CI at its next look.) A group's own ci-fix isn't held back (it's what a broken run waits for).
export function ciFirst(T: State, g: Group, c = ciState(T, g)) {
  if (c.s !== "due" || !c.left.length) return false;
  if (!ciHereWhy(T, g, { resources: false })) return true;
  const up = (h: string) => hostBeatAge(T, h) < ctx.STALE_MS;
  if (g.host) return g.host !== ctx.HOST && up(g.host);
  const dg = ciData(T, g), l = dg ? liveLease(T, dg) : null;
  if (l) return l.host !== ctx.HOST && up(l.host);
  const caps = [...new Set(ciPlan(T, g).flatMap((p) => p.caps))];
  if (!ctx.MCAPS.size) return true;
  return [...ctx.MCAPS].some(([h, m]) => h !== ctx.HOST && caps.every((x) => m.has(x)) && up(h));
}
export const short = (c: string | undefined) => (c ? c.slice(0, 8) : "?");
const iso = (t: number) => new Date(t).toISOString().replace(/\.\d+Z$/, "Z");
export function ciText(T: State, g: Group, c = ciState(T, g)): string {
  const p = g.ci?.passed;
  const last = p ? `; last passed ${short(p.commit)} at ${p.at}` : "";
  const cut = g.ci?.cut && (!p || g.ci.cut.at > p.at) && (!g.ci.failed || g.ci.cut.at > g.ci.failed.at) ? `; its last run was cut off (${cutText(g.ci.cut)})` : "";
  const work = (n: number) => `${plural(n, "unit")} still to ${ctx.LAST_CALL ? "land before last call ends" : "work tonight"}`;
  switch (c.s) {
    case "off": return `off${c.why ? ` (${c.why})` : ""}${last}`;
    case "passed": return `passed (${(p!.steps || []).join(", ") || "no steps"}) ${short(p!.commit)} at ${p!.at}`;
    case "stale":
      if (c.idle) return `stale: ${c.why}; no work left, so it waits for ${Number.isFinite(c.at) ? `${iso(c.at)} (ci_idle_every) or last call` : "last call (ci_idle_every 0)"}${cut}${last}`;
      return `stale: ${c.why}; ${work(c.left.length)}${Number.isFinite(c.at) ? `; due at ${iso(c.at)} if it still has work then` : ""}${cut}${last}`;
    case "due": return `due: ${c.why}${c.left.length ? `; it runs before the group's other new units (${work(c.left.length)})` : ""}${cut}${last}`;
    case "running": return `running (session ${c.run.by}${c.run.host ? " on " + c.run.host : ""} since ${c.run.at})${last}`;
    case "broken": {
      const fix = fixInFlight(T, g);
      if (fix) return `broken: ${expand(T, c.failed.evidence)} (at ${short(c.failed.commit)}, ${c.failed.at}). It runs again once ${name(fix)} (${LABEL[derive(T, fix).s]}) is on main, or now with \`just tracker ci-retry ${g.id}\`${last}`;
      return `broken: ${expand(T, c.failed.evidence)} (at ${short(c.failed.commit)}, ${c.failed.at}). It's tried again once main moves and 6 hours pass, when a unit of the group is done or a change outside it touches it, or now with \`just tracker ci-retry ${g.id}\`${last}`;
    }
    case "norun": return `couldn't run: ${norunText(T, c.norun)}. That says nothing of the group's work: nothing is filed, and it holds nothing. It's tried again when a unit of the group is done or a change outside it touches it, ${c.norun.kind === "unmet" ? "in an hour" : "once main moves and 6 hours pass"}, or now with \`just tracker ci-retry ${g.id}\`${last}`;
    case "known": return `known failing: ${c.why} (${expand(T, c.failed.evidence)}, at ${short(c.failed.commit)}, ${c.failed.at}). It holds nothing; it's tried again when a unit of the group is done, once main moves and 6 hours pass, or now with \`just tracker ci-retry ${g.id}\`${last}`;
  }
}
// "check ran out of time after 60 min (at 1a2b3c4d, 2026-…, on host; 2 runs in a row)".
const norunText = (T: State, n: CiNorun) => `${expand(T, n.why)} (${n.step}, at ${short(n.commit)}, ${n.at}${n.host ? ` on ${n.host}` : ""}${n.n > 1 ? `; ${n.n} runs in a row` : ""})`;
const cutText = (x: CiCut) => `${x.step ? `at ${x.step}, ` : ""}${x.why}; started ${x.at}${x.host ? ` on ${x.host}` : ""}`;

// What became of a group's CI since a time (the start of the night), for the morning summary
// and the view: passed, failed (on what), cut off, or never started (and why it was needed);
// null if it didn't need to run. The latest of its runs since then is the one that counts.
export type CiOutcome = { s: "passed" | "failed" | "norun" | "cut" | "running" | "never"; text: string };
export function ciOutcome(T: State, g: Group, since = 0): CiOutcome | null {
  const ci = g.ci;
  if (!ci) return null;
  const c = ciState(T, g);
  if (c.s === "running") return { s: "running", text: `running since ${c.run.at}${c.run.host ? ` on ${c.run.host}` : ""}` };
  const t = (x?: { at: string }) => (x && Date.parse(x.at) >= since ? Date.parse(x.at) : -1);
  // A run whose session is gone without a result (the machine went down) was cut off too.
  const lost = ci.running && !claimAlive(T, ci.running) ? { at: ci.running.at, by: ci.running.by, host: ci.running.host, why: "its lane stopped without a result" } : undefined;
  const runs = [["passed", ci.passed], ["failed", ci.failed], ["norun", ci.norun], ["cut", ci.cut], ["cut", lost]] as const;
  // (Times are to the second: in a tie the later in this list is the later record.)
  const [k, r] = runs.reduce((best, x) => (t(x[1]) >= t(best[1]) && t(x[1]) >= 0 ? x : best), runs[0]);
  if (t(r) >= 0) {
    const passed = k === "passed" ? `passed (${(ci.passed!.steps || []).join(", ")}) at ${short(ci.passed!.commit)}, ${ci.passed!.at}` : "";
    // (Due since that pass and not run: for the view, which looks at no night, it never started.
    // Stale isn't owed a run yet: that's still a pass, changed since.)
    if (k === "passed" && c.s === "due" && !since) return { s: "never", text: `never started since it came due: ${ciText(T, g, c)}` };
    if (k === "passed" && c.s !== "passed") return { s: "passed", text: `${passed}; since then ${ciText(T, g, c)}` };
    if (k === "passed") return { s: "passed", text: passed };
    if (k === "norun") return { s: "norun", text: `couldn't run (no verdict on its work; nothing filed): ${norunText(T, ci.norun!)}${c.s === "norun" ? "" : `; since then ${ciText(T, g, c)}`}` };
    if (k === "failed") return { s: "failed", text: `failed${ci.failed!.step ? ` on ${ci.failed!.step}` : ""}: ${expand(T, ci.failed!.evidence)} (${short(ci.failed!.commit)}, ${ci.failed!.at})${ci.failed!.known ? `; known failing: ${ci.failed!.known}` : ""}` };
    return { s: "cut", text: `cut off: ${cutText(r as CiCut)}` };
  }
  if (c.s === "off" || c.s === "passed") return null;
  if (c.s === "broken") return { s: "never", text: `never started: still broken from ${c.failed.at} (${expand(T, c.failed.evidence)}), and not retried yet` };
  if (c.s === "known") return { s: "never", text: `never started: known failing since ${c.failed.at} (${c.why}), and nothing has changed since` };
  if (c.s === "norun") return { s: "never", text: `never started: it couldn't run at ${c.norun.at} (${expand(T, c.norun.why)}), and nothing has changed since` };
  return { s: "never", text: `never started: ${ciText(T, g, c)}` };
}

// What the loop runs for a group's CI: each step's command (with {group} and the group's
// params filled in), the resources it uses (the run takes every step's as it starts), its time limit and retries, what a failure does ("unit": file
// <group>/ci-fix for the lanes; "owner": raise it to the owner, file nothing), and its share of
// the machine's memory budget ("mem", also its cap; else its past peaks, uncapped).
export const CI_STEP_KEYS = ["cmd", "publish", "uses", "caps", "timeout", "retries", "on_fail", "mem"];
export interface CiPlanStep {
  step: string;
  cmd: string;
  ships: boolean;
  uses: string[];
  caps: string[];
  timeout: number;
  retries: number;
  on_fail: "unit" | "owner";
  mem?: string;
}
export function ciPlan(T: State, g: Group): CiPlanStep[] {
  return ciSteps(T, g).map((s) => {
    const d = T.project.ci?.steps?.[s] || ({} as Partial<NonNullable<NonNullable<typeof T.project.ci>["steps"]>[string]>);
    const ships = !!shipsStep(T, s);
    return { step: s, cmd: fill(d.cmd || "", { ...(g.params || {}), group: g.id }), ships,
      uses: [...new Set([...(d.uses || []), ...(g.ci!.uses || [])])], caps: d.caps || [],
      timeout: d.timeout ?? 120, retries: d.retries ?? 1, on_fail: d.on_fail || (ships ? "owner" : "unit"), ...(d.mem ? { mem: d.mem } : {}) };
  });
}
// A hash of each step's command as the group runs it (its params filled in), kept with a pass.
export const ciCmds = (T: State, g: Group, steps: string[]) => Object.fromEntries(ciPlan(T, g).filter((p) => steps.includes(p.step))
  .map((p) => [p.step, crypto.createHash("sha1").update(p.cmd).digest("hex").slice(0, 12)]));
// The steps whose command differs from the hashes a pass or failure kept (none kept: none).
const cmdsChanged = (T: State, g: Group, was: Record<string, string> | undefined) => { const now_ = ciCmds(T, g, Object.keys(was || {})); return Object.keys(now_).filter((s) => now_[s] !== was![s]); };
// The machine a group's data is leased to, if it has data on the store.
export const ciData = (T: State, g: Group) => (hasStore(T) && g.data ? g.id : null);
// The resources a run takes as it starts: every one its steps use, each kept until the last step
// that uses it. A run never waits mid-way for one (24 Oct: a publish step waited up to an hour for
// the editor while its lane did nothing); it waits before its first step, and its lane takes other
// work meanwhile.
export const ciStartUses = (T: State, g: Group, plan = ciPlan(T, g)) => [...new Set(plan.flatMap((p) => p.uses))];
// Can this lane run g's CI? "" if so, else why not. With resources: false, busy resources and
// another session here working on the group don't count (CI waits for those).
function ciHereWhy(T: State, g: Group, { resources = true } = {}) {
  const { HOST, env } = ctx;
  if (g.host ? g.host !== HOST : env.FACTORY_HOST_ONLY) return `it runs on ${g.host || "another machine"}`;
  const plan = ciPlan(T, g);
  if (!plan.every((p) => capsOk(p))) return `its steps need ${[...new Set(plan.flatMap((p) => p.caps))].join(", ")}`;
  if (lockHeld("ci", g.id)) return "another lane here is running it";
  const dg = ciData(T, g);
  if (dg) {
    const l = liveLease(T, dg);
    if (l && l.host !== HOST) return `its data is leased by ${l.host}, which runs it`;
    if (refusedHere(dg)) return `its data on ${HOST} holds work the store never saw, and waits for someone to say which copy counts`;
    if (!l && (env.FACTORY_LEASES !== "1" || env.FACTORY_NO_NEW_LEASE === "1")) return env.FACTORY_LEASES === "1" ? "no room here for its data" : "its data isn't leased here (the loop runs CI)";
  }
  if (resources) { const busy = ciStartUses(T, g, plan).filter((r) => resourceBusy(T, r)); if (busy.length) return `waiting for ${busy.map((r) => resTitle(T, r)).join(" and ")}`; }
  // A session here working on the group has its outputs in work/ half-written: a step that reads
  // them (a drill) would fail on that, or the project's own guard would refuse it. CI waits for
  // the session to end. (A claim whose session is gone holds nothing: claimAlive.)
  const held = resources ? heldHere(T).get(g.id) : undefined;
  if (held?.length) return `waiting for ${held.map((u) => `${name(u)}, which session ${u.record!.by} here is working on`).join(" and ")}`;
  // So does a unit's work that's finished or under way and not on main yet: its outputs in the
  // copy here were made by code main hasn't got, and the steps run main's. CI waits for it to land.
  const flight = resources && dg ? unlandedHere(T, g.id) : [];
  if (flight.length) return `waiting for ${flight.map((u) => `${name(u)} (${LABEL[derive(T, u).s]})`).join(" and ")} to land: ${flight.length > 1 ? "their" : "its"} outputs are in the copy of its data here, made by code main hasn't got`;
  return "";
}
// The units whose outputs the store has marked in group gid's copy here as not on main yet
// (work/.store/groups/<g>.unmerged.<unit>, store.sh) and that are on their way there without the
// owner: waiting to land, in review, or in a session (one interrupted is the lanes' first pick).
// One stuck, parked or waiting on the owner holds nothing: CI would wait on the owner.
const IN_FLIGHT = new Set<Status>(["merging", "review", "doing", "interrupted"]);
function unlandedHere(T: State, gid: string) {
  const dir = path.join(ctx.ROOT, "work/.store/groups"), out: Unit[] = [];
  let names: string[] = [];
  try { names = fs.readdirSync(dir); } catch { return out; }
  for (const n of names) {
    if (!n.startsWith(`${gid}.unmerged.`)) continue;
    let who = "";
    try { who = fs.readFileSync(path.join(dir, n), "utf8").split("\t")[0].trim(); } catch { continue; }
    const u = T.byId.get(who);
    if (u && IN_FLIGHT.has(derive(T, u).s) && !out.includes(u)) out.push(u);
  }
  return out;
}
// How long a group's last run took (seconds), or null.
// (The longer of its last pass and last failure: a failure can end at the first step.)
export const lastSecs = (g: Group) => {
  const t = [g.ci!.passed?.secs, g.ci!.failed?.secs].filter((x): x is number => typeof x === "number");
  return t.length ? Math.max(...t) : null;
};

// Last call's hold on CI (#48, lesson 29). In last call a group's CI ran again each time shared
// work landed elsewhere (one night, 9 runs in 180 minutes, two groups three times each, and at
// the stop all five still due). Shared work is a unit of a group with no CI of its own (nor on
// a CI group's data): it reaches a group's CI only through the ci.affected hook, as it lands,
// and which groups it touches can't be told before. So while any is in flight anywhere (in a
// session, in review, waiting to land), due CI here waits for it, but only while the time left
// to the stop covers every run still to come here (each group due or stale here, by how long its
// last run took, one after another) and LC_SLACK besides; then it runs whatever is in flight. A
// group with no run time on record isn't held (nothing says one would fit). No hook, no hold:
// nothing landing outside a group makes its CI due. Meanwhile the lane starts no unit whose usual
// session runs past the hold (pick), so it's free when the CI runs. The loop gives the stop time
// in a timed last call (FACTORY_LAST_CALL_STOP; not in the owner's `fleet last-call`, which ends
// the night now: nothing is held there) and when its last call began (FACTORY_LAST_CALL_SINCE).
// It costs nothing per landing: it's read as the lane picks work.
const LC_SLACK_MS = 10 * 60e3;
const SHARED_FLIGHT = new Set<Status>(["doing", "review", "merging"]);
const hasCi = (T: State, id: string | null | undefined) => !!id && !!T.groupById.get(id)?.ci;
function sharedInFlight(T: State) {
  if (!T.project.ci?.affected) return [];
  return [...T.byId.values()].filter((u) => u.kind !== "gate" && !hasCi(T, T.groupOf.get(u.id)?.id) && !hasCi(T, dataGroup(T, u)) && SHARED_FLIGHT.has(derive(T, u).s));
}
// The hold now: until when (ms), and the work it waits for; null for none.
function lcHold(T: State): { until: number; flight: Unit[] } | null {
  const stop = Number(ctx.env.FACTORY_LAST_CALL_STOP) * 1000;
  if (!ctx.LAST_CALL || !(stop > 0)) return null;
  const flight = sharedInFlight(T);
  if (!flight.length) return null;
  const coming = scopeGroups(T).filter((g) => g.ci && ["due", "stale"].includes(ciState(T, g).s) && !ciHereWhy(T, g, { resources: false }));
  const until = stop - coming.reduce((n, g) => n + (lastSecs(g) ?? 0) * 1000, 0) - LC_SLACK_MS;
  return Date.now() < until ? { until, flight } : null;
}
// The due groups the hold keeps waiting: those with a run time on record that could run here.
// (CI that couldn't run here anyway isn't held: its why is its own.)
const heldOf = (T: State, due: Group[]) => due.filter((x) => lastSecs(x) !== null && !ciHereWhy(T, x, { resources: false }));
// Until when (epoch ms) due CI here waits for shared work in flight, or null: the lane starts no
// unit that would still be running then (pick).
export function ciHoldUntil(T: State): number | null {
  if (!ctx.LAST_CALL || !ctx.env.FACTORY_LAST_CALL_STOP) return null;
  const due = scopeGroups(T).filter((g) => g.ci && ciState(T, g).s === "due");
  const hold = due.length ? lcHold(T) : null;
  return hold && heldOf(T, due).length ? hold.until : null;
}
// Did g's CI run (to a pass, a failure or "couldn't run") in this lane's last call? Such a group's
// due CI goes after every one that hasn't: each group one run before any gets a second.
function ranInLastCall(g: Group) {
  const since = Number(ctx.env.FACTORY_LAST_CALL_SINCE) * 1000;
  if (!ctx.LAST_CALL || !(since > 0)) return false;
  return [g.ci?.passed?.at, g.ci?.failed?.at, g.ci?.norun?.at].some((at) => !!at && Date.parse(at) >= since);
}

export type CiPick =
  | { code: 0; group: Group }
  | { code: 1; wait: boolean; why: string; uses?: string[]; start?: string[] };
// Due CI this lane can run, best first: in last call, groups that haven't run in it yet; then
// groups leased here, then priority, order. In last call, not CI the hold above keeps waiting.
export function ciPick(T: State, groupFilter?: string): CiPick {
  const rank = (g: Group) => [ranInLastCall(g) ? 1 : 0, ciData(T, g) && liveLease(T, g.id)?.host === ctx.HOST ? 0 : 1, -(g.priority || 0), g.order ?? 0];
  const due = scopeGroups(T).filter((g) => g.ci && (!groupFilter || g.id === groupFilter) && ciState(T, g).s === "due")
    .sort((a, b) => { const A = rank(a), B = rank(b); for (let i = 0; i < A.length; i++) if (A[i] !== B[i]) return A[i] - B[i]; return 0; });
  // In last call, CI the hold keeps waiting.
  const hold = due.length ? lcHold(T) : null;
  const kept = hold ? heldOf(T, due) : [];
  const rest = due.filter((x) => !kept.includes(x));
  const g = rest.find((x) => !ciHereWhy(T, x));
  if (g) return { code: 0, group: g };
  const one = (u: Unit) => `${name(u)} ${LABEL[derive(T, u).s]}${u.record?.host ? ` on ${u.record.host}` : ""}`;
  const fl = hold?.flight ?? [];
  const heldWhy = kept.length ? `last call: CI of ${kept.map((x) => x.title).join(", ")} waits for shared work in flight to land (${fl.slice(0, 3).map(one).join(", ")}${fl.length > 3 ? ` and ${fl.length - 3} more` : ""}), to run once after it; until ${timeOf(new Date(hold!.until).toISOString())} at the latest, to fit before the stop` : "";
  const waits = rest.filter((x) => !ciHereWhy(T, x, { resources: false }));
  const why = [heldWhy, rest.length ? `CI due: ${rest.map((x) => `${x.title} (${ciHereWhy(T, x)})`).join("; ")}` : kept.length ? "" : "no CI due"].filter(Boolean).join("; ");
  // In last call a lane also waits for work in flight that will make CI due here once it lands.
  const soon = ctx.LAST_CALL ? scopeGroups(T).filter((x) => x.ci && (!groupFilter || x.id === groupFilter) && ciState(T, x).s === "stale" && !ciHereWhy(T, x, { resources: false })) : [];
  // It names that work, so whoever reads the wait can tell when nothing is landing it.
  const flight = (x: Group) => {
    const c = ciState(T, x), left = c.s === "stale" ? c.left : [];
    return `${x.title}: ${left.slice(0, 3).map(one).join(", ")}${left.length > 3 ? ` and ${left.length - 3} more` : ""}`;
  };
  if (soon.length) return { code: 1, wait: true, why: `${why}; last call: CI comes due here once work in flight lands (${soon.map(flight).join("; ")})` };
  // What due CI here waiting on a busy resource takes as it starts (start: no unit starts with one
  // meanwhile, so a free one isn't taken while the CI waits on another; CI waiting only on a
  // session here keeps nothing free), and which are busy (uses: a unit that gets one as it frees
  // gives way to the CI).
  const blocked = waits.map((x) => ciStartUses(T, x)).filter((u) => u.some((r) => resourceBusy(T, r)));
  const start = [...new Set(blocked.flat())];
  return { code: 1, wait: waits.length > 0 || kept.length > 0, why, uses: start.filter((r) => resourceBusy(T, r)), start };
}
export function ciRunRecord(T: State, g: Group) {
  const pid = claimPid();
  g.ci!.running = beatsHere(T, { commit: codeHead({ fresh: true }) || undefined, by: ctx.TAG, session: ctx.env.FACTORY_SESSION || ctx.env.CLAUDE_CODE_SESSION_ID || undefined, host: ctx.HOST, pid: pid || undefined, start: pid ? procStart(pid) || undefined : undefined, at: now() });
  T.dirty.add("group:" + g.id); log(T, "ci-start", null, `${g.title}: CI started (${ciSteps(T, g).join(", ")})`, { more: { group: g.id, steps: ciSteps(T, g) } });
}
// CI the loop runs at this machine and its leases: running here, or due and runnable here.
export const ciKeepsLease = (T: State, g: Group) => !!g.ci && ((!!g.ci.running && claimAlive(T, g.ci.running) && g.ci.running.host === ctx.HOST) || (ciState(T, g).s === "due" && !ciHereWhy(T, g, { resources: false })));

// A group's fix that's on its way to main (its own, or a shared one it's in): a session is on it,
// or it's finished and waiting to land or in review.
const FIX_FLIGHT = new Set<Status>(["doing", "review", "merging"]);
function fixInFlight(T: State, g: Group) {
  const own = T.byId.get(`${g.id}/ci-fix`);
  return [...(own && T.groupOf.get(own.id) === g ? [own] : []), ...sharedFixes(T, g)].find((u) => FIX_FLIGHT.has(derive(T, u).s));
}
// A group's CI failure that counts: none passed since.
const failing = (h: Group) => !!h.ci?.failed && (!h.ci.passed || h.ci.failed.at >= h.ci.passed.at);
// CI passed: an open or stuck <group>/ci-fix has nothing left to fix, so it's recorded done, dated
// to the pass (at) so it counts among what the pass covered and doesn't make CI stale again. One a
// live session is working on, or whose branch is landing, is left to that work; one parked or
// waiting on a question, to the owner; and a pass that didn't run the step that failed (steps)
// settles nothing. A shared fix (another group's that this one's failure joined, or this one's with
// others in also) is settled by the pass of the last group in it still failing: a pass says nothing
// of the others. Returns what it did, for ci-pass to say ("" if nothing).
export function ciFixPassed(T: State, g: Group, at: string, steps: string[]) {
  const step = g.ci!.failed?.step;
  if (step && !steps.includes(step)) return "";
  const own = T.byId.get(`${g.id}/ci-fix`);
  const out: string[] = [];
  for (const u of [...(own && T.groupOf.get(own.id) === g ? [own] : []), ...sharedFixes(T, g)]) {
    if (FIX_BUSY.includes(derive(T, u).s) || stillFailing(T, u, step, g)) continue;
    out.push(settle(T, u, at));
  }
  return out.join(" ");
}
// What a pass leaves a fix to: one live session's work, a branch landing, or the owner.
const FIX_BUSY: Status[] = ["done", "dropped", "merging", "review", "doing", "parked", "you"];
// Whether a group in fix u other than but (its own, and those in also) still fails on step (any step
// if it isn't known).
const stillFailing = (T: State, u: Unit, step: string | undefined, but?: Group) =>
  [T.groupOf.get(u.id), ...(u.also || []).map((id) => T.groupById.get(id))].some((h) => !!h && h !== but && failing(h) && (!step || h.ci!.failed!.step === step));
function settle(T: State, u: Unit, at: string) {
  u.record = { state: "done", by: ctx.TAG, at, evidence: PASS_SETTLED };
  touch(T, u); T._memo = null;
  log(T, "done", u.id, `${u.title}: done: CI passed since`);
  return `${name(u)} is done: CI passed since.`;
}
// One cause breaking CI in several groups (a shared file they all read) files one fix: a step
// failing on the same tested commit within SHARED_MS of another group's failure on that step joins
// that group's open ci-fix (its "also" lists the groups that joined, and its card gets each one's
// rows) instead of filing its own. The fix stays the first group's (its uses, its data lease); when
// it's done, each group in it comes due again. A group tested after main moved files its own.
const SHARED_MS = 30 * 60e3;
// A fix another group can still join: one not yet finished or set aside for the owner.
const JOINABLE = new Set<Status>(["ready", "waiting", "doing"]);
// The other groups' ci-fixes that list g: the shared fixes it's in.
export const sharedFixes = (T: State, g: Group) => T.groups.flatMap((h) => h.units.filter((u) => u.tags?.includes("ci-fix") && u.also?.includes(g.id) && T.groupOf.get(u.id) !== g));
// A shared fix's card: its own group's rows, then a paragraph per group that joined.
const JOINED = /\n\n(?=Also [^\n]*? \([^()\s]+\): its CI's )/;
const joinedBy = (x: string, gid: string) => x.startsWith("Also ") && x.includes(` (${gid}): its CI's `);
// g leaves shared fix u (its failure has another cause, or it fails another step now), and its rows
// go from the card. A fix left with no group failing its step is settled, as a pass would.
function leave(T: State, u: Unit, g: Group, step: string | undefined, why: string) {
  u.also = (u.also || []).filter((x) => x !== g.id);
  u.detail = (u.detail || "").split(JOINED).filter((x, i) => !i || !joinedBy(x, g.id)).join("\n\n");
  addNote(T, u, `${g.title} is out of this fix: ${why}.`); touch(T, u);
  log(T, "ci-split", u.id, `${u.title}: ${g.title} is out of it: ${why}`, { more: { group: g.id } });
  if (!FIX_BUSY.includes(derive(T, u).s) && !stillFailing(T, u, step)) settle(T, u, now());
}
// The open fix of another group whose failure was this one: the same step, on the same commit,
// SHARED_MS before at most.
function sharedFixFor(T: State, g: Group, step: string, commit: string | undefined) {
  if (!commit) return null;
  for (const h of T.groups) {
    if (h === g || !h.ci) continue;
    const f = h.ci.failed, u = T.byId.get(`${h.id}/ci-fix`);
    if (!f || !u || T.groupOf.get(u.id) !== h || f.known || f.step !== step || f.commit !== commit) continue;
    if (h.ci.passed && h.ci.passed.at > f.at) continue;
    if (Date.now() - Date.parse(f.at) > SHARED_MS || !JOINABLE.has(derive(T, u).s)) continue;
    return u;
  }
  return null;
}
// A step whose failure is the lanes' to fix (on_fail "unit") files <group>/ci-fix, or reopens a
// dropped one, unless it joins another group's fix for the same failure (above). One that fails
// again on the same step after its fix was done (was: the failure before this one, the one the fix
// was for; the fix its own or a shared one) marks the failure known failing, with the fix's last
// note as why, and files nothing: a CI failure a fix didn't cure isn't the end of the world, and it
// holds nothing. Another step failing after the fix starts a new cycle. Returns what happened, for
// the loop's log. A fix done after the run started (ran) wasn't in it: CI is tried again at once,
// for the fix. alone: file the group's own fix, joining none (ci-split).
export function ciFixUnit(T: State, g: Group, step: string, commit: string | undefined, evidence: string, logPath: string | null, was?: CiFail, ran?: string, { alone = false, host = ctx.HOST } = {}) {
  const HOST = host;
  // Failing another step now than the one a shared fix it's in is for: that fix isn't its any more
  // (the step it was for passed, or wasn't reached), and this failure is judged on its own.
  for (const x of sharedFixes(T, g)) if (!["done", "dropped"].includes(derive(T, x).s) && was?.step !== step) leave(T, x, g, was?.step, `its CI fails on ${step} now`);
  const plan = ciPlan(T, g).find((p) => p.step === step);
  if ((plan?.on_fail || "unit") !== "unit") return `Its ${step} step is the owner's to look at: no unit filed.`;
  const id = `${g.id}/ci-fix`;
  // A fix takes the failed step's resources (drill and check take none; publish the editor), set
  // afresh each time it's filed or reopened, so a resource a lane added for one fix doesn't stay on.
  const uses = (u: Unit) => { if (plan?.uses?.length) u.uses = [...plan.uses]; else delete u.uses; };
  const row = `CI's ${step} step failed on ${short(commit)} (${HOST}): ${evidence}${logPath ? ` The whole output is in ${logPath} on ${HOST}.` : ""}`;
  // 29 Oct: five groups' CI broke one by one on a change to shared code, and each fix patched its
  // own group only; one fix waited 90 minutes on a whole build it didn't need.
  // What a session with no context needs first: what changed since the step last passed. The
  // group's own units finished since, and the latest change from outside it (ci-touch: shared
  // code, with the range of main that made it).
  const p0 = g.ci!.passed;
  const since = p0 && (p0.steps || []).includes(step) ? (() => {
    const own = ciUnits(T, g).filter((u) => derive(T, u).s === "done" && (u.record!.at > p0.at || !(p0.done || []).includes(u.id)) && !u.tags?.includes("ci-fix"));
    const t = touchedSince(g.ci!.touched, p0, true);
    const parts = [own.length ? `${own.slice(0, 6).map((u) => name(u)).join(", ")}${own.length > 6 ? ` and ${own.length - 6} more` : ""} finished` : "", t ? touchText(t) : ""].filter(Boolean);
    return parts.length ? ` Since it last passed (at ${short(p0.commit)}): ${parts.join("; ")}.` : "";
  })() : "";
  const detail = `${row}${since} Find out why, fix it on your branch, run \`just check\`, and record this unit done. If the cause is in code other groups' builds share, fix it for every group it reaches, not only this one, and name them in the evidence. Rerun the failed step, not the whole build: CI runs again once it's done.`;
  // Filed or reopened for a new cycle: no other group is in it yet.
  // A shared fix done for the groups in it that haven't run since hands each its retry first, as
  // its done would have made it due at once (ciState) and reopening it takes that away.
  const fresh = (u: Unit) => {
    for (const hid of u.also || []) {
      const h = T.groupById.get(hid), hf = h?.ci?.failed;
      if (!h || h === g || !hf || !failing(h) || u.record?.state !== "done" || !(u.record.at >= hf.at)) continue;
      hf.retry = hf.at; T.dirty.add("group:" + h.id);
      log(T, "ci-retry", null, `${h.title}: CI retried: ${u.title} was done for it, and is reopened for ${g.title}'s ${step}`, { more: { group: h.id } });
    }
    u.detail = detail; u.record = undefined; delete u.also; delete u.round; uses(u); touch(T, u);
  };
  let u = T.byId.get(id);
  const own = u && T.groupOf.get(u.id) === g ? u : undefined;
  const p = g.ci!.passed;
  // The failure the fix was done for: one on this step, since the last pass, and before the fix was
  // done (or already known failing: its fix judged). Anything else is a fix for something else.
  const forThis = (x: Unit) => !!was && was.step === step && (!p || was.at >= p.at) && (!!was.known || (!!x.record?.at && was.at <= x.record.at));
  // The fixes this failure could follow: its own (unless that one's cycle ended with a pass since:
  // the same second counts, as ciFixPassed dates the fix it settles to the pass) and shared ones.
  const ended = (x: Unit) => !!p && !!x.record?.at && p.at >= x.record.at;
  const fixes = [...(own && derive(T, own).s !== "dropped" && !ended(own) ? [own] : []), ...sharedFixes(T, g).filter((x) => !ended(x))];
  const doneFix = (pred: (x: Unit) => boolean) => fixes.find((x) => derive(T, x).s === "done" && pred(x));
  const late = ran ? doneFix((x) => !!x.record?.at && x.record.at > ran) : undefined;
  if (late) {
    g.ci!.failed!.retry = g.ci!.failed!.at;
    log(T, "ci-retry", null, `${g.title}: CI retried: ${late.title} was done after the run started`, { more: { group: g.id } });
    return `${name(late)} was done after this run started, so the run didn't have it: CI runs again at once.`;
  }
  const cured = doneFix(forThis);
  if (cured) {
    const why = `${step} still fails after ${name(cured)}: ${lastNote(cured)}`;
    g.ci!.failed!.known = why;
    if (was?.known) return `${g.title}'s CI is still known failing (${why}).`;
    log(T, "ci-known", null, `${g.title}: CI known failing: ${why}`, { more: { group: g.id } });
    return `${name(cured)} was done and CI failed again on ${step}: ${g.title}'s CI is known failing now (${why}). It holds nothing, and runs again when a unit of the group is done or main moves.`;
  }
  // A fix still open for it, its own or one it's in: that one has it.
  const open = fixes.find((x) => !["done", "dropped"].includes(derive(T, x).s));
  if (open) {
    // (Its own rows anew; the rows of groups that joined it stay.)
    if (open === own) open.detail = [detail, ...(open.detail || "").split(JOINED).slice(1)].join("\n\n");
    addNote(T, open, `${open === own ? "" : `${g.title}: `}CI's ${step} step failed again on ${short(commit)}.`); touch(T, open);
    return `${name(open)} is open already (${sentence(T, open)}).`;
  }
  const shared = alone ? null : sharedFixFor(T, g, step, commit);
  if (shared) {
    const h = T.groupOf.get(shared.id)!;
    shared.also = [...new Set([...(shared.also || []), g.id])];
    shared.detail = `${shared.detail}\n\nAlso ${g.title} (${g.id}): its ${row} The same fix is meant to cure it: its CI runs again too once this unit is done. If its failure has another cause, \`just tracker ci-split ${g.id}\` gives it a fix of its own.`;
    // A session already on it read its card before this: a note says there's more.
    if (derive(T, shared).s === "doing") addNote(T, shared, `${g.title}'s CI failed the same way (${step} on ${short(commit)}): its rows are on the card, and this fix is to cure it too.`);
    touch(T, shared);
    log(T, "ci-fix-shared", shared.id, `${shared.title}: ${g.title}'s CI failed the same way (${step} on ${short(commit)}); added to this fix`, { more: { group: g.id } });
    return `${h.title}'s CI failed the same way on ${short(commit)} minutes ago: added to ${name(shared)}, not filing a fix of its own.`;
  }
  if (!u) {
    u = { id, title: `Fix ${g.title}'s CI`.length <= MAX_TITLE ? `Fix ${g.title}'s CI` : "Fix this group's CI", detail, check: "recorded", tags: ["ci-fix"] };
    uses(u);
    g.units.push(u); T.byId.set(id, u); T.groupOf.set(id, g); touch(T, u);
    log(T, "add-unit", id, `new unit: ${u.title} (CI's ${step} step failed)`);
    return `Filed ${name(u)} for the lanes.`;
  }
  fresh(u); log(T, "reopen", id, `${u.title}: back to ready: CI's ${step} step failed`);
  return `Reopened ${name(u)} for the lanes.`;
}
// ci-split: g leaves the shared fix it's in (its failure only looked like the others) and gets a
// fix of its own, for its current failure.
export function ciSplit(T: State, g: Group) {
  const f = g.ci?.failed;
  const from = sharedFixes(T, g).filter((u) => !["done", "dropped"].includes(derive(T, u).s));
  if (!from.length || !f?.step) return "";
  for (const u of from) leave(T, u, g, f.step, "its CI failure has another cause, with a fix of its own");
  return ciFixUnit(T, g, f.step, f.commit, f.evidence, f.log ?? null, undefined, undefined, { alone: true, host: f.host || ctx.HOST });
}
// What the fix's session said last: its latest note (notes are newest first), or what it recorded
// done with.
function lastNote(u: Unit) {
  const n = (u.notes || [])[0];
  const r = u.record?.evidence;
  return (n && (!r || !u.record?.at || n.at >= u.record.at) ? n.text : r) || "it left no note";
}
