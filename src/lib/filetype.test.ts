import { describe, expect, it } from "vitest";
import { dedupe, extOf, kindOf } from "./filetype";
import type { FoundFile } from "./types";

const f = (id: number, name: string, over: Partial<FoundFile> = {}): FoundFile => ({ id, name, dir: "Foto", size: 100, modified: null, deleted: true, chance: "unknown", ...over });

describe("kindOf", () => {
  it("groups by extension, case-insensitive", () => {
    expect(kindOf("IMG_1.JPG")).toBe("photo");
    expect(kindOf("a.tar.gz")).toBe("archive");
    expect(kindOf("clip.mov")).toBe("video");
    expect(kindOf("rekap.xlsx")).toBe("document");
    expect(kindOf("README")).toBe("other");
    expect(kindOf(".bashrc")).toBe("other");
    expect(extOf(".bashrc")).toBe("");
  });
});

describe("dedupe", () => {
  it("merges Deep Scan copies by type, size and fingerprint only", () => {
    const files = [f(1, "f1.jpg", { hash: 7 }), f(2, "f2.jpg", { hash: 7 }), f(3, "f3.jpg", { hash: 8 }), f(4, "f4.jpg", { hash: 7, size: 101 }), f(5, "f5.png", { hash: 7 })];
    expect(dedupe(files).map((x) => x.id)).toEqual([1, 3, 4, 5]);
  });

  it("merges Quick Scan records of one path, keeping the best chance in the first slot", () => {
    const files = [f(1, "a.docx", { chance: "poor" }), f(2, "b.docx"), f(3, "A.docx", { chance: "good" }), f(4, "a.docx", { dir: "Lain" })];
    expect(dedupe(files).map((x) => x.id)).toEqual([3, 2, 4]);
  });

  it("never merges old Deep Scan results without a fingerprint", () => {
    expect(dedupe([f(1, "f1.jpg"), f(2, "f2.jpg")])).toHaveLength(2);
  });
});
