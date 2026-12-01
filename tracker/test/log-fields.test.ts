// The tracker CLI end to end: the log's lines that say in words what a reader needs also say it in
// fields (types.ts, LogEntry): a branch the review sent back (reason, round), a unit done by its
// check (done), and every group CI line's group, with the steps a run started and passed with and
// the step it failed or stopped at. Run: node --test tracker/test/
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { trackerRepo } from "../../test/lib/index.ts";

const f = trackerRepo("repo", { FACTORY_TAG: "worker1", FACTORY_EVIDENCE_MIN: "0" });
const { ok, setup } = f;
setup(["init", "--title", "Log fields"]);
// The log's lines since the last call, parsed.
let seen = 0;
const fresh = (): Record<string, unknown>[] => {
  const ls = f.read("tracker/log.jsonl").split("\n").filter(Boolean).map((l) => JSON.parse(l));
  const out = ls.slice(seen);
  seen = ls.length;
  return out;
};
const one = (cmd: string) => { const ls = fresh().filter((e) => e.cmd === cmd); assert.equal(ls.length, 1, `${cmd}: ${JSON.stringify(ls)}`); return ls[0]; };

describe("review-fix: reason and round", () => {
  const B = { FACTORY_BRANCHES: "1", FACTORY_TAG: "rvtag" };
  test("sent back the first time: reopen, round 1", () => {
    setup(["add-group", "rv", "--title", "Reviews"]);
    setup(["add-unit", "rv/one", "--title", "Reviewed unit"]);
    ok(["claim", "rv/one"], B);
    ok(["done", "rv/one", "--evidence", "on the branch"], B);
    fresh();
    ok(["review-fix", "unit/rv/one", "--findings", "- a fix"], { FACTORY_ACTOR: "loop" });
    const e = one("reopen");
    assert.deepEqual([e.reason, e.round, e.id], ["review-fix", 1, "rv/one"]);
    assert.match(String(e.text), /: back to ready: the loop's review asked for fixes$/);
  });
  test("  the second time: block, round 2", () => {
    ok(["claim", "rv/one"], B);
    ok(["done", "rv/one", "--evidence", "on the branch"], B);
    fresh();
    ok(["review-fix", "unit/rv/one", "--findings", "- still wrong"], { FACTORY_ACTOR: "loop" });
    const e = one("block");
    assert.deepEqual([e.reason, e.round], ["review-fix", 2]);
  });
  test("a reopen by hand carries no reason", () => {
    fresh();
    ok(["reopen", "rv/one"]);
    assert.equal(one("reopen").reason, undefined);
  });
});

describe("check: done when its check made the unit done", () => {
  test("now done: done true", () => {
    setup(["add-group", "pr", "--title", "Probes"]);
    setup(["add-unit", "pr/report", "--title", "Write the report", "--probe-file", "out/report.json", "--probe-json", ".pass == true"]);
    ok(["check", "pr/report"]);
    assert.ok(fresh().filter((e) => e.cmd === "check").every((e) => e.done === undefined));
    f.write("out/report.json", '{"pass":true}\n');
    ok(["refresh"]);
    assert.equal(one("check").done, true);
  });
});

describe("group CI: group, steps, step", () => {
  test("ci-start and ci-pass: the group and the steps", () => {
    f.edit("tracker/project.json", (p) => { p.ci = { steps: { build: { cmd: "make build {group}" }, test: { cmd: "make test {group}" } } }; });
    f.write("code.txt", "code\n"); f.git("add", "code.txt"); f.git("commit", "-q", "-m", "some code");
    setup(["add-group", "cg", "--title", "CI group", "--ci", "build,test"]);
    setup(["add-unit", "cg/a", "--title", "CI unit"]);
    setup(["done", "cg/a", "--evidence", "x"]);
    fresh();
    ok(["ci-start", "cg"]);
    const s = one("ci-start");
    assert.deepEqual([s.group, s.steps], ["cg", ["build", "test"]]);
    ok(["ci-pass", "cg", "--evidence", "both passed", "--steps", "build"]);
    const p = one("ci-pass");
    assert.deepEqual([p.group, p.steps], ["cg", ["build"]]);
  });
  test("ci-fail: the step it failed at", () => {
    ok(["ci-start", "cg", "--force"]);
    fresh();
    ok(["ci-fail", "cg", "--step", "test", "--evidence", "test failed (exit 1): 2 tests"]);
    const e = one("ci-fail");
    assert.deepEqual([e.group, e.step], ["cg", "test"]);
  });
  test("  without a step: none", () => {
    ok(["ci-retry", "cg"]);
    assert.equal(one("ci-retry").group, "cg");
    ok(["ci-start", "cg", "--force"]);
    fresh();
    ok(["ci-fail", "cg", "--evidence", "the runner fell over"]);
    const e = one("ci-fail");
    assert.deepEqual([e.group, "step" in e], ["cg", false]);
  });
  test("ci-unclaim, cut off at a step; ci-norun", () => {
    ok(["ci-start", "cg", "--force"]);
    fresh();
    ok(["ci-unclaim", "cg", "--cut", "the lane stopped", "--step", "build"]);
    const u = one("ci-unclaim");
    assert.deepEqual([u.group, u.step], ["cg", "build"]);
    ok(["ci-start", "cg", "--force"]);
    fresh();
    ok(["ci-norun", "cg", "--kind", "unmet", "--step", "test", "--why", "no display"]);
    const n = one("ci-norun");
    assert.deepEqual([n.group, n.step], ["cg", "test"]);
  });
  test("ci-touch: the group, or the groups one change touched", () => {
    setup(["add-group", "ch", "--title", "Other CI group", "--ci", "build"]);
    fresh();
    ok(["ci-touch", "cg", "--why", "a shared file changed"]);
    assert.equal(one("ci-touch").group, "cg");
    f.write("touches.tsv", "cg\ta library both use\nch\ta library both use\n");
    ok(["ci-affected", f.git("rev-parse", "HEAD").trim(), "--touches", f.at("touches.tsv")]);
    assert.deepEqual(one("ci-touch").groups, ["cg", "ch"]);
  });
});

// Every group CI line, including those the tests above don't reach (ci-split, ci-known,
// ci-fix-shared, a fix's ci-retry, ci-lost): each call that writes one passes its group.
test("every ci-* line the tracker writes passes its group", async () => {
  const fs = await import("node:fs"), path = await import("node:path");
  const dir = path.join(import.meta.dirname, "..", "src");
  const calls = fs.readdirSync(dir, { recursive: true }).map(String).filter((f) => f.endsWith(".ts"))
    .flatMap((f) => fs.readFileSync(path.join(dir, f), "utf8").split("\n").filter((l) => /\blog\(T\w*, "ci-/.test(l)).map((l) => `${f}: ${l.trim()}`));
  assert.ok(calls.length >= 14, calls.join("\n"));
  assert.deepEqual(calls.filter((l) => !/more: \{ (group|groups): /.test(l)), []);
});
