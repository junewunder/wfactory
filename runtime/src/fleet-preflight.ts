// fleet preflight, and what fleet start prints before it starts a lane: the traps an overseer
// once found by hand before a night's start, each a line with the command that fixes it.
// - Group CI that's due for a group nobody works on any more (no unit done in --days, none
//   open): passing a gate had turned CI back on for 24 such groups, and every lane's queue would
//   have opened with their runs.
// - The head of each machine's queue, when its card says it needs the owner's hands: a unit only
//   the owner could do sat first in one machine's queue, for a lane to claim and give back.
// - A group's copy here holding work the store never saw, with nothing marking it worked on
//   (store-unseen.ts, the check a copy down refuses on): a copy down once replaced such work. The
//   check is against the copy's own stamp, which reads nothing but the copy here; only a group it
//   finds has the store's stamp read, to say which fix applies (store up while the store's copy is
//   still the one here, take --keep or --replace once it has moved on) and what a copy down would
//   do (refuse, or set the work aside). Other machines' copies aren't read.
// - The lanes held off (fleet off), which start refuses on.
// - A group's data held by hand (store hold), on any machine: its lease never goes stale, so a hold
//   left over from a sweep or a sprint that has ended keeps the group's units from every lane.
// A finding stops nothing (fleet start --strict refuses on one) and wakes nobody: it's printed.
// A resource a machine lacks isn't checked: the tracker never offers a machine a unit or CI
// needing a capability (caps) it doesn't have, and resources (uses) aren't kept per machine.
import fs from "node:fs";
import { ctx, makeContext, setContext } from "../../tracker/src/ctx.ts";
import { load } from "../../tracker/src/store.ts";
import { derive, scopeGroups } from "../../tracker/src/status.ts";
import { ciState, ciUnits } from "../../tracker/src/ci.ts";
import type { State } from "../../tracker/src/types.ts";
import { lanesOff, trWait } from "./tr.ts";
import { profileFile } from "./profile.ts";
import { groupsHere, localStamp, workedOn } from "./store-local.ts";
import { unseen } from "./store-unseen.ts";
import { code, listed, remoteStamp, rsync } from "./store-remote.ts";
import type { Data } from "./store-util.ts";
import { host, ymdHm } from "./sys.ts";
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
// origin's), and the context it was loaded in put back after. A state that can't be loaded is a
// finding of its own: the checks that read it didn't run.
function withState<R>(fn: (T: State) => R, failed: Finding[]): R | null {
  const was = ctx;
  try {
    let T: State;
    try { setContext(makeContext(process.env, "preflight")); T = load(); } catch (e) {
      if (!failed.some((x) => x.what.startsWith("the tracker's state couldn't be read")))
        failed.push({ what: `the tracker's state couldn't be read here (${(e as Error)?.message ?? e}), so the group CI and queue checks didn't run`, fix: "`just tracker lint` says what's wrong with it" });
      return null;
    }
    return fn(T);
  } finally { setContext(was); }
}

// Groups whose CI is due though none of the units it covers (ciUnits: the group's own, and other
// groups' working on its data) was done in the last `days` days, and none is open (anything but
// done, dropped or parked). (Stale CI isn't one: it waits on such a unit still open.)
export function idleCi(T: State, days: number, now = Date.now()): { id: string; title: string }[] {
  return scopeGroups(T).filter((g) => {
    if (!g.ci || ciState(T, g).s !== "due") return false;
    const units = ciUnits(T, g);
    const open = units.some((u) => !["done", "dropped", "parked"].includes(derive(T, u).s));
    const done = units.some((u) => derive(T, u).s === "done" && now - Date.parse(u.record?.at ?? "") < days * DAY);
    return !open && !done;
  }).map((g) => ({ id: g.id, title: g.title }));
}

