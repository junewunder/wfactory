// fleet summary's "What went wrong": checks newly failing in a group's CI (ci-checks-new, which a
// project's CI that records its checks writes) are listed there, each with the checks it names,
// whichever tier the project puts the kind in. In this process, on a stand-in for the fleet that
// reads the scorecard's hand-written factory's events, with no tracker to ask (its parts that ask
// one say they couldn't). The fleet's own suite (test/loop/fleet/) runs the summary on real lanes.
// Run: node --test test/scripts/
process.env.TZ = "UTC";
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { ROOT, has, tempDir } from "../lib/index.ts";
import { summary } from "../../runtime/src/fleet-journal.ts";
import { EVENTS_SUMMARY } from "../../runtime/src/fleet-help.ts";
import { lines } from "../../runtime/src/fleet-util.ts";
import type { Fleet } from "../../runtime/src/fleet-ctx.ts";

// The summary of the fixture factory's events, with a project's own tiers (tracker/project.json
// "events"), as it prints it.
function summarise(own: { wake?: string[]; summary?: string[] } = {}) {
  const d = path.join(tempDir("fleet-summary-"), "fx");
  fs.cpSync(path.join(ROOT, "test", "scripts", "scorecard"), d, { recursive: true });
  const events = fs.readFileSync(path.join(d, "runs/events.log"), "utf8");
  const tier = (k: string) => own.wake?.includes(k) ? "wake" : own.summary?.includes(k) ? "summary" : EVENTS_SUMMARY.includes(k) ? "summary" : "wake";
  const f = {
    env: { PATH: process.env.PATH, HOME: process.env.HOME, TZ: "UTC", FACTORY_STATE: "local", FACTORY_HOST: "fxhost", FACTORY_JOBS_HOME: path.join(d, "jobs") },
    sh: () => ({ out: events, status: 0 }),
    onlyTier: (t: string, text: string) => lines(text).filter((l) => tier(l.split("\t")[3] ?? "") === t),
    allLanes: () => [{ m: "fxhost", d }],
  } as unknown as Fleet;
  let out = "";
  const cwd = process.cwd(), w = process.stdout.write;
  process.chdir(d);
  process.stdout.write = ((s: string) => { out += s; return true; }) as typeof process.stdout.write;
  try { assert.equal(summary(f, ["--since", "2026-11-01 00:00"]), 0); } finally { process.stdout.write = w; process.chdir(cwd); }
  return out;
}
const wrong = (out: string) => out.slice(out.indexOf("What went wrong:"), out.indexOf("The rest:"));

test("checks newly failing in group CI are under What went wrong, with the checks named", () => {
  const w = wrong(summarise());
  has(w, "  ci-checks-new (2):\n");
  has(w, "2026-11-01 12:49 · fxhost · Alpha (alpha): 10 check(s) newly fail in CI's build step at 1a2b3c4 (they passed at 5d6e7f8): a1, a2, a3, a4, a5, a6, a7, a8 and 2 more.");
  has(w, "2026-11-01 13:06 · fxhost · Beta (beta): 2 check(s) newly fail in CI's test step at 9a8b7c6 (they passed at 5d6e7f8): test fine_one, test fine_two.");
});
test("  where a project puts the kind in the morning summary's tier too", () => {
  const out = summarise({ summary: ["ci-checks-new"] });
  has(wrong(out), "  ci-checks-new (2):\n");
  assert.ok(!out.slice(out.indexOf("The rest:")).includes("ci-checks-new"), out);
});
