// A test process killed outright (SIGKILL: no after() hook runs) leaves none of its units behind:
// test/lib/units.ts's reaper stops them once it's gone. A child process stands in for a test file:
// it makes a fleet factory, starts its daemon, a long job and a capped run, says so, and waits to
// be killed. Its daemon is killed with it, a failure its service would restart in 5 s.
// Run: node --test test/loop/fleet/
import { describe, test, after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";
import { until, sleep, prop, systemctl, stopUnits, linuxOnly, ROOT, TEST_UNIT_DIR } from "../../lib/index.ts";

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "wf-owner-gone-"));
const child = path.join(dir, "child.ts");
fs.writeFileSync(child, `import { spawn } from "node:child_process";
import { fleetFactory } from ${JSON.stringify(path.join(ROOT, "test/loop/fleet/helpers.ts"))};
import { until, prop } from ${JSON.stringify(path.join(ROOT, "test/lib/index.ts"))};
const f = fleetFactory("gone");
f.dmn(["start"]);
await until(() => Number(prop(\`\${f.daemonUnit}.service\`, "MainPID")) > 0, "the daemon runs", 60);
f.long(["start", "nap", "--", "sleep", "300"]);
spawn("systemd-run", ["--user", "--scope", "--quiet", "--unit", \`factory-\${f.P}-capped-x\`, "--", "sleep", "300"], { stdio: "ignore", detached: true }).unref();
await until(() => prop(\`factory-\${f.P}-capped-x.scope\`, "ActiveState") === "active", "the capped run runs", 60);
console.log("ready " + JSON.stringify({ P: f.P, top: f.w.top, daemon: f.daemonUnit, dpid: f.dpid() }));
setInterval(() => {}, 1000);
`);
const env = { ...process.env };
delete env.NODE_TEST_CONTEXT;   // (else the child reports to this runner as a test file of its own)
const c = spawn(process.execPath, [child], { env, stdio: ["ignore", "pipe", "pipe"] });
let out = "";
c.stdout.on("data", (d) => { out += d; }); c.stderr.on("data", (d) => { out += d; });
let r: { P: string; top: string; daemon: string; dpid: number } | null = null;
after(() => {
  c.kill("SIGKILL");
  if (r) { stopUnits([`factory-${r.P}`]); fs.rmSync(r.top, { recursive: true, force: true }); }
  fs.rmSync(dir, { recursive: true, force: true });
});
const loaded = (P: string) => (systemctl("list-units", "--all", "--plain", "--no-legend", `factory-${P}.*`, `factory-${P}-*`).stdout ?? "").trim();

describe("a test process killed outright", linuxOnly("systemd units"), () => {
  test("its daemon, long job and capped run are running", async () => {
    await until(() => /^ready /m.test(out) || c.exitCode !== null, "the child is ready", 120);
    const m = /^ready (.*)$/m.exec(out);
    assert.ok(m, `the child ended first:\n${out}`);
    r = JSON.parse(m[1]);
    for (const u of [`${r!.daemon}.service`, `factory-${r!.P}-long-nap.service`, `factory-${r!.P}-capped-x.scope`]) assert.equal(prop(u, "ActiveState"), "active", u);
    assert.ok(r!.dpid > 0);
  });
  test("  none of its units is still loaded once it's gone", async () => {
    // Killed together: the daemon's end is a failure, which its service restarts after 5 s.
    c.kill("SIGKILL"); process.kill(r!.dpid, "SIGKILL");
    await until(() => loaded(r!.P) === "", `none of factory-${r!.P}-* is loaded`, 60);
    assert.ok(!fs.existsSync(path.join(TEST_UNIT_DIR, `${r!.daemon}.service`)), "its daemon's service file is gone");
  });
  test("  and its daemon doesn't come back", async () => {
    for (const end = Date.now() + 8000; Date.now() < end; await sleep(200)) {
      assert.ok(!["active", "activating"].includes(prop(`${r!.daemon}.service`, "ActiveState")), "the daemon restarted with its owner gone");
    }
  });
});
