// fleet wait's folding of repeats: news of a kind from a machine that woke this overseer within the
// window (FOLD_MINUTES) doesn't wake it again. It's counted instead, and the next wake, whatever
// woke it, says how many it folded (`folded`). One dip in memory once woke an overseer seven times
// in 17 minutes; the lanes of one machine pausing for usage together each woke it too.
// A question is never folded: each one is its own news, and is told once already
// (fleet-util.ts, firstQuestions). The state is the overseer's own file (`foldFile`), which only
// the holder of its wait's lock writes (fleet-wait.ts).
import fs from "node:fs";
import { hm } from "./sys.ts";
import { cat } from "./fleet-util.ts";

export const FOLD_MINUTES = 30;
const NEVER = new Set(["question"]);

// When each machine and kind last woke the overseer (epoch seconds), and what was folded since its
// last wake, by machine and kind: how many, when the first and last came, and from which lanes.
export interface Fold {
  woke: Record<string, number>;
  folded: Record<string, { n: number; first: number; last: number; lanes: string[] }>;
}
export const foldFile = (as: string) => `runs/.fold-${(as || "-").replace(/[^A-Za-z0-9._-]/g, "_")}.json`;
export function readFold(file: string): Fold {
  try { const j = JSON.parse(cat(file)); return { woke: j.woke ?? {}, folded: j.folded ?? {} }; } catch { return { woke: {}, folded: {} }; }
}
export const writeFold = (file: string, f: Fold) => fs.writeFileSync(file, JSON.stringify(f) + "\n");

// An event line (date, machine, lane, kind, message): true if it's folded (and counted), false if
// it's news. `window` in seconds; 0 folds nothing.
export function folds(f: Fold, line: string, now: number, window: number): boolean {
  const [, m = "", lane = "-", kind = ""] = line.split("\t");
  if (window <= 0 || NEVER.has(kind)) return false;
  const k = `${m}\t${kind}`, at = f.woke[k];
  if (at === undefined || now - at >= window) return false;
  const x = f.folded[k] ??= { n: 0, first: now, last: now, lanes: [] };
  x.n++; x.last = now;
  if (lane !== "-" && !x.lanes.includes(lane)) x.lanes.push(lane);
  return true;
}

// A wake: the news it told starts each of its machine-and-kind's window now, and what was folded
// is told with it (the lines it returns) and cleared.
export function woke(f: Fold, news: string[], now: number, window: number): string[] {
  for (const l of news) { const [, m = "", , kind = ""] = l.split("\t"); if (!NEVER.has(kind)) f.woke[`${m}\t${kind}`] = now; }
  // What has had its window run out is forgotten.
  for (const [k, at] of Object.entries(f.woke)) if (now - at >= window && !news.some((l) => l.split("\t")[1] + "\t" + l.split("\t")[3] === k)) delete f.woke[k];
  const told = Object.entries(f.folded).sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0).map(([k, x]) => {
    const [m, kind] = k.split("\t");
    const when = x.first === x.last ? `at ${hm(new Date(x.first * 1000))}` : `${hm(new Date(x.first * 1000))}–${hm(new Date(x.last * 1000))}`;
    return `${kind} on ${m}${x.lanes.length ? ` (lane ${x.lanes.sort().join(", ")})` : ""} ×${x.n}, ${when}`;
  });
  f.folded = {};
  return told;
}
