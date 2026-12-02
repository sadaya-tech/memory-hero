import { Link } from "react-router";
import type { Disk } from "@/lib/types";
import { formatBytes } from "@/lib/format";
import { DiskIcon, diskTypeLabel } from "./DiskIcon";
import { HealthRing } from "./HealthRing";
import { PartitionBar } from "./PartitionBar";
import { StatusBadge } from "./StatusBadge";
import { cn } from "@/lib/utils";

export function DiskCard({ disk }: { disk: Disk }) {
  return (
    <Link
      to={`/disk/${disk.number}`}
      className="group flex flex-col gap-4 rounded-xl border bg-card p-5 transition-colors hover:border-primary/50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
    >
      <div className="flex items-start gap-4">
        <div className="grid size-11 shrink-0 place-items-center rounded-lg bg-muted text-muted-foreground">
          <DiskIcon disk={disk} className="size-5" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="truncate font-medium" title={disk.model}>{disk.model}</div>
          <div className="mt-0.5 text-sm text-muted-foreground">
            Disk {disk.number} · {diskTypeLabel(disk)} · <span className="font-mono">{formatBytes(disk.sizeBytes)}</span>
          </div>
          <StatusBadge className="mt-2" status={disk.diagnosis.status} label={disk.diagnosis.title} />
        </div>
        <HealthRing score={disk.healthScore} />
      </div>
      <PartitionBar disk={disk} />
      <FsBadges disk={disk} />
    </Link>
  );
}

/** One chip per filesystem on the disk; ones that block reading (RAW, encrypted) stand out. */
function FsBadges({ disk }: { disk: Disk }) {
  const kinds = [...new Set(disk.partitions.map((p) => p.fileSystem).filter((f) => f && f !== "Unknown"))];
  if (!kinds.length) return null;
  return (
    <div className="-mt-1 flex flex-wrap gap-1.5">
      {kinds.map((f) => (
        <span key={f} className={cn("rounded-md border px-1.5 py-0.5 font-mono text-[11px]",
          f === "RAW" || f === "APFS Encrypted" ? "border-warn/30 bg-warn/10 text-warn" : "text-muted-foreground")}>
          {f}
        </span>
      ))}
    </div>
  );
}