// The words that name the owner: "the owner", and the profile's Name (and its first word) and
// "Address me as".
export function ownerWords(env: NodeJS.ProcessEnv = process.env): string[] {
  let text = "";
  try { text = fs.readFileSync(profileFile(env), "utf8"); } catch { /* no profile: "the owner" alone */ }
  const field = (k: string) => [...text.matchAll(new RegExp(`^- \\*\\*${k}:\\*\\*[ \\t]*(.+)$`, "gim"))].map((m) => m[1].trim()).filter((v) => v && !v.startsWith("<fill"));
  const name = field("Name"), first = name.map((v) => v.split(/\s+/)[0]).filter((v) => v.length > 2 && !/^(the|my|mr|ms|mrs|dr)$/i.test(v));
  return [...new Set(["the owner", ...name, ...first, ...field("Address me as")])];
}
const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
// Whether a card's text says only the owner can do it: "needs the owner's hands", "needs <name>",
// "only <name> can" (not "doesn't need the owner's hands", "no longer needs the owner").
export function needsOwner(text: string, words: string[]): boolean {
  const w = `(?:${words.map(esc).join("|")})`, not = "(?<!(?:n't|not|never|no longer|no) )";
  return new RegExp(`${not}need(?:s|ed)? ${w}(?:'s|’s) hands\\b|(?<!(?:n't|not|never|no longer|no) need(?:s|ed)? )(?<!without )\\b${w}(?:'s|’s) hands\\b|${not}\\bneeds ${w}\\b|\\bonly ${w} can\\b`, "i").test(text);
}

// The leases held by hand (store hold), every machine's: each a finding naming the group, who holds
// it and since when, and the command that gives it back, run on the machine that holds it. (As
// fleet on's warning says it: the holding machine's own lanes work under the lease; it's every
// other machine it keeps off, and the work in it off the store.)
export function heldByHand(T: State, me = host()): Finding[] {
  return T.leases.filter((l) => l.hold).map((l) => {
    const t = T.groupById.get(l.id)?.title, name = t && t !== l.id ? `${t} (${l.id})` : l.id;
    const since = Date.parse(l.hold!.at), mine = l.host === me;
    const unsent = mine && fs.existsSync(`work/.store/groups/${l.id}.unsent`);
    return {
      what: `${name}'s data is held by hand on ${l.host} (by ${l.hold!.by || "a session"}${Number.isNaN(since) ? "" : `, since ${ymdHm(new Date(since))}`})${unsent ? ", and its copy here isn't on the store yet" : ""}, so no other machine works on it until it's given back`,
      fix: `\`just store give ${l.id}\`${mine ? "" : ` on ${l.host}`} copies its data back and gives the lease back`,
    };
  });
}

// What's at the head of each machine's queue (of those named), and the heads that need the owner:
// its first unit, also when due CI goes before it.
function heads(ms: string[]): { lines: string[]; findings: Finding[] } {
  const r = tracker(["queue", "--json", "-n", "1"]);
  let qs: Queue[] = [];
  try { qs = (JSON.parse(r.out) as { machines: Queue[] }).machines; } catch { return { lines: [], findings: [] }; }
  const words = ownerWords();
  const lines: string[] = [], findings: Finding[] = [];
  withState((T) => {
    for (const q of qs.filter((x) => ms.includes(x.host))) {
      const h = q.next[0], ci = q.ci ? `${q.ci.title}'s CI (${q.ci.group})` : "";
      if (!h) { lines.push(`${q.host}: ${ci ? `${ci}, then ` : ""}${q.idle || "nothing workable"}`); continue; }
      lines.push(`${q.host}: ${ci ? `${ci}, then ` : ""}${h.title} (${h.id})`);
      const u = T.byId.get(h.id);
      if (u && needsOwner(`${u.title}\n${u.detail ?? ""}`, words))
        findings.push({ what: `the first unit ${q.host}'s lanes would take, ${h.title} (${h.id}), says it needs the owner`, fix: `\`just tracker block ${h.id} --why "needs the owner's hands"\`` });
    }
  }, findings);
  return { lines, findings };
}

// The groups whose copy here holds work the store never saw, with nothing marking it worked on.
function unseenHere(): Finding[] {
  const out: Finding[] = [];
  for (const g of groupsHere()) {
    if (workedOn(g)) continue;
    const r = tracker(["data", g]);
    let d: Data;
    try { d = JSON.parse(r.out) as Data; } catch { continue; }
    const ls = localStamp(g), un = unseen(g, d, ls);
    if (!un) continue;
    const what = `${g}'s copy here holds ${plural(un.files, "file")} the store never saw, and nothing marks it worked on (the newest, ${un.newest}, from ${ymdHm(new Date(un.at))})`;
    const up = `\`just tracker lease take ${g}\` (unless this machine holds it already), then \`just store up ${g} by-hand\` sends it`;
    const take = `\`just store take ${g} --new --keep\` if the work counts, \`just store take ${g} --new --replace\` if the store's copy does (the work is kept aside)`;
    const rs = remoteStamp(d.remote, g);
    if (rs === null) { out.push({ what: `${what}; the store can't be reached to say whether its copy has moved on`, fix: `${up}, while the store's copy is still the one here; once it has moved on, ${take}` }); continue; }
    if (rs === ls) { out.push({ what: `${what}; the store's copy is still the one here, so nothing has replaced it yet, and nothing will send it`, fix: up }); continue; }
    // As the copy down judges it: against the store's stamp, over the paths the store holds.
    const x = rsync(["--list-only", "--protect-args", `${d.remote}/groups/${g}/`], { err: "ignore" });
    const there = code(x) === 0 || code(x) === 23 ? x.stdout : null;
    const has = (name: string) => there === null || listed(there, name);
    if (!unseen(g, d, ls, has)) continue;   // all of it in paths a copy down leaves alone
    const refused = unseen(g, d, rs, has);
    out.push({ what: `${what}; the store's copy has moved on since, so a copy down here would ${refused ? "refuse over it, and its lane give its unit back" : "set it aside (kept, as a set to check)"}`, fix: take });
  }
  return out;
}

