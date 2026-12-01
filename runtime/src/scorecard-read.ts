// The scorecard's records, read as they are (scorecard.ts): the tracker's log, once; this
// machine's lanes' run index and events (the checkout's runs/, each <checkout>-lane<N>/runs/
// beside it, and those of the clones removed since, which the removal moved to the checkout's
// runs/removed-clones/<clone>-<when>/: fleet-scripts.ts, DROP_CLONE); each session's transcript
// beside its row (runs/<started>-<tag>.jsonl), for when the session itself ended, and each landing
// review's (runs/review/<when>-<unit>/review.jsonl: review.ts), for what it cost, which a removed
// clone's records don't keep; the heavy-job history in
// the machine's wfactory state folder; and the tracker's project and groups. Nothing is written and nothing is asked of another process
// beyond git naming the checkout's origin, as the tracker does to find its state. A line or row
// these readers don't understand goes to `unknown`, named, never dropped.
import fs from "node:fs";
import path from "node:path";
import { makeContext } from "../../tracker/src/ctx.ts";
import type { LogEntry } from "../../tracker/src/types.ts";
import { EVENTS_PROBLEM, EVENTS_SUMMARY, EVENTS_WAKE } from "./fleet-help.ts";
import { REMOVED } from "./fleet-scripts.ts";
import { jobsHome } from "./heavy.ts";
import { host as hostOf } from "./sys.ts";

// One row of a lane's runs/index.tsv: a session, or a group's CI run (ci). started is epoch
// seconds; end is started plus its whole minutes. own: a session's own seconds, from its start to
// its transcript's last line (what the loop did after it, landing its branch, is the rest of the
// row's minutes); null without a transcript that says. Read when first asked for, so a card for
// a period reads only that period's transcripts. removed: a removed clone's row, kept without its
// transcripts or its reviews'.
export interface Row { lane: string; started: number; end: number; tag: string; unit: string; title: string; result: string; cost: number | null; minutes: number; ci: boolean; own: number | null; removed: boolean }
// One run of the landing review on a lane here (runs/review/<when>-<unit>/): when it started
// (epoch seconds), the unit as its folder names it, and what it cost (null: its transcript has no
// result), read when first asked for.
export interface Review { lane: string; started: number; unit: string; cost: number | null }
// One line of a lane's runs/events.log: t is epoch seconds (the minute it names), unit its sixth
// field if it has one.
export interface Ev { lane: string; t: number; kind: string; msg: string; unit: string }
export interface Unknown { where: string; what: string }
export interface Group { id: string; title: string; params: Record<string, unknown> }
export interface Records {
  host: string;
  root: string;            // the checkout the lanes are clones of
  lanes: string[];         // their labels, as `just runs` shows them: checkout, lane1, …
  log: LogEntry[];
  rows: Row[];
  reviews: Review[];
  events: Ev[];
  history: Record<string, { secs?: number[] }>;
  ciSteps: Record<string, { cmd?: string }>;
  groups: Group[];
  running: Set<string>;    // the tags of the sessions running in a lane here now (no row yet)
  unknown: Unknown[];
  logAge: number | null;   // seconds since the copy of main's log was fetched; null: the checkout's own
}

// Every command the tracker writes to its log (tracker/src: log(T, "<cmd>", …)), and older ones
// still in logs (ci-lost; expect and expect-settle, the predictions, gone since). A test keeps the list whole.
export const LOG_CMDS = new Set(`add add-group add-unit answer aside-set ask block check check-ready checked-in ci-fail ci-fix-shared
  ci-known ci-norun ci-pass ci-retry ci-split ci-start ci-touch ci-unclaim claim decide done drop edit edit-group expect expect-settle focus
  landing lanes lanes-stopped lease merged note overrule overseer park pass project prune priority publish rebuilt release rename reopen review settle sync
  template unclaim unpark withdraw ci-lost`.split(/\s+/));
// Every kind of event the lanes and daemons write (EVENTS_* in fleet-help.ts and the kinds no tier
// names), and older ones (store-aside-unfiled: from when a unit was filed to sort a set-aside copy;
// review-skipped: from when a branch whose review gave no verdict landed unreviewed).
// A project's own kinds (tracker/project.json "events") count too.
export const EVENT_KINDS = new Set([...EVENTS_WAKE, ...EVENTS_SUMMARY, ...EVENTS_PROBLEM,
  ..."overlong review-skipped store-aside-unfiled store-empty store-moved store-seeded store-unseen store-up-retried usage-stop".split(" ")]);

