import { expect, test } from "vitest";
import { minutes } from "./time";

test("half an hour", () => {
  expect(minutes(0.5)).toBe(30);
});
