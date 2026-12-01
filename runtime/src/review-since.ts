// What the review of a branch is given when the loop's review sent that branch back before
// (landing.ts hands the result to review.ts's reviewPrompt). Nov 2026, one factory: of 17 reviews
// of a branch already sent back, 9 sent it back again, against 15 of 43 first reviews. Four of the
// nine weren't shown the Evidence and two faulted new work; the other three were a whole new
// review, which read the same card and the same diff from the top and asked for what the first
// hadn't: how the work was split, a still not taken, the parts of the Evidence the fixing session
// had cut to "as before". A second send-back leaves the unit stuck for the overseer. So a later
// review is told what the earlier one read: the change on the branch since its commit, and the
// Evidence then, and its prompt holds it to the fixes asked and that change.
import { spawnSync } from "node:child_process";

// since: what the branch's sessions changed after the commit the earlier review read, as a diff
// ("" when nothing did: only its record changed).
// evidence: the Evidence that review read ("" if it had none).
export interface Earlier { since: string; evidence: string }

const run = (...a: string[]) => spawnSync("git", a, { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], maxBuffer: 256 << 20 });
const out = (...a: string[]) => { const r = run(...a); return r.status === 0 ? r.stdout ?? "" : null; };

// The change on the checked-out branch since the commit `then`, outside tracker/, without what
// main's merges brought in meanwhile: the diff from `then` with the branch's main merged into it
// (a tree git works out, nothing checked out: merge-tree) to HEAD. So it's the sessions' own work
// since, whatever it is: a line moved, a binary, a mode, a rename. null when it can't be worked
// out, and the review is a whole one: `then` isn't a commit under HEAD (the branch was started
// again), or is on main already (that round landed), main isn't there, the merge conflicts (a
// session or a merge unit settled it since, so the two can't be told apart), or git fails.
export function changeSince(then: string, main: string): string | null {
  const under = (a: string, b: string) => run("merge-base", "--is-ancestor", a, b).status === 0;
  if (!/^[0-9a-f]{7,64}$/.test(then) || !under(then, "HEAD") || under(then, main)) return null;
  const base = out("merge-base", main, "HEAD")?.trim();
  if (!base) return null;
  const tree = out("merge-tree", "--write-tree", then, base)?.split("\n")[0].trim() ?? "";
  if (!/^[0-9a-f]{40,64}$/.test(tree)) return null;
  return out("diff", tree, "HEAD", "--", ".", ":(exclude)tracker");
}

// From the tracker's `state <unit> --sent-back` (what the last review that sent the unit back
// read, as JSON; "" if none did): what the next review is given, or undefined for a review like a
// first one (never sent back, or what changed since can't be worked out).
export function earlierReview(sentBack: string, main: string): Earlier | undefined {
  let s: { commit?: unknown; evidence?: unknown } | null = null;
  try { s = JSON.parse(sentBack); } catch {}
  if (!s || typeof s !== "object" || typeof s.commit !== "string") return undefined;
  const since = changeSince(s.commit, main);
  return since === null ? undefined : { since, evidence: typeof s.evidence === "string" ? s.evidence.trim() : "" };
}
