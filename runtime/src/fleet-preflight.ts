// fleet preflight, and what fleet start prints before it starts a lane: the traps an overseer
// once found by hand before a night's start, each a line with the command that fixes it.
// - Group CI that's due for a group nobody works on any more (no unit done in --days, none
//   open): passing a gate had turned CI back on for 24 such groups, and every lane's queue would
//   have opened with their runs.
// - The head of each machine's queue, when its card says it needs the owner's hands: a unit only
//   the owner could do sat first in one machine's queue, for a lane to claim and give back.
// - A group's copy here holding work the store never saw, with nothing marking it worked on
//   (store-unseen.ts, the check a copy down refuses on): a copy down once replaced such work.
// - The lanes held off (fleet off), which start refuses on.
// A finding stops nothing (fleet start --strict refuses on one) and wakes nobody: it's printed.
// A resource a machine lacks isn't checked: the tracker never offers a machine a unit or CI
// needing a capability (caps) it doesn't have, and resources (uses) aren't kept per machine.
import fs from "node:fs";
import { ctx, makeContext, setContext } from "../../tracker/src/ctx.ts";
import { load } from "../../tracker/src/store.ts";
import { derive, scopeGroups } from "../../tracker/src/status.ts";
import { ciState } from "../../tracker/src/ci.ts";
import type { State } from "../../tracker/src/types.ts";
import { lanesOff, trWait } from "./tr.ts";
import { profileFile } from "./profile.ts";
import { groupsHere, localStamp, workedOn } from "./store-local.ts";
import { unseen } from "./store-unseen.ts";
import { data } from "./store-tracker.ts";
import { ymdHm } from "./sys.ts";
import { say } from "./fleet-util.ts";
import type { Fleet } from "./fleet-ctx.ts";

// One trap: what it is, and what fixes it (its commands in backticks).
export interface Finding { what: string; fix: string }
// A machine's queue as `tracker queue --json` gives it: its CI first, else its units.
interface Queue { host: string; ci: { group: string; title: string } | null; next: { id: string; title: string }[]; idle?: string }

// Days a group's CI may go on running with no unit of it done or open.
export const IDLE_DAYS = 14;
const DAY = 86400e3;
const plural = (n: number, w: string) => `${n} ${w}${n === 1 ? "" : "s"}`;
const tracker = (a: string[]) => trWait(a, (m) => console.error(`fleet: ${m}`));

// The tracker's state, loaded in this process (after a tracker command has brought it up to
// origin's), and the context it was loaded in put back after.
function withState<R>(fn: (T: State) => R): R | null {
  const was = ctx;
  try { setContext(makeContext(process.env, "preflight")); return fn(load()); } catch { return null; } finally { setContext(was); }
}

// Groups whose CI is due though none of their units was done in the last `days` days, and none is
// open (anything but done, dropped or parked).
export function idleCi(T: State, days: number, now = Date.now()): { id: string; title: string }[] {
  return scopeGroups(T).filter((g) => {
    if (!g.ci || ciState(T, g).s !== "due") return false;
    const units = g.units.filter((u) => u.kind !== "gate");
    const open = units.some((u) => !["done", "dropped", "parked"].includes(derive(T, u).s));
    const done = units.some((u) => derive(T, u).s === "done" && now - Date.parse(u.record?.at ?? "") < days * DAY);
    return !open && !done;
  }).map((g) => ({ id: g.id, title: g.title }));
}

// The words that name the owner: "the owner", and the profile's Name and "Address me as".
export function ownerWords(env: NodeJS.ProcessEnv = process.env): string[] {
  let text = "";
  try { text = fs.readFileSync(profileFile(env), "utf8"); } catch { /* no profile: "the owner" alone */ }
  const named = [...text.matchAll(/^- \*\*(?:Name|Address me as):\*\*[ \t]*(.+)$/gim)].map((m) => m[1].trim()).filter((v) => v && !v.startsWith("<fill"));
  return [...new Set(["the owner", ...named, ...named.map((v) => v.split(/\s+/)[0])])];
}
const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
// Whether a card's text says only the owner can do it: "needs the owner's hands", "needs <name>",
// "only <name> can".
export function needsOwner(text: string, words: string[]): boolean {
  const w = `(?:${words.map(esc).join("|")})`;
  return new RegExp(`\\b${w}(?:'s|’s) hands\\b|\\bneeds ${w}\\b|\\bonly ${w} can\\b`, "i").test(text);
}

