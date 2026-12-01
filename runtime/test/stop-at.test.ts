// A stop time the overseer moved (`just fleet stop-at`, runs/.stop-at in the lane's checkout),
// read on its own: a lane restarting itself carries it on, and a session's overrun is counted from
// it, earlier or later. (The loop end to end: test/loop/stop-at.test.ts.) Run: node --test runtime/test/
import { after, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { runClock, type Opts } from "../src/loop-start.ts";
import type { Restarted } from "../src/loop-restart.ts";
import { runSession } from "../src/session.ts";
import { tempDir } from "../../test/lib/index.ts";

const d = tempDir("stop-at-"), cwd = process.cwd();
fs.mkdirSync(path.join(d, "runs"));
process.chdir(d);
after(() => process.chdir(cwd));
const now = Math.floor(Date.now() / 1000);
const moveTo = (t: number) => fs.writeFileSync(path.join(d, "runs/.stop-at"), `${t}\n`);

// A restart hands the new loop the run's stop time as it started (FACTORY_RESTARTED), and keeps
// runs/.stop-at (loop-start.ts, takeCheckout): its clock has the moved time.
test("a lane restarting itself keeps the stop time the overseer moved", () => {
  moveTo(now + 5 * 3600);
  const rs = { id: "r", of: "1", start: now - 3600, deadline: now + 3600, i: 2, was: "", fd: "-", holders: [] } satisfies Restarted;
  const k = runClock({ hours: "8", lastCall: "30" } as Opts, {}, rs, now);
  assert.deepEqual([k.start, k.given, k.deadline, k.moved()], [now - 3600, now + 3600, now + 5 * 3600, true]);
  assert.equal(k.lcAt(), now + 5 * 3600 - 30 * 60);
});

// A session still running FACTORY_OVERRUN seconds past the stop time is ended (stopped 3).
function fake(body: string) {
  const f = tempDir("stop-at-fake-");
  fs.writeFileSync(path.join(f, "claude"), `#!/bin/sh\n${body}`, { mode: 0o755 });
  return f;
}
const run = (f: string, deadline: number) => runSession({ out: path.join(f, "out.jsonl"), err: path.join(f, "err"), scope: "", cmd: [path.join(f, "claude")], env: { ...process.env, FACTORY_OVERRUN: "1", FACTORY_POLL: "0.2" }, deadline }, () => {});
test("a session's overrun counts from a stop time moved earlier", async () => {
  moveTo(now - 60);
  const e = await run(fake("sleep 30\n"), now + 3600);
  assert.equal(e.stopped, 3);
});
test("  and from one moved later, past the stop time it started with", async () => {
  moveTo(now + 3600);
  const e = await run(fake(`sleep 2\necho '{"type":"assistant"}'\n`), now - 60);
  assert.deepEqual([e.rc, e.stopped], [0, 0]);
});
