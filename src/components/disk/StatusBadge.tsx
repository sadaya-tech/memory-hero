import type { Status } from "@/lib/types";
import { cn } from "@/lib/utils";
import { CircleAlert, CircleCheck, CircleHelp, OctagonAlert } from "lucide-react";

const STYLE: Record<Status, { cls: string; Icon: typeof CircleCheck }> = {
  ok: { cls: "bg-ok/15 text-ok border-ok/30", Icon: CircleCheck },
  warn: { cls: "bg-warn/15 text-warn border-warn/30", Icon: CircleAlert },
  crit: { cls: "bg-crit/15 text-crit border-crit/30", Icon: OctagonAlert },
  unknown: { cls: "bg-unknown/15 text-unknown border-unknown/30", Icon: CircleHelp },
};

export function StatusBadge({ status, label, className }: { status: Status; label: string; className?: string }) {
  const { cls, Icon } = STYLE[status];
  return (
    <span className={cn("inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-xs font-medium", cls, className)}>
      <Icon className="size-3.5" aria-hidden />
      {label}
    </span>
  );
}