// Every finding, for the queues of the machines named (hold: the lanes-off hold too, which fleet
// start has refused on already); and what each of those queues starts with.
export function preflight(ms: string[], { days = IDLE_DAYS, hold = true } = {}): { findings: Finding[]; heads: string[] } {
  const findings: Finding[] = [];
  const off = hold ? lanesOff((a) => tracker(a)) : "";
  if (off) findings.push({ what: off, fix: "`just fleet on`" });
  findings.push(...(withState((T) => heldByHand(T), findings) ?? []));
  const idle = withState((T) => idleCi(T, days), findings) ?? [];
  if (idle.length) {
    const shown = idle.slice(0, 8).map((g) => `${g.title} (${g.id})`).join(", ") + (idle.length > 8 ? `, and ${idle.length - 8} more` : "");
    findings.push({
      what: `${idle.length === 1 ? "1 group's" : `${idle.length} groups'`} CI is due, though none of ${idle.length === 1 ? "its" : "their"} units was done in ${plural(days, "day")} or is open, so lanes would run ${idle.length === 1 ? "it" : "them"} first: ${shown}`,
      fix: idle.length === 1 ? `\`just tracker edit-group ${idle[0].id} --ci none\`` : `\`just tracker edit-group <group> --ci none\` for each of ${idle.map((g) => g.id).join(" ")}`,
    });
  }
  const h = heads(ms);
  findings.push(...h.findings, ...unseenHere());
  return { findings, heads: h.lines };
}

const show = (x: Finding) => `pre-flight: ${x.what}. Fix: ${x.fix}`;

// fleet preflight [<machine>…] [--days N] [--strict]: every finding, and what the queue of each
// machine named starts with (none named: each one with lanes). Exit 0; with --strict, 1 on a finding.
export function preflightCmd(f: Fleet, args: string[]): number {
  let days = IDLE_DAYS;
  const strict = args.includes("--strict");
  args = args.filter((a) => a !== "--strict");
  const i = args.indexOf("--days");
  if (i >= 0) {
    if (!/^[0-9]+$/.test(args[i + 1] ?? "")) { console.error(`fleet: --days needs a number of days (got '${args[i + 1] ?? ""}')`); return 2; }
    days = Number(args[i + 1]); args = [...args.slice(0, i), ...args.slice(i + 2)];
  }
  const { ms, rest } = f.takeMachines(args, f.NAMES.filter((m) => f.lanes(m) > 0));
  if (rest.length) { console.error(`fleet: no machine ${rest[0]} in docs/machines.md (${f.NAMES.join(" ")})`); return 2; }
  const p = preflight(ms, { days });
  for (const x of p.findings) say(show(x));
  if (!p.findings.length) say("pre-flight: none of the known traps found");
  if (p.heads.length) { say("each machine's queue starts with:"); for (const l of p.heads) say(`  ${l}`); }
  return strict && p.findings.length ? 1 : 0;
}

// For fleet start: print the findings for the machines it starts lanes on (want: its --lanes N),
// before any lane. With --strict (taken out of the options passed on), a finding refuses the
// start: 2. Else the options left.
export function startPreflight(f: Fleet, ms: string[], want: number | null, rest: string[]): string[] | number {
  const strict = rest.includes("--strict");
  const p = preflight(ms.filter((m) => (want ?? f.lanes(m)) > 0), { hold: false });
  for (const x of p.findings) say(show(x));
  if (strict && p.findings.length) { console.error(`fleet: not started: ${plural(p.findings.length, "pre-flight finding")} (--strict)`); return 2; }
  return rest.filter((a) => a !== "--strict");
}
