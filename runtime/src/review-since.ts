// What the review of a branch is given when the loop's review sent that branch back before
// (landing.ts hands the result to review.ts's reviewPrompt). Nov 2026, one factory: of 17 reviews
// of a branch already sent back, 9 sent it back again, against 15 of 43 first reviews. A second
// review was a whole new one: it read the same card and the same diff from the top and asked for
// what the first hadn't (how the work was split, a still not taken, the parts of the Evidence the
// fixing session had cut to "as before"), and a second send-back leaves the unit stuck for the
// overseer. So a later review is told what the earlier one read: the change on the branch since
// its commit, and the Evidence then, and its prompt holds it to the fixes asked and that change.
import { spawnSync } from "node:child_process";

// since: the branch's diff from the commit the earlier review read, for the files whose part in
// the branch's own change differs now ("" when none does: only its record changed).
// evidence: the Evidence that review read ("" if it had none).
export interface Earlier { since: string; evidence: string }

const run = (...a: string[]) => spawnSync("git", ["--literal-pathspecs", ...a], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], maxBuffer: 256 << 20 });
const out = (...a: string[]) => { const r = run(...a); return r.status === 0 ? r.stdout ?? "" : null; };

// What a file's diff changes, whatever main moved around it: its added and removed lines (past the
// header, where a removed line may itself start with dashes), or all of it but the blob line when
// it has no hunks (a binary, a rename, a mode).
function part(a: string, b: string, f: string): string {
  const l = (out("diff", a, b, "--", f) ?? "").split("\n"), at = l.findIndex((x) => x.startsWith("@@"));
  return (at < 0 ? l.filter((x) => !x.startsWith("index ")) : l.slice(at).filter((x) => /^[+-]/.test(x))).join("\n");
}

// The change on the checked-out branch since the commit `then`, outside tracker/: what main's
// merges brought in meanwhile left out, by comparing each file's part in the branch's own change
// (from where it left main) then and now. Where main changed a file the branch worked on since,
// main's change to it shows too. null when it can't be worked out: `then` isn't a commit under
// HEAD (the branch was started again), or main isn't there.
export function changeSince(then: string, main: string): string | null {
  if (!/^[0-9a-f]{7,64}$/.test(then) || run("merge-base", "--is-ancestor", then, "HEAD").status !== 0) return null;
  const b0 = out("merge-base", main, then)?.trim(), b1 = out("merge-base", main, "HEAD")?.trim();
  if (!b0 || !b1) return null;
  // (The exclusion is pathspec magic, so this one runs without --literal-pathspecs.)
  const names = (a: string, b: string) => (spawnSync("git", ["diff", "-z", "--name-only", a, b, "--", ".", ":(exclude)tracker"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], maxBuffer: 256 << 20 }).stdout ?? "").split("\0").filter(Boolean);
  const moved = [...new Set([...names(b0, then), ...names(b1, "HEAD")])].filter((f) => part(b0, then, f) !== part(b1, "HEAD", f));
  return moved.length ? out("diff", then, "HEAD", "--", ...moved) : "";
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
