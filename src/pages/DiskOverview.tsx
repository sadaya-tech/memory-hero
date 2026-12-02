import { useState } from "react";
import { AlertTriangle, ChevronDown, RefreshCw, ScanSearch, ShieldAlert } from "lucide-react";
import { Button } from "@/components/ui/button";
import { DiskCard } from "@/components/disk/DiskCard";
import { t } from "@/lib/i18n";
import { useApp } from "@/store/app";
import { PageHeader } from "./PageHeader";

export function DiskOverview() {
  const { disks, problemDevices, loading, error, refresh, rescanDevices, isAdmin } = useApp();

  if (!isAdmin) return <NeedsAdmin />;

  const allHealthy = !error && disks.length > 0 && disks.every((d) => d.diagnosis.status === "ok") && problemDevices.length === 0;

  return (
    <div className="mx-auto flex max-w-6xl flex-col gap-6 p-8">
      <PageHeader
        title={t("Disk", "Disks")}
        subtitle={t(`${disks.length} disk terdeteksi. Pilih disk untuk melihat diagnosis.`, `${disks.length} disk(s) detected. Pick a disk to see its diagnosis.`)}
        actions={
          <>
            <Button variant="outline" onClick={refresh} disabled={loading}>
              <RefreshCw className={loading ? "animate-spin" : undefined} aria-hidden />
              Refresh
            </Button>
            <Button variant="outline" onClick={rescanDevices} disabled={loading}>
              <ScanSearch aria-hidden />
              {t("Scan ulang perangkat", "Rescan devices")}
            </Button>
          </>
        }
      />

      {error && (
        <div role="alert" className="flex gap-3 rounded-xl border border-crit/40 bg-crit/10 p-4 text-sm">
          <AlertTriangle className="mt-0.5 size-5 shrink-0 text-crit" aria-hidden />
          <div>
            <div className="font-medium">{t("Daftar disk tidak bisa dibaca", "The disk list could not be read")}</div>
            <p className="mt-1 break-words text-muted-foreground">{error}</p>
          </div>
        </div>
      )}

      {problemDevices.map((dev) => (
        <div key={dev.pnpDeviceId} role="alert" className="flex gap-3 rounded-xl border border-warn/40 bg-warn/10 p-4">
          <AlertTriangle className="mt-0.5 size-5 shrink-0 text-warn" aria-hidden />
          <div className="text-sm">
            <div className="font-medium">
              {t("Perangkat bermasalah di Device Manager:", "Problem device in Device Manager:")} {dev.name}{" "}
              <span className="font-mono text-muted-foreground">(Code {dev.configManagerErrorCode})</span>
            </div>
            <p className="mt-1 text-muted-foreground">{dev.explanation}</p>
          </div>
        </div>
      ))}

      {allHealthy && (
        <div className="rounded-xl border border-ok/30 bg-ok/10 p-4 text-sm">
          {t("Tidak ada disk bermasalah. Semua disk yang terlihat oleh Windows dalam kondisi normal.", "No problem disks. Every disk Windows can see is in normal condition.")}
        </div>
      )}

      <div className="grid gap-4 md:grid-cols-2">
        {disks.map((d) => (
          <DiskCard key={d.number} disk={d} />
        ))}
      </div>

      <NotVisibleHelp />
    </div>
  );
}

const hwChecklist = () => [
  t("Coba kabel data dan kabel power lain.", "Try a different data cable and power cable."),
  t("Pindah ke port USB lain, sebaiknya port di belakang PC (langsung ke motherboard), bukan hub.", "Move to another USB port, preferably one at the back of the PC (straight on the motherboard), not a hub."),
  t("Untuk disk external: coba enclosure/casing lain. Banyak kasus ternyata enclosure-nya yang rusak.", "For an external disk: try another enclosure. Often the enclosure is what failed."),
  t("Untuk disk internal: cek apakah disk muncul di BIOS/UEFI.", "For an internal disk: check whether it shows up in the BIOS/UEFI."),
  t("Dengarkan disk: bunyi klik berulang atau tidak berputar sama sekali menandakan kerusakan mekanis.", "Listen to the disk: repeated clicking, or not spinning at all, means mechanical damage."),
  t("Coba di komputer lain.", "Try it on another computer."),
];

function NotVisibleHelp() {
  const [open, setOpen] = useState(false);
  return (
    <section className="rounded-xl border bg-card">
      <button
        className="flex w-full items-center justify-between gap-4 p-4 text-left text-sm font-medium"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        {t("Disk saya tidak ada di daftar ini", "My disk is not in this list")}
        <ChevronDown className={`size-4 transition-transform ${open ? "rotate-180" : ""}`} aria-hidden />
      </button>
      {open && (
        <div className="border-t p-4 text-sm">
          <p className="text-muted-foreground">
            {t(
              "Jika disk tidak terlihat sama sekali oleh Windows, masalahnya ada di level hardware dan di luar jangkauan software mana pun. Periksa hal berikut:",
              "If Windows cannot see the disk at all, the problem is in the hardware and beyond the reach of any software. Check the following:",
            )}
          </p>
          <ol className="mt-3 list-decimal space-y-1.5 pl-5">
            {hwChecklist().map((item) => (
              <li key={item}>{item}</li>
            ))}
          </ol>
          <p className="mt-3 text-muted-foreground">
            {t(
              "Jika semua sudah dicoba dan disk tetap tidak terdeteksi, bawa ke jasa data recovery profesional. Jangan membongkar disk sendiri, karena bisa memperkecil peluang data diselamatkan.",
              "If you have tried all of this and the disk is still not detected, take it to a professional data recovery service. Do not open the disk yourself: it lowers the chance of saving the data.",
            )}
          </p>
        </div>
      )}
    </section>
  );
}

function NeedsAdmin() {
  return (
    <div className="grid h-full place-items-center p-8">
      <div className="max-w-md text-center">
        <ShieldAlert className="mx-auto size-10 text-crit" aria-hidden />
        <h1 className="mt-4 text-xl font-semibold">{t("Perlu hak Administrator", "Administrator rights needed")}</h1>
        <p className="mt-2 text-sm text-muted-foreground">
          {t(
            'DiskRescue perlu membaca disk secara langsung, dan Windows hanya mengizinkannya untuk Administrator. Tutup aplikasi lalu jalankan dengan klik kanan → "Run as administrator".',
            'DiskRescue reads disks directly, and Windows only allows that for Administrators. Close the app, then right-click it → "Run as administrator".',
          )}
        </p>
      </div>
    </div>
  );
}
