import { describe, expect, it } from "vitest";
import { toHtml, toText, type LogEntry } from "./log";

const entries: LogEntry[] = [
  { time: "2026-12-01T05:00:00Z", action: "Quick Scan Disk 3", status: "ok", detail: "12 file ditemukan" },
  { time: "2026-12-01T05:10:00Z", action: "Memulihkan <script>", status: "error", detail: 'Gagal: "E:\\x" & lain' },
];

describe("log export", () => {
  it("text lists every entry with its status", () => {
    const t = toText(entries);
    expect(t).toContain("BERHASIL · Quick Scan Disk 3");
    expect(t).toContain("GAGAL · Memulihkan <script>");
  });

  it("html escapes user-controlled text", () => {
    const h = toHtml(entries, []);
    expect(h).not.toContain("<script>");
    expect(h).toContain("Memulihkan &#60;script&#62;");
    expect(h).toContain("&#34;E:\\x&#34; &#38; lain");
  });
});
