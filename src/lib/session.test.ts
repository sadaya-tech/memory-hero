import { describe, expect, it } from "vitest";
import { mockDisks } from "./mock";
import { parseSession, sessionDisk, sessionName, type Session } from "./session";

const d = mockDisks[0];
const s: Session = {
  version: 1,
  savedAt: "2026-12-01T06:00:00.000Z",
  disk: { model: d.model, serial: d.serial, sizeBytes: d.sizeBytes },
  mode: "quick",
  volume: { key: "1048576", label: "E: Data", offset: 1048576, size: 1e9, fs: "NTFS" },
  scan: { files: [{ id: 40, name: "a.jpg", dir: "Foto", size: 10, modified: null, deleted: true, chance: "good" }], badSectors: 0, cancelled: false },
};

describe("session", () => {
  it("round-trips and finds its disk by identity, not number", () => {
    const back = parseSession(JSON.stringify(s));
    expect(back.scan.files[0].name).toBe("a.jpg");
    expect(sessionDisk(back, [{ ...d, number: 9 }])?.number).toBe(9);
    expect(sessionDisk(back, [{ ...d, serial: "OTHER" }])).toBeUndefined();
  });

  it("rejects junk and foreign files", () => {
    expect(() => parseSession("{nope")).toThrow("rusak");
    expect(() => parseSession(JSON.stringify({ ...s, version: 2 }))).toThrow("bukan sesi");
    expect(() => parseSession(JSON.stringify({ ...s, scan: {} }))).toThrow("bukan sesi");
  });

  it("file name is safe", () => {
    expect(sessionName({ ...s, disk: { ...s.disk, model: 'WD "My"/Book' } })).toMatch(/^Sesi-WD_My_Book-quick-[\w-]+\.drsession$/);
  });
});
