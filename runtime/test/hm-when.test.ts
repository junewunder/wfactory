// A time told to a session or the owner names its day when it isn't today's: on 2026-12-06 a
// session read "The lane stops at 08:59" (Mon 2026-12-07) as that morning and gave back its unit.
import test from "node:test";
import assert from "node:assert/strict";
import { hmWhen } from "../src/sys.ts";

const now = new Date(2026, 11, 6, 5, 59);   // Sun 2026-12-06 05:59, local time

test("a time later today is the time alone", () => { assert.equal(hmWhen(new Date(2026, 11, 6, 8, 59), now), "08:59"); });
test("a time earlier today is the time alone", () => { assert.equal(hmWhen(new Date(2026, 11, 6, 1, 5), now), "01:05"); });
test("a time tomorrow names its day, even within 24 hours", () => { assert.equal(hmWhen(new Date(2026, 11, 7, 3, 0), now), "Mon 2026-12-07 03:00"); });
test("a time more than a day off names its day", () => { assert.equal(hmWhen(new Date(2026, 11, 7, 9, 0), now), "Mon 2026-12-07 09:00"); });
test("a time on an earlier day names its day", () => { assert.equal(hmWhen(new Date(2026, 11, 5, 23, 30), now), "Sat 2026-12-05 23:30"); });
test("the same clock time a week on names its day", () => { assert.equal(hmWhen(new Date(2026, 11, 13, 5, 59), now), "Sun 2026-12-13 05:59"); });
