import { describe, expect, it } from "vitest";
import { previewKind } from "./FilePreview";

describe("previewKind", () => {
  it("maps extensions case-insensitively", () => {
    expect(previewKind("IMG_001.JPG")).toEqual({ kind: "image", mime: "image/jpeg" });
    expect(previewKind("f123.pdf")?.kind).toBe("pdf");
    expect(previewKind("catatan.txt")?.kind).toBe("text");
    expect(previewKind("VID_2025.MOV")).toEqual({ kind: "video", mime: "video/mp4" });
    expect(previewKind("klip.webm")?.mime).toBe("video/webm");
    expect(previewKind("film.avi")).toBeNull();
    expect(previewKind("arsip.zip")).toBeNull();
    expect(previewKind("tanpa-ekstensi")).toBeNull();
  });
});