const read = (f: string): string | null => { try { return fs.readFileSync(f, "utf8"); } catch { return null; } };
// A transcript's last result line (the CLI's stream-json: total_cost_usd is the whole run's), read
// from the file's end, and when it was written: the line's written_at if it has one, else the file's
// last change. null: no transcript, or no result in it. The end first (a result line is a few
// kilobytes), then more of the file, then all of it.
export function lastResult(f: string): { res: Record<string, unknown>; at: number } | null {
  let fd: number;
  try { fd = fs.openSync(f, "r"); } catch { return null; }
  try {
    const st = fs.fstatSync(fd);
    const find = (from: number) => {
      const buf = Buffer.alloc(st.size - from);
      fs.readSync(fd, buf, 0, buf.length, from);
      const ls = buf.toString("utf8").split("\n");
      for (let i = ls.length - 1; i >= 0; i--) if (ls[i].includes('"type":"result"')) { const r = parse<Record<string, unknown>>(ls[i]); if (r && r.type === "result") return r; }
      return null;
    };
    let res: Record<string, unknown> | null = null;
    for (const tail of [1 << 16, 1 << 20, Infinity]) {
      res = find(Math.max(0, st.size - tail));
      if (res || tail >= st.size) break;
    }
    if (!res) return null;
    const w = typeof res.written_at === "string" ? Date.parse(res.written_at) : NaN;
    return { res, at: Math.floor((Number.isNaN(w) ? st.mtimeMs : w) / 1000) };
  } catch { return null; } finally { fs.closeSync(fd); }
}
// o[k], worked out by get the first time it's read.
function lazy<T extends object, K extends keyof T>(o: T, k: K, get: () => T[K]) {
  let v: T[K] | undefined, done = false;
  Object.defineProperty(o, k, { enumerable: true, get: () => { if (!done) { v = get(); done = true; } return v as T[K]; } });
}
const parse = <T>(text: string | null): T | null => { if (text === null) return null; try { return JSON.parse(text) as T; } catch { return null; } };

// A run index's start ("20261021-102459", or "2026-10-21T10:24:59"), local time, as epoch seconds.
export function startedAt(s: string): number | null {
  const m = /^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})$/.exec(s) ?? /^(\d{4})-(\d{2})-(\d{2})[T ](\d{2}):(\d{2})(?::(\d{2}))?$/.exec(s);
  if (!m) return null;
  const t = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]), Number(m[4]), Number(m[5]), Number(m[6] ?? 0)).getTime();
  return Number.isNaN(t) ? null : Math.floor(t / 1000);
}
// An events.log time ("2026-10-21 11:18", local) as epoch seconds.
const eventAt = (s: string) => { const m = /^(\d{4})-(\d{2})-(\d{2}) (\d{1,2}):(\d{2})$/.exec(s); return m ? Math.floor(new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]), Number(m[4]), Number(m[5])).getTime() / 1000) : null; };

