import type { Disk } from "@/lib/types";
import { Cpu, HardDrive, MemoryStick, Usb } from "lucide-react";

export function DiskIcon({ disk, className }: { disk: Disk; className?: string }) {
  const Icon =
    disk.busType === "NVMe" ? Cpu : disk.busType === "USB" ? Usb : disk.mediaType === "SSD" ? MemoryStick : HardDrive;
  return <Icon className={className} aria-hidden />;
}

export function diskTypeLabel(disk: Disk): string {
  if (disk.busType === "NVMe") return "NVMe SSD";
  if (disk.busType === "USB") return `USB ${disk.mediaType === "Unknown" ? "" : disk.mediaType}`.trim();
  return `${disk.mediaType} ${disk.busType}`;
}
