import { describe, expect, it } from "vitest";
import { destProblem } from "./dest";
import { mockDisks } from "./mock";

const withC = mockDisks.find((d) => d.partitions.some((p) => p.driveLetter === "C"))!;

describe("destProblem", () => {
  it("rejects empty, relative and same-disk destinations", () => {
    expect(destProblem("  ", withC)).toMatch(/Pilih/);
    expect(destProblem("Hasil", withC)).toMatch(/path lengkap/);
    expect(destProblem("c:\\Pulihan", withC)).toMatch(/Drive C:/);
  });
  it("accepts another drive or a network share", () => {
    expect(destProblem("Z:\\Pulihan", withC)).toBeNull();
    expect(destProblem("\\\\nas\\backup", withC)).toBeNull();
  });
});
