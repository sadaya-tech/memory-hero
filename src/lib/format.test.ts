import { expect, test } from "vitest";
import { formatBytes, formatDuration } from "./format";

test("formatBytes", () => {
  expect(formatBytes(512)).toBe("512 B");
  expect(formatBytes(1_000)).toBe("1.0 KB");
  expect(formatBytes(500_107_862_016)).toBe("500.1 GB");
  expect(formatBytes(2_000_398_934_016)).toBe("2.0 TB");
});

test("formatDuration", () => {
  expect(formatDuration(10)).toBe("< 1 menit");
  expect(formatDuration(12 * 60)).toBe("12 menit");
  expect(formatDuration(120 * 60)).toBe("2 jam");
  expect(formatDuration(125 * 60)).toBe("2 jam 5 menit");
});
