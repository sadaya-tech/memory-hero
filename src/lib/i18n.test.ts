import { afterEach, describe, expect, it } from "vitest";
import { destProblem } from "./dest";
import { formatDuration } from "./format";
import { locale, setLangValue, t } from "./i18n";
import { toText } from "./log";

afterEach(() => setLangValue("id"));

describe("i18n", () => {
  it("switches every helper to English", () => {
    expect(t("Batal", "Cancel")).toBe("Batal");
    setLangValue("en");
    expect(t("Batal", "Cancel")).toBe("Cancel");
    expect(locale()).toBe("en-US");
    expect(formatDuration(3 * 3600 + 5 * 60)).toBe("3 h 5 min");
    expect(destProblem("", undefined)).toBe("Choose a destination folder.");
    expect(toText([{ time: "2026-12-01T05:00:00Z", action: "Scan", status: "ok", detail: "x" }])).toContain("SUCCEEDED · Scan");
  });
});
