// fleet wait's folding of repeats: news of a kind from a machine that woke this overseer within the
// window (FOLD_MINUTES) doesn't wake it again. It's counted instead, and the next wake, whatever
// woke it, says how many it folded (`folded`). One dip in memory once woke an overseer seven times
// in 17 minutes; the lanes of one machine pausing for usage together each woke it too.
// Never folded: a question (each is its own news, told once already: fleet-util.ts,
// firstQuestions), and a problem in a unit (EVENTS_OF_A_UNIT, or a line naming its unit): two
// lanes stuck within the half hour are two units to see to, now. The state is the overseer's own
// file (`foldFile`), which only the holder of its wait's lock writes (fleet-wait.ts).
import fs from "node:fs";
import { hm } from "./sys.ts";
import { cat } from "./fleet-util.ts";
import { EVENTS_OF_A_UNIT } from "./fleet-help.ts";

export const FOLD_MINUTES = 30;
const NEVER = new Set(["question", ...EVENTS_OF_A_UNIT]);
// How many of a kind's folded messages the next wake shows (the newest).
const SHOW = 3;
const never = (l: string) => { const x = l.split("\t"); return NEVER.has(x[3] ?? "") || !!x[5]; };

// When each machine and kind last woke the overseer (epoch seconds), and what was folded since its
// last wake, by machine and kind: how many, when the first and last came, from which lanes, and
// the newest messages.
export interface Fold {
  woke: Record<string, number>;
  folded: Record<string, { n: number; first: number; last: number; lanes: string[]; said?: string[]; distinct?: number }>;
}
export const foldFile = (as: string) => `runs/.fold-${(as || "-").replace(/[^A-Za-z0-9._-]/g, "_")}.json`;
export function readFold(file: string): Fold {
  try { const j = JSON.parse(cat(file)); return { woke: j.woke ?? {}, folded: j.folded ?? {} }; } catch { return { woke: {}, folded: {} }; }
}
export const writeFold = (file: string, f: Fold) => fs.writeFileSync(file, JSON.stringify(f) + "\n");

// An event line (date, machine, lane, kind, message): true if it's folded (and counted), false if
// it's news. `window` in seconds; 0 folds nothing.
export function folds(f: Fold, line: string, now: number, window: number): boolean {
  const [, m = "", lane = "-", kind = "", said = ""] = line.split("\t");
  if (window <= 0 || never(line)) return false;
  const k = `${m}\t${kind}`, at = f.woke[k];
  if (at === undefined || now - at >= window) return false;
  const x = f.folded[k] ??= { n: 0, first: now, last: now, lanes: [] };
  x.n++; x.last = now;
  if (lane !== "-" && !x.lanes.includes(lane)) x.lanes.push(lane);
  if (!(x.said ?? []).includes(said)) x.distinct = (x.distinct ?? 0) + 1;
  x.said = [...(x.said ?? []).filter((s) => s !== said), said].slice(-SHOW);
  return true;
}

// A wake: the news it told starts each of its machine-and-kind's window now, and what was folded
// is told with it (the lines it returns: a line per machine and kind, then its newest messages,
// indented) and cleared.
export function woke(f: Fold, news: string[], now: number, window: number): string[] {
  for (const l of news) { const [, m = "", , kind = ""] = l.split("\t"); if (!never(l)) f.woke[`${m}\t${kind}`] = now; }
  // What has had its window run out is forgotten.
  for (const [k, at] of Object.entries(f.woke)) if (now - at >= window && !news.some((l) => l.split("\t")[1] + "\t" + l.split("\t")[3] === k)) delete f.woke[k];
  const told = Object.entries(f.folded).sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0).flatMap(([k, x]) => {
    const [m, kind] = k.split("\t");
    const when = x.first === x.last ? `at ${hm(new Date(x.first * 1000))}` : `${hm(new Date(x.first * 1000))}–${hm(new Date(x.last * 1000))}`;
    const said = x.said ?? [];
    return [`${kind} on ${m}${x.lanes.length ? ` (lane ${x.lanes.sort().join(", ")})` : ""} ×${x.n}, ${when}${(x.distinct ?? 0) > said.length ? `; the newest ${said.length} of ${x.distinct} messages:` : ":"}`,
      ...said.map((s) => `  ${s}`)];
  });
  f.folded = {};
  return told;
}
