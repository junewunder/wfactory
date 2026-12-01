// fleet wait's folding of repeats (fleet-fold.ts), on a clock of the test's own: what a run of
// waits does with news of one kind from one machine coming again and again. A wait returns at its
// first news (a wake), and the next one starts at once. (The same through `fleet wait` itself:
// test/loop/fleet/fleet.test.ts, "a machine short of memory".) Run: node --test runtime/test/
import test from "node:test";
import assert from "node:assert/strict";
import { folds, woke, FOLD_MINUTES, type Fold } from "../src/fleet-fold.ts";
import { hm } from "../src/sys.ts";

const T0 = Date.parse("2026-12-01T02:00:00") / 1000, WIN = FOLD_MINUTES * 60;
const at = (min: number) => T0 + min * 60;
const line = (m: string, kind: string, lane = "-", said = `${kind} news`, unit = "") => ["2026-12-01 02:00", m, lane, kind, said, ...(unit ? [unit] : [])].join("\t");

// The overseer's waits, given each event's minute: the wakes, each with the minute, the news it
// told, and the repeats it counted.
function run(events: [number, string][], until = 60, window = WIN) {
  const f: Fold = { woke: {}, folded: {} };
  const wakes: { min: number; news: string[]; folded: string[] }[] = [];
  for (let min = 0; min <= until; min++) {
    const news = events.filter(([t]) => t === min).map(([, l]) => l).filter((l) => !folds(f, l, at(min), window));
    if (news.length) wakes.push({ min, news, folded: woke(f, news, at(min), window) });
  }
  return { f, wakes };
}
const sevenLows = [0, 2, 5, 8, 11, 14, 17].map((t) => [t, line("m1", "memory-low")] as [number, string]);

test("seven memory-low events in 17 minutes give one wake", () => {
  const { wakes } = run(sevenLows);
  assert.deepEqual(wakes.map((w) => w.min), [0]);
});

test("  and the next wake counts the six folded, with when", () => {
  const { f } = run(sevenLows);
  assert.deepEqual(woke(f, [], at(30), WIN), [`memory-low on m1 ×6, ${hm(new Date(at(2) * 1000))}–${hm(new Date(at(17) * 1000))}:`, "  memory-low news"]);
  assert.deepEqual(woke(f, [], at(31), WIN), [], "told once");
});

test("a different kind in between still wakes, and counts the repeats folded before it", () => {
  const { wakes } = run([...sevenLows, [9, line("m1", "ci-broken")]]);
  assert.deepEqual(wakes.map((w) => w.min), [0, 9]);
  assert.deepEqual(wakes[1].news, [line("m1", "ci-broken")]);
  assert.deepEqual(wakes[1].folded, [`memory-low on m1 ×3, ${hm(new Date(at(2) * 1000))}–${hm(new Date(at(8) * 1000))}:`, "  memory-low news"]);
});

test("the same kind from another machine wakes", () => {
  assert.deepEqual(run([...sevenLows, [3, line("m2", "memory-low")]]).wakes.map((w) => w.min), [0, 3]);
});

test("once the window has run out since the last wake, it wakes again", () => {
  assert.deepEqual(run([[0, line("m1", "memory-low")], [29, line("m1", "memory-low")], [30, line("m1", "memory-low")]]).wakes.map((w) => w.min), [0, 30]);
});

test("the lanes of one machine pausing for usage together: one wake, the later ones counted by lane", () => {
  const { f, wakes } = run([[0, line("m1", "usage-pause", "1")], [1, line("m1", "usage-pause", "2")], [1, line("m1", "usage-pause", "3")]]);
  assert.deepEqual(wakes.map((w) => w.min), [0]);
  assert.match(woke(f, [], at(5), WIN)[0], /^usage-pause on m1 \(lane 2, 3\) ×2, at [0-9:]+:$/);
});

test("the next wake shows what was folded: each message once, the newest three", () => {
  const { f } = run([0, 1, 2, 3, 4].map((t) => [t, line("m1", "ci-broken", "1", `CI of group ${t < 2 ? "a" : t} broke`)] as [number, string]));
  assert.deepEqual(woke(f, [], at(5), WIN).slice(1), ["  CI of group 2 broke", "  CI of group 3 broke", "  CI of group 4 broke"]);
});
test("  saying when it shows fewer messages than it folded", () => {
  const { f } = run([0, 1, 2, 3, 4].map((t) => [t, line("m1", "ci-broken", "1", `CI of group ${t} broke`)] as [number, string]));
  assert.match(woke(f, [], at(5), WIN)[0], /×4, [0-9:]+–[0-9:]+; the newest 3 of 4 messages:$/);
});

test("a problem in a unit is never folded: two lanes stuck are two units to see to", () => {
  assert.deepEqual(run([[0, line("m1", "stuck", "1")], [5, line("m1", "stuck", "2")]]).wakes.map((w) => w.min), [0, 5]);
});
test("  nor is any line that names its unit", () => {
  assert.deepEqual(run([[0, line("m1", "ci-broken", "1", "x", "g/a")], [5, line("m1", "ci-broken", "1", "y", "g/b")]]).wakes.map((w) => w.min), [0, 5]);
});

test("events that come together all wake together", () => {
  const { wakes } = run([[0, line("m1", "stuck", "1")], [0, line("m1", "stuck", "2")]]);
  assert.equal(wakes.length, 1);
  assert.equal(wakes[0].news.length, 2);
});

test("a question is never folded: each is its own news", () => {
  assert.deepEqual(run([[0, line("m1", "question")], [1, line("m1", "question")]]).wakes.map((w) => w.min), [0, 1]);
});

test("a window of 0 folds nothing", () => {
  assert.equal(run(sevenLows, 60, 0).wakes.length, 7);
});
