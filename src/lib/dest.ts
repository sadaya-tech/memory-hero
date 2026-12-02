import type { Disk } from "./types";
import { t } from "./i18n";

/** Why `dest` is not acceptable, or null. Recovered files must never land on the disk being rescued. */
export function destProblem(dest: string, disk: Disk | undefined): string | null {
  const d = dest.trim();
  if (!d) return t("Pilih folder tujuan.", "Choose a destination folder.");
  const letter = /^([A-Za-z]):[\\/]/.exec(d)?.[1]?.toUpperCase();
  if (!letter && !d.startsWith("\\\\")) return t("Tulis path lengkap, misalnya E:\\Hasil Pemulihan.", "Enter a full path, for example E:\\Recovered.");
  if (letter && disk?.partitions.some((p) => p.driveLetter?.toUpperCase() === letter))
    return t(
      `Drive ${letter}: ada di disk yang sedang dipulihkan. Menyimpan ke sana bisa menimpa file yang ingin diselamatkan. Pilih drive di disk lain.`,
      `Drive ${letter}: is on the disk being recovered. Saving there can overwrite the files you want back. Choose a drive on another disk.`,
    );
  return null;
}
