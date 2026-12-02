// Mirrors the Rust structs in src-tauri/src/disk/mod.rs (serde camelCase).

export type Status = "ok" | "warn" | "crit" | "unknown";
export type BusType = "SATA" | "NVMe" | "USB" | "SAS" | "Unknown";
export type MediaType = "HDD" | "SSD" | "Unknown";
export type PartitionStyle = "MBR" | "GPT" | "RAW";

export interface Partition {
  number: number;
  offsetBytes: number;
  sizeBytes: number;
  /** null = unallocated gap */
  fileSystem: "NTFS" | "exFAT" | "FAT32" | "APFS" | "APFS Encrypted" | "HFS+" | "HFSX" | "CoreStorage" | "RAW" | "Unknown" | null;
  label?: string;
  driveLetter?: string;
  typeName: string; // e.g. "Basic data", "EFI System", "Unallocated"
  isHidden?: boolean;
}

export interface SmartAttribute {
  id: number;
  name: string;
  current: number;
  worst: number;
  threshold: number;
  raw: number;
  /** attribute is a known failure indicator and raw > 0 / current <= threshold */
  bad?: boolean;
}

export interface Diagnosis {
  status: Status;
  title: string; // short status label, e.g. "Offline"
  whatHappened: string;
  recommendation: string;
  primaryAction?: { id: string; label: string; writesToDisk: boolean; partition?: number };
}

export interface Disk {
  number: number; // \\.\PhysicalDriveN
  model: string;
  serial: string;
  firmware: string;
  busType: BusType;
  mediaType: MediaType;
  sizeBytes: number;
  logicalSectorSize: number;
  physicalSectorSize: number;
  partitionStyle: PartitionStyle;
  isOffline: boolean;
  isReadOnly: boolean;
  isSystem: boolean;
  /** 0–100, null when SMART is unavailable (common over USB bridges) */
  healthScore: number | null;
  partitions: Partition[];
  smart: SmartAttribute[];
  diagnosis: Diagnosis;
  /** Windows TRIMs this SSD, so deleted files are erased soon after deletion; null/absent = unknown */
  trim?: boolean | null;
}

export interface ProblemDevice {
  name: string;
  pnpDeviceId: string;
  configManagerErrorCode: number;
  explanation: string;
}

/** src-tauri/src/partition/scanner.rs */
export interface ScanProgress {
  doneBytes: number;
  totalBytes: number;
  badSectors: number;
  found: number;
}

export interface PartitionCandidate {
  fileSystem: "NTFS" | "exFAT" | "FAT32" | "Unknown";
  offsetBytes: number;
  sizeBytes: number;
  /** backup-boot: primary boot sector damaged; gpt-backup: from the backup GPT at the disk's end */
  source: "boot" | "backup-boot" | "gpt-backup";
  inTable: boolean;
}

export interface ScanOutcome {
  table: { style: PartitionStyle; fromBackup: boolean; entries: { offsetBytes: number; sizeBytes: number; typeName: string }[] };
  candidates: PartitionCandidate[];
  badSectors: number;
  cancelled: boolean;
}

/** src-tauri/src/ntfs.rs, fat.rs ("fragmented": deleted FAT/exFAT file whose contiguous layout is only a guess) */
export type RecoveryChance = "good" | "partial" | "poor" | "fragmented" | "unknown";

export interface FoundFile {
  /** NTFS: MFT record number. FAT32/exFAT: disk byte of the directory entry. Deep Scan: disk byte of the data */
  id: number;
  name: string;
  /** "/"-separated folder from the volume root; starts with "?" when the folder is unknown */
  dir: string;
  size: number;
  /** Unix ms */
  modified: number | null;
  deleted: boolean;
  chance: RecoveryChance;
  /** Deep Scan only: content fingerprint for spotting copies (absent in older sessions) */
  hash?: number;
}

export interface QuickScanOutcome {
  files: FoundFile[];
  badSectors: number;
  cancelled: boolean;
}

export interface RecoverOutcome {
  saved: number;
  failed: { path: string; reason: string }[];
  badSectors: number;
  cancelled: boolean;
}

/** src-tauri/src/carve.rs */
export interface DeepScanOutcome {
  /** exists: in clusters a live file uses on a readable NTFS volume (not deleted) */
  files: { offset: number; size: number; ext: string; exists: boolean; hash: number }[];
  badSectors: number;
  cancelled: boolean;
}

/** src-tauri/src/imaging.rs */
export interface ImagingOutcome {
  badSectors: number;
  pendingBytes: number;
  resumed: boolean;
  cancelled: boolean;
  mapPath: string;
}