// What's at the head of each machine's queue (of those named), and the heads that need the owner.
function heads(ms: string[]): { lines: string[]; findings: Finding[] } {
  const r = tracker(["queue", "--json", "-n", "1"]);
  let qs: Queue[] = [];
  try { qs = (JSON.parse(r.out) as { machines: Queue[] }).machines; } catch { return { lines: [], findings: [] }; }
  const words = ownerWords();
  const lines: string[] = [], findings: Finding[] = [];
  withState((T) => {
    for (const q of qs.filter((x) => ms.includes(x.host))) {
      if (q.ci) { lines.push(`${q.host}: ${q.ci.title}'s CI (${q.ci.group})`); continue; }
      const h = q.next[0];
      if (!h) { lines.push(`${q.host}: ${q.idle || "nothing workable"}`); continue; }
      lines.push(`${q.host}: ${h.title} (${h.id})`);
      const u = T.byId.get(h.id);
      if (u && needsOwner(`${u.title}\n${u.detail ?? ""}`, words))
        findings.push({ what: `the first unit ${q.host}'s lanes would take, ${h.title} (${h.id}), says it needs the owner`, fix: `\`just tracker block ${h.id} --why "needs the owner's hands"\`` });
    }
  });
  return { lines, findings };
}

// The groups whose copy here holds work the store never saw, with nothing marking it worked on.
function unseenHere(): Finding[] {
  const out: Finding[] = [];
  for (const g of groupsHere()) {
    if (workedOn(g)) continue;
    const d = data([g], true);
    if (!d) continue;
    const un = unseen(g, d, localStamp(g));
    if (un) out.push({
      what: `${g}'s copy here holds ${plural(un.files, "file")} the store never saw, and nothing marks it worked on (the newest, ${un.newest}, from ${ymdHm(new Date(un.at))}): a copy down would refuse, or a by-hand one replace it`,
      fix: `\`just store take ${g} --new --keep\` if the work counts, \`just store take ${g} --new --replace\` if the store's copy does (the work is kept aside)`,
    });
  }
  return out;
}

// Every finding, for the machines named; with heads, what each one's queue starts with too.
export function preflight(f: Fleet, ms: string[], days = IDLE_DAYS): { findings: Finding[]; heads: string[] } {
  const findings: Finding[] = [];
  const off = lanesOff((a) => tracker(a));
  if (off) findings.push({ what: off, fix: "`just fleet on`" });
  const idle = withState((T) => idleCi(T, days)) ?? [];
  if (idle.length) {
    const shown = idle.slice(0, 8).map((g) => `${g.title} (${g.id})`).join(", ") + (idle.length > 8 ? `, and ${idle.length - 8} more` : "");
    findings.push({
      what: `${idle.length === 1 ? "1 group's" : `${idle.length} groups'`} CI is due, though none of ${idle.length === 1 ? "its" : "their"} units was done in ${plural(days, "day")} or is open, so lanes would run ${idle.length === 1 ? "it" : "them"} first: ${shown}`,
      fix: idle.length === 1 ? `\`just tracker edit-group ${idle[0].id} --ci none\`` : `\`just tracker edit-group <group> --ci none\` for each of ${idle.map((g) => g.id).join(" ")}`,
    });
  }
  const h = heads(ms.filter((m) => f.lanes(m) > 0));
  findings.push(...h.findings, ...unseenHere());
  return { findings, heads: h.lines };
}

const show = (x: Finding) => `pre-flight: ${x.what}. Fix: ${x.fix}`;

// fleet preflight [<machine>…] [--days N]: every finding, and what each machine's queue starts
// with. Exit 0 with none, 1 with any.
export function preflightCmd(f: Fleet, args: string[]): number {
  let days = IDLE_DAYS;
  const i = args.indexOf("--days");
  if (i >= 0) {
    if (!/^[0-9]+$/.test(args[i + 1] ?? "")) { console.error(`fleet: --days needs a number of days (got '${args[i + 1] ?? ""}')`); return 2; }
    days = Number(args[i + 1]); args = [...args.slice(0, i), ...args.slice(i + 2)];
  }
  const { ms, rest } = f.takeMachines(args, f.NAMES);
  if (rest.length) { console.error(`fleet: no machine ${rest[0]} in docs/machines.md (${f.NAMES.join(" ")})`); return 2; }
  const p = preflight(f, ms, days);
  for (const x of p.findings) say(show(x));
  if (!p.findings.length) say("pre-flight: none of the known traps found");
  if (p.heads.length) { say("each machine's queue starts with:"); for (const l of p.heads) say(`  ${l}`); }
  return p.findings.length ? 1 : 0;
}

// For fleet start: print the findings for the machines it starts, before any lane. With --strict
// (taken out of the options passed on), a finding refuses the start: 2. Else the options left.
export function startPreflight(f: Fleet, ms: string[], rest: string[]): string[] | number {
  const strict = rest.includes("--strict");
  const p = preflight(f, ms);
  for (const x of p.findings) say(show(x));
  if (strict && p.findings.length) { console.error(`fleet: not started: ${plural(p.findings.length, "pre-flight finding")} (--strict)`); return 2; }
  return rest.filter((a) => a !== "--strict");
}
