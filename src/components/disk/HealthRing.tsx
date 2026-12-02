import { cn } from "@/lib/utils";
import type { Status } from "@/lib/types";
import { t } from "@/lib/i18n";

export function healthStatus(score: number | null): Status {
  if (score === null) return "unknown";
  return score >= 70 ? "ok" : score >= 40 ? "warn" : "crit";
}

const STROKE: Record<Status, string> = {
  ok: "stroke-ok",
  warn: "stroke-warn",
  crit: "stroke-crit",
  unknown: "stroke-unknown",
};

/** SMART health score 0–100; null renders as "?" (SMART unavailable). */
export function HealthRing({ score, size = 56 }: { score: number | null; size?: number }) {
  const r = 22;
  const c = 2 * Math.PI * r;
  const status = healthStatus(score);
  return (
    <div
      className="relative shrink-0"
      style={{ width: size, height: size }}
      role="img"
      aria-label={score === null ? t("Kesehatan SMART tidak tersedia", "SMART health not available") : t(`Kesehatan SMART ${score} dari 100`, `SMART health ${score} of 100`)}
    >
      <svg viewBox="0 0 50 50" className="size-full -rotate-90">
        <circle cx="25" cy="25" r={r} fill="none" strokeWidth="4" className="stroke-muted" />
        {score !== null && (
          <circle
            cx="25" cy="25" r={r} fill="none" strokeWidth="4" strokeLinecap="round"
            className={cn(STROKE[status])}
            strokeDasharray={c}
            strokeDashoffset={c * (1 - score / 100)}
          />
        )}
      </svg>
      <span className="absolute inset-0 grid place-items-center font-mono text-sm font-semibold">
        {score ?? "?"}
      </span>
    </div>
  );
}
