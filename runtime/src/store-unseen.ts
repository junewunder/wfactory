// Work in a group's copy here that the store never saw: what a copy down must not replace.
import { listing, stamped } from "./store-local.ts";
import { globRe, json, type Data } from "./store-util.ts";

// What `unseen` found: how many files, and the newest of them (<name>/<path>, and its time in ms).
export interface Unseen { files: number; newest: string; at: number }

// The files of a group's copy here that the store's copy (rs: its stamp) can't hold. A file counts
// when all of these are so:
// - it's in a data path the store holds for the group (has: a copy down leaves a path the store
//   lacks alone; without has, every path counts);
// - store.rebuilt doesn't match it (a pipeline step rebuilds those, so they're nobody's work);
// - it isn't as the copy here was last stamped: changed or added since. A copy with no stamp, or
//   one whose stamp didn't mirror the store, vouches for no file (stamped);
// - it was written after the store's copy was: in a later second than its stamp's `at`, which is
//   kept to the second. A stamp with no time (a copy back cut short) can't show any file older, so
//   then each one counts.
// null: none. It reads the copy here only, one stat per file, and asks nothing of the store or
// the tracker: for a copy down before it replaces anything (copyDown), and for whatever lists the
// groups whose copy here holds such work (with workedOn, for whether anything marks it).
// A file's time is all it goes by, so it can be wrong both ways. A file only touched, or written
// by a clock that runs ahead, is found, and the copy down waits for someone to say: nothing lost.
// Work with old times (copied in with its times kept) isn't found, and the copy down treats it as
// it always has: set aside, or deleted as an older copy where nothing marks the copy as worked on
// and each file it replaced is older than the store's.
export function unseen(g: string, d: Data, rs: string, has: (name: string) => boolean = () => true): Unseen | null {
  const t = Date.parse(String(json(rs)?.at ?? "")), since = Number.isNaN(t) ? -Infinity : t / 1000;
  const was = stamped(g), rb = (d.rebuilt ?? []).map(globRe);
  let files = 0, newest = "", at = -Infinity;
  for (const l of listing({ ...d, paths: d.paths.filter((p) => has(p.name)) })) {
    const [name, file, size, time] = l.split("\t");
    const m = Number(time);
    if (!(Math.floor(m) > since) || was.get(`${name}\t${file}`) === `${size}\t${time}` || rb.some((re) => re.test(`${name}/${file}`))) continue;
    files++;
    if (m > at) { at = m; newest = `${name}/${file}`; }
  }
  return files ? { files, newest, at: Math.round(at * 1000) } : null;
}
