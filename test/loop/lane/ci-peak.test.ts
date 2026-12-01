// A CI step's peak (#13): a step runs as a heavy job (`just capped`), whose history is kept by its
// command. The loop's command for a step named that run's own timing file, so every run was a key
// of its own: the step never learnt its peak, and reserved the default (4G) each time. Its runs now
// add up under one key, and the next run reserves the last one's peak plus 20%. The step holds
// about 200M and notes the reservations held as it runs. The loop is the real factory/loop.sh, in
// the file's lane, with scopes on (FACTORY_NOCAP=0). Run: node --test test/loop/
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { readOr } from "../../lib/index.ts";
import { laneFactory } from "./helpers.ts";

const STEP = `#!/usr/bin/env bash
for r in "$FACTORY_CPU_LOCKS"/res-*.json; do cat "$r"; echo; done >> "$FACTORY_LOCKS/step.res"
node -e 'const b = Buffer.alloc(200 * 2 ** 20, 1); setTimeout(() => b.length, 300)'
echo held 200M
`;
const f = laneFactory("lane-ci-peak", "lane-ci-peak", { files: { "step.sh": STEP } });
const { a, w, setup, t } = f;
f.steps({ peak: { cmd: "bash step.sh" } });
const MiB = 1024 ** 2, G = 1024 ** 3;
// The step's own reservation in each run, in order (the reservations it saw held, its own among them).
const reserved = () => readOr(path.join(a.locks, "step.res")).split("\n").filter(Boolean).map((l) => JSON.parse(l) as { cmd: string; mem: number })
  .filter((r) => r.cmd.endsWith(" bash -c bash step.sh")).map((r) => r.mem);
// The history's keys for the step, and what each holds.
const keys = () => Object.entries(JSON.parse(readOr(path.join(w.env.FACTORY_JOBS_HOME!, "history.json")) || "{}") as Record<string, { peaks: number[]; secs: number[] }>)
  .filter(([k]) => k.endsWith(" bash -c bash step.sh"));
const run = () => f.loopSh(["--hours", "0.05"], { FACTORY_NOCAP: "0", FACTORY_CI_RETRY_WAIT: "1" });

describe("a CI step's peak", () => {
  test("a group runs dry, and its CI runs the step for the first time", () => {
    setup("add-group", "gp", "--title", "Group P", "--ci", "peak");
    setup("add-unit", "gp/one", "--title", "P one");
    const r = run();
    assert.match(t("ci", "gp"), /passed \(peak\)/, r.stdout + r.stderr);
  });
  test("  it reserved the default, 4G", () => { assert.deepEqual(reserved(), [4 * G]); });
  test("  its peak and time are recorded under a key with nothing of the run's own in it", () => {
    const k = keys();
    assert.equal(k.length, 1, JSON.stringify(k));
    assert.doesNotMatch(k[0][0], /runs\/ci-/);
    assert.equal(k[0][1].peaks.length, 1);
    assert.ok(k[0][1].peaks[0] > 200 * MiB && k[0][1].peaks[0] < 1 * G, `peak ${k[0][1].peaks[0]}`);
    assert.equal(k[0][1].secs.length, 1);
  });
  test("a reopened unit: the CI runs again, and the step reserves the first run's peak plus 20%", () => {
    const p = keys()[0][1].peaks[0];
    setup("reopen", "gp/one");
    const r = run();
    assert.equal(reserved().length, 2, r.stdout + r.stderr);
    assert.equal(reserved()[1], Math.ceil(p * 1.2 / MiB) * MiB);
  });
  test("  both runs are under that one key", () => {
    const k = keys();
    assert.equal(k.length, 1, JSON.stringify(k));
    assert.equal(k[0][1].peaks.length, 2);
    assert.equal(k[0][1].secs.length, 2);
  });
});
