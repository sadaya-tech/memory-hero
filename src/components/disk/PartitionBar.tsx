import type { Disk, Partition } from "@/lib/types";
import { formatBytes } from "@/lib/format";
import { cn } from "@/lib/utils";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { t } from "@/lib/i18n";

const PALETTE = ["bg-part-1", "bg-part-2", "bg-part-3"];

export function partitionColor(p: Partition, i: number): string {
  if (p.fileSystem === null) return "bg-part-unalloc";
  if (p.fileSystem === "RAW") return "bg-warn";
  return PALETTE[i % PALETTE.length];
}

export function partitionName(p: Partition): string {
  if (p.fileSystem === null) return t("Belum dialokasikan", "Unallocated");
  const letter = p.driveLetter ? `${p.driveLetter}: ` : "";
  return `${letter}${p.label ?? p.typeName}`;
}

/** Proportional partition map; tiny partitions keep a minimum width so they stay hoverable. */
export function PartitionBar({ disk, tall }: { disk: Disk; tall?: boolean }) {
  return (
    <div className={cn("flex w-full gap-0.5 overflow-hidden rounded-md", tall ? "h-10" : "h-3")}>
      {disk.partitions.map((p, i) => (
        <Tooltip key={`${p.number}-${p.offsetBytes}`}>
          <TooltipTrigger asChild>
            <div
              tabIndex={tall ? 0 : -1}
              className={cn(
                "min-w-1.5 transition-opacity hover:opacity-80",
                partitionColor(p, i),
                tall && "flex items-center overflow-hidden px-2 text-xs font-medium text-white",
              )}
              style={{ flexGrow: p.sizeBytes, flexBasis: 0 }}
            >
              {tall && p.sizeBytes / disk.sizeBytes > 0.12 && (
                <span className="truncate drop-shadow">{partitionName(p)}</span>
              )}
            </div>
          </TooltipTrigger>
          <TooltipContent>
            <div className="font-medium">{partitionName(p)}</div>
            <div className="font-mono text-xs opacity-80">
              {formatBytes(p.sizeBytes)} · {p.fileSystem ?? "—"}
            </div>
          </TooltipContent>
        </Tooltip>
      ))}
    </div>
  );
}