// The records as the checkout in cwd sees them.
export function readRecords(env: NodeJS.ProcessEnv, cwd: string): Records {
  const unknown: Unknown[] = [];
  // The tracker's state where its commands read it (origin's state branch in .tracker/state),
  // else the checkout's own tracker/ (no copy of the state made yet).
  const c = makeContext(env, "scorecard", cwd);
  const own = path.join(c.ROOT, "tracker");
  const tdir = fs.existsSync(path.join(c.TDIR, "project.json")) ? c.TDIR : own;
  // (Not fetched here: no network. How old the copy is goes in the header.)
  let logAge: number | null = null;
  if (tdir !== own) { try { logAge = Math.max(0, Math.round((Date.now() - fs.statSync(path.join(c.SDIR, ".git", "FETCH_HEAD")).mtimeMs) / 1000)); } catch {} }
  const project = parse<{ ci?: { steps?: Record<string, { cmd?: string }> }; events?: { wake?: unknown; summary?: unknown } }>(read(path.join(tdir, "project.json"))) ?? {};
  const kinds = new Set([...EVENT_KINDS, ...[project.events?.wake, project.events?.summary].flatMap((x) => Array.isArray(x) ? x.map(String) : [])]);

  // The log, read once.
  const log: LogEntry[] = [];
  const text = read(path.join(tdir, "log.jsonl")) ?? "";
  for (const l of text.split("\n")) {
    if (!l.trim()) continue;
    const e = parse<LogEntry>(l);
    if (!e || typeof e !== "object" || typeof e.cmd !== "string" || typeof e.at !== "string") { unknown.push({ where: "the tracker's log", what: "a line that isn't a log entry" }); continue; }
    if (!LOG_CMDS.has(e.cmd)) unknown.push({ where: "the tracker's log", what: `"${e.cmd}"` });
    log.push(e);
  }

  // This machine's lanes: the checkout and its clones beside it.
  const root = c.ROOT.replace(/-lane[0-9]+$/, "");
  const parent = path.dirname(root), base = path.basename(root);
  let sibs: string[] = [];
  try { sibs = fs.readdirSync(parent).filter((d) => new RegExp(`^${base.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}-lane[0-9]+$`).test(d)).sort((a, b) => Number(a.slice(base.length + 5)) - Number(b.slice(base.length + 5))); } catch {}
  // A removed clone's records, under the lane it was: they come before the lane's clone now.
  const gone = path.join(root, "runs", REMOVED);
  let removed: string[] = [];
  try { removed = fs.readdirSync(gone).filter((d) => /-lane[0-9]+-[0-9]{8}-[0-9]{6}$/.test(d)).sort(); } catch {}
  const dirs: [string, string, boolean][] = [
    ...removed.map((d): [string, string, boolean] => [path.join(gone, d), `lane${/-lane([0-9]+)-[0-9]{8}-[0-9]{6}$/.exec(d)![1]}`, true]),
    [path.join(root, "runs"), "checkout", false],
    ...sibs.map((s): [string, string, boolean] => [path.join(parent, s, "runs"), `lane${s.slice(base.length + 5)}`, false]),
  ];
  const rows: Row[] = [], reviews: Review[] = [], events: Ev[] = [], lanes: string[] = [], running = new Set<string>();
  for (const [d, lane, wasRemoved] of dirs) {
    const tag = read(path.join(d, "inbox", "current", "tag"))?.trim();
    if (tag) running.add(tag);
    const idx = read(path.join(d, "index.tsv")), evs = read(path.join(d, "events.log"));
    if (idx === null && evs === null) continue;
    if (!lanes.includes(lane)) lanes.push(lane);
    for (const l of (idx ?? "").split("\n").slice(1)) {
      if (!l.trim()) continue;
      const f = l.split("\t"), t = startedAt(f[0] ?? "");
      const mins = Number(f[7]);
      if (f.length < 8 || t === null || !Number.isFinite(mins)) { unknown.push({ where: `${lane}'s run index`, what: "a row that doesn't parse" }); continue; }
      const m = /^(.*) \(([^()]+)\)$/.exec(f[3]);
      const ci = f[4].startsWith("CI ") && f[5] === "" && f[6] === "";
      const cost = f[6] === "" ? null : Number(f[6]);
      const row: Row = { lane, started: t, end: t + mins * 60, tag: f[1], unit: ci ? "" : m?.[2] ?? "", title: m?.[1] ?? f[3], result: f[4], cost: Number.isFinite(cost) ? cost : null, minutes: mins, ci,
        own: null, removed: wasRemoved };
      const tf = path.join(d, `${f[0]}-${f[1]}.jsonl`);
      if (!ci) lazy(row, "own", () => { const x = lastResult(tf); return x && x.at >= t ? x.at - t : null; });
      rows.push(row);
    }
    let rd: string[] = [];
    try { rd = fs.readdirSync(path.join(d, "review")).sort(); } catch {}
    for (const r of rd) {
      const m = /^(\d{8}-\d{6})-(.+)$/.exec(r), t = m ? startedAt(m[1]) : null;
      if (!m || t === null) { unknown.push({ where: `${lane}'s reviews`, what: `a folder that isn't a review's (${r})` }); continue; }
      const rv: Review = { lane, started: t, unit: m[2], cost: null }, rf = path.join(d, "review", r, "review.jsonl");
      lazy(rv, "cost", () => { const c = Number(lastResult(rf)?.res.total_cost_usd); return Number.isFinite(c) ? c : null; });
      reviews.push(rv);
    }
    for (const l of (evs ?? "").split("\n")) {
      if (!l.trim()) continue;
      const f = l.split("\t"), t = eventAt(f[0] ?? "");
      if (f.length < 5 || t === null) { unknown.push({ where: `${lane}'s events`, what: "a line that doesn't parse" }); continue; }
      if (!kinds.has(f[3])) unknown.push({ where: `${lane}'s events`, what: `"${f[3]}"` });
      events.push({ lane, t, kind: f[3], msg: f[4], unit: f[5] ?? "" });
    }
  }
  rows.sort((a, b) => a.started - b.started);
  reviews.sort((a, b) => a.started - b.started);
  events.sort((a, b) => a.t - b.t);

  // The heavy-job history: this project's commands only.
  const histFile = path.join(jobsHome(env), "history.json"), histText = read(histFile);
  const all = parse<Record<string, { secs?: number[] }>>(histText);
  if (histText !== null && (!all || typeof all !== "object")) unknown.push({ where: "the heavy-job history", what: "a file that isn't JSON" });
  const history: Records["history"] = {};
  for (const [k, v] of Object.entries(all ?? {})) if (k.startsWith(`${base}\t`)) history[k.slice(base.length + 1)] = v;

  const groups: Group[] = [];
  try {
    for (const f of fs.readdirSync(path.join(tdir, "groups")).filter((x) => x.endsWith(".json")).sort()) {
      const g = parse<{ id?: string; title?: string; params?: Record<string, unknown> }>(read(path.join(tdir, "groups", f)));
      if (g?.id) groups.push({ id: g.id, title: g.title ?? g.id, params: g.params ?? {} });
    }
  } catch {}
  lanes.sort((a, b) => (a === "checkout" ? -1 : b === "checkout" ? 1 : Number(a.slice(4)) - Number(b.slice(4))));
  return { host: hostOf(env), root, lanes, log, rows, reviews, events, history, ciSteps: project.ci?.steps ?? {}, groups, running, unknown, logAge };
}
