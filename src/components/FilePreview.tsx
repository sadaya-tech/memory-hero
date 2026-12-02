import { useEffect, useState } from "react";
import { AlertTriangle, Loader2, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { formatBytes } from "@/lib/format";
import { t } from "@/lib/i18n";

const IMAGE: Record<string, string> = {
  jpg: "image/jpeg", jpeg: "image/jpeg", png: "image/png", gif: "image/gif", bmp: "image/bmp", webp: "image/webp", ico: "image/x-icon",
};
/** What WebView2 can play; MOV/M4V are the same container as MP4. */
const VIDEO: Record<string, string> = { mp4: "video/mp4", m4v: "video/mp4", mov: "video/mp4", webm: "video/webm" };
const VIDEO_OTHER = new Set(["avi", "mkv", "wmv", "flv", "3gp", "mpg", "mpeg", "ts"]);
const TEXT = new Set(["txt", "csv", "log", "md", "json", "xml", "html", "htm", "ini", "cfg", "conf", "yml", "yaml", "js", "ts", "css", "py", "c", "h", "cpp", "java", "sql", "srt", "bat", "ps1"]);
/** Whole file is read for images/PDF; text shows only the start. */
export const MAX_MEDIA = 25 << 20;
export const MAX_TEXT = 64 << 10;

export function previewKind(name: string): { kind: "image" | "pdf" | "text" | "video"; mime: string } | null {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (IMAGE[ext]) return { kind: "image", mime: IMAGE[ext] };
  if (VIDEO[ext]) return { kind: "video", mime: VIDEO[ext] };
  if (ext === "pdf") return { kind: "pdf", mime: "application/pdf" };
  if (TEXT.has(ext)) return { kind: "text", mime: "text/plain" };
  return null;
}

type State = { status: "loading" } | { status: "error"; message: string } | { status: "ok"; url?: string; text?: string };

/** `load(max)` returns the first `max` bytes of the file from the source disk; `openVideo(mime)`
 * opens it for streaming and returns a URL the video element can seek in. */
export function FilePreview({ name, size, load, openVideo, onClose }: {
  name: string;
  size: number;
  load: (max: number) => Promise<ArrayBuffer>;
  openVideo: (mime: string) => Promise<string>;
  onClose: () => void;
}) {
  const kind = previewKind(name);
  const unplayable = !kind && VIDEO_OTHER.has(name.split(".").pop()?.toLowerCase() ?? "");
  // Videos stream in pieces, so their size does not matter.
  const tooBig = kind && (kind.kind === "image" || kind.kind === "pdf") && size > MAX_MEDIA;
  const [state, setState] = useState<State>({ status: "loading" });
  const [broken, setBroken] = useState(false);

  useEffect(() => {
    if (!kind || tooBig) return;
    let live = true;
    let url: string | undefined;
    setState({ status: "loading" });
    setBroken(false);
    if (kind.kind === "video") {
      openVideo(kind.mime)
        .then((src) => live && setState({ status: "ok", url: src }))
        .catch((e) => live && setState({ status: "error", message: String(e) }));
      return () => {
        live = false;
      };
    }
    load(kind.kind === "text" ? MAX_TEXT : MAX_MEDIA)
      .then((buf) => {
        if (!live) return;
        if (kind.kind === "text") setState({ status: "ok", text: new TextDecoder().decode(buf) });
        else setState({ status: "ok", url: (url = URL.createObjectURL(new Blob([buf], { type: kind.mime }))) });
      })
      .catch((e) => live && setState({ status: "error", message: String(e) }));
    return () => {
      live = false;
      if (url) URL.revokeObjectURL(url);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- reload only when the file changes
  }, [name, size, load, openVideo]);

  const note = (msg: string, warn = false) => (
    <p className={warn ? "flex gap-2 text-sm text-warn" : "text-sm text-muted-foreground"}>
      {warn && <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />}
      {msg}
    </p>
  );

  return (
    <aside className="flex min-w-0 flex-col gap-3 rounded-lg border p-3" aria-label={t("Pratinjau", "Preview")}>
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="truncate font-medium" title={name}>{name}</div>
          <div className="font-mono text-xs text-muted-foreground">{formatBytes(size)}</div>
        </div>
        <Button variant="ghost" size="icon" onClick={onClose} aria-label={t("Tutup pratinjau", "Close preview")}><X aria-hidden /></Button>
      </div>
      {unplayable ? note(t("Format video ini tidak bisa diputar di pratinjau. Pulihkan dulu, lalu buka dengan pemutar video.", "This video format cannot be played in the preview. Recover it, then open it in a video player."))
        : !kind ? note(t("Pratinjau tersedia untuk gambar, video, PDF, dan file teks.", "Preview is available for images, videos, PDFs and text files."))
        : tooBig ? note(t(`Terlalu besar untuk pratinjau (maks ${formatBytes(MAX_MEDIA)}). Pulihkan dulu untuk membukanya.`, `Too large to preview (max ${formatBytes(MAX_MEDIA)}). Recover it to open it.`))
        : state.status === "loading" ? <p className="flex items-center gap-2 text-sm text-muted-foreground"><Loader2 className="size-4 animate-spin" aria-hidden />{t("Membaca dari disk…", "Reading from disk…")}</p>
        : state.status === "error" ? note(state.message, true)
        : kind.kind === "image" ? (
          broken ? note(t("Gambar tidak bisa ditampilkan. File ini kemungkinan rusak atau sudah tertimpa sebagian.", "The image cannot be shown. This file is probably damaged or partly overwritten."), true)
            : <img src={state.url} alt={name} className="max-h-[60vh] w-full rounded object-contain" onError={() => setBroken(true)} />
        ) : kind.kind === "video" ? (
          broken ? note(t("Video tidak bisa diputar. Codec-nya tidak didukung, atau file ini rusak atau tertimpa sebagian.", "The video cannot be played. Its codec is not supported, or the file is damaged or partly overwritten."), true)
            : <video src={state.url} controls preload="metadata" className="max-h-[60vh] w-full rounded bg-black" onError={() => setBroken(true)} />
        ) : kind.kind === "pdf" ? (
          <iframe src={state.url} title={name} className="h-[60vh] w-full rounded bg-white" />
        ) : (
          <>
            <pre className="max-h-[60vh] overflow-auto rounded bg-muted p-2 font-mono text-xs whitespace-pre-wrap break-words">{state.text}</pre>
            {size > MAX_TEXT && note(t(`Hanya ${formatBytes(MAX_TEXT)} pertama yang ditampilkan.`, `Only the first ${formatBytes(MAX_TEXT)} is shown.`))}
          </>
        )}
    </aside>
  );
}
