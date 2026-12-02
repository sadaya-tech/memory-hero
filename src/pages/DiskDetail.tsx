import { useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import { AlertTriangle, ArrowLeft, Lightbulb, Info } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { DiskIcon, diskTypeLabel } from "@/components/disk/DiskIcon";
import { HealthRing } from "@/components/disk/HealthRing";
import { PartitionBar, partitionColor, partitionName } from "@/components/disk/PartitionBar";
import { StatusBadge } from "@/components/disk/StatusBadge";
import { ConfirmWriteDialog } from "@/components/disk/ConfirmWriteDialog";
import { LostPartitionScan } from "@/components/disk/LostPartitionScan";
import { Term } from "@/components/Term";
import { formatBytes } from "@/lib/format";
import { locale, t } from "@/lib/i18n";
import type { Disk } from "@/lib/types";
import { cn } from "@/lib/utils";
import { useApp } from "@/store/app";

export function DiskDetail() {
  const { id } = useParams();
  const disk = useApp((s) => s.disks.find((d) => d.number === Number(id)));
  const [params, setParams] = useSearchParams();
  // Own state, not just the URL: this page stays mounted while other pages change the URL.
  const [tab, setTab] = useState(params.get("tab") ?? "summary");
  const openTab = (t: string) => {
    setTab(t);
    setParams({ tab: t }, { replace: true });
  };

  if (!disk) {
    return (
      <div className="p-8">
        <p>{t("Disk tidak ditemukan. Mungkin sudah dicabut.", "Disk not found. It may have been unplugged.")}</p>
        <Button asChild variant="link" className="px-0"><Link to="/">{t("Kembali ke daftar disk", "Back to the disk list")}</Link></Button>
      </div>
    );
  }

  return (
    <div className="mx-auto flex max-w-6xl flex-col gap-6 p-8">
      <Button asChild variant="ghost" size="sm" className="-ml-2 w-fit text-muted-foreground">
        <Link to="/"><ArrowLeft aria-hidden />{t("Semua disk", "All disks")}</Link>
      </Button>

      <header className="flex items-center gap-4">
        <div className="grid size-14 place-items-center rounded-xl bg-muted text-muted-foreground">
          <DiskIcon disk={disk} className="size-6" />
        </div>
        <div className="min-w-0 flex-1">
          <h1 className="truncate text-2xl font-semibold tracking-tight">{disk.model}</h1>
          <p className="text-sm text-muted-foreground">
            Disk {disk.number} · {diskTypeLabel(disk)} · <span className="font-mono">{formatBytes(disk.sizeBytes)}</span>
          </p>
        </div>
        <StatusBadge status={disk.diagnosis.status} label={disk.diagnosis.title} />
        <HealthRing score={disk.healthScore} size={64} />
      </header>

      <Tabs key={disk.number} value={tab} onValueChange={openTab}>
        <TabsList>
          <TabsTrigger value="summary">{t("Ringkasan", "Summary")}</TabsTrigger>
          <TabsTrigger value="partitions">{t("Partisi", "Partitions")}</TabsTrigger>
          <TabsTrigger value="smart">SMART</TabsTrigger>
          <TabsTrigger value="tech">{t("Info teknis", "Technical info")}</TabsTrigger>
        </TabsList>
        <TabsContent value="summary" className="mt-4"><SummaryTab disk={disk} onOpenPartitions={() => openTab("partitions")} /></TabsContent>
        {/* forceMount: a running lost-partition scan must survive switching tabs */}
        <TabsContent value="partitions" forceMount className="mt-4"><PartitionsTab disk={disk} /></TabsContent>
        <TabsContent value="smart" className="mt-4"><SmartTab disk={disk} /></TabsContent>
        <TabsContent value="tech" className="mt-4"><TechTab disk={disk} /></TabsContent>
      </Tabs>
    </div>
  );
}

// Plain-language impact text for each write action, shown in the confirm dialog.
const writeImpact = (id: string) =>
  ({
    "assign-letter": t("Windows akan memberi huruf drive ke partisi ini. Isi file tidak diubah.", "Windows will give this partition a drive letter. File contents are not changed."),
    "online-disk": t(
      "Status disk di Windows diubah menjadi Online. Jika signature bentrok, Windows akan membuat signature baru (4 byte di MBR). Isi file tidak diubah.",
      "The disk is set to Online in Windows. If its signature collides, Windows writes a new one (4 bytes in the MBR). File contents are not changed.",
    ),
    "clear-readonly": t(
      "Atribut read-only disk di Windows dimatikan sehingga disk bisa ditulis lagi. Isi file tidak diubah. Jika disk sendiri yang mengunci diri karena rusak, aksi ini tidak akan berhasil.",
      "The Windows read-only attribute is cleared so the disk can be written again. File contents are not changed. If the disk locked itself because it is failing, this will not work.",
    ),
  })[id];
const READ_ACTION_ROUTE: Record<string, string> = {
  "scan-recover": "/recovery",
  "create-image": "/imaging",
};

function SummaryTab({ disk, onOpenPartitions }: { disk: Disk; onOpenPartitions: () => void }) {
  const { diagnosis: dx } = disk;
  const navigate = useNavigate();
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const action = dx.primaryAction;

  async function fix() {
    if (!action) return;
    setConfirmOpen(false);
    setError(null);
    setBusy(true);
    const { addLog, refresh } = useApp.getState();
    const name = `${action.label} di Disk ${disk.number}`;
    useApp.setState({ runningOperation: name });
    try {
      await invoke("quick_fix", { number: disk.number, action: action.id, partition: action.partition ?? null });
      addLog({ action: name, status: "ok", detail: `${dx.title}: ${writeImpact(action.id) ?? action.label}` });
      await refresh();
    } catch (e) {
      setError(String(e));
      addLog({ action: name, status: "error", detail: String(e) });
    } finally {
      setBusy(false);
      useApp.setState({ runningOperation: null });
    }
  }

  const run = () => {
    if (!action) return;
    if (action.writesToDisk) setConfirmOpen(true);
    else if (action.id === "deep-scan") onOpenPartitions();
    else navigate(`${READ_ACTION_ROUTE[action.id] ?? "/recovery"}?disk=${disk.number}`);
  };

  return (
    <div className="grid gap-4 md:grid-cols-2">
      <section className="rounded-xl border bg-card p-5">
        <h2 className="flex items-center gap-2 font-medium"><Info className="size-4 text-muted-foreground" aria-hidden />{t("Apa yang terjadi", "What happened")}</h2>
        <p className="mt-2 text-sm leading-relaxed text-muted-foreground">{dx.whatHappened}</p>
      </section>
      <section className={cn("rounded-xl border bg-card p-5", dx.status === "crit" && "border-crit/40")}>
        <h2 className="flex items-center gap-2 font-medium"><Lightbulb className="size-4 text-muted-foreground" aria-hidden />{t("Apa yang disarankan", "What we recommend")}</h2>
        <p className="mt-2 text-sm leading-relaxed text-muted-foreground">{dx.recommendation}</p>
        {action && (
          <Button className="mt-4" onClick={run} disabled={busy || (action.writesToDisk && !isTauri())}>{busy ? t("Memproses…", "Working…") : action.label}</Button>
        )}
        {action?.writesToDisk && !isTauri() && <p className="mt-2 text-sm text-muted-foreground">{t("Hanya tersedia di aplikasi Windows.", "Only available in the Windows app.")}</p>}
        {error && (
          <p role="alert" className="mt-3 flex gap-2 text-sm text-crit">
            <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
            {error}
          </p>
        )}
      </section>
      {action?.writesToDisk && (
        <ConfirmWriteDialog
          disk={disk}
          actionLabel={action.label}
          impact={writeImpact(action.id) ?? t("Aksi ini mengubah data pada disk.", "This action changes data on the disk.")}
          open={confirmOpen}
          onOpenChange={setConfirmOpen}
          onConfirm={() => void fix()}
        />
      )}
    </div>
  );
}

function PartitionsTab({ disk }: { disk: Disk }) {
  return (
    <div className="flex flex-col gap-4">
      <div className="rounded-xl border bg-card p-5">
        <div className="mb-3 text-sm text-muted-foreground">
          {t("Gaya tabel partisi:", "Partition table style:")}{" "}
          <Term tip={t("Cara disk mencatat daftar partisinya. MBR (lama, maks 2 TB) atau GPT (modern). RAW berarti tidak ada tabel partisi yang terbaca.", "How the disk records its list of partitions: MBR (older, up to 2 TB) or GPT (modern). RAW means no readable partition table.")}>
            {disk.partitionStyle}
          </Term>
        </div>
        <PartitionBar disk={disk} tall />
      </div>
      <div className="rounded-xl border bg-card">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead className="pl-5">{t("Partisi", "Partition")}</TableHead>
              <TableHead>{t("Tipe", "Type")}</TableHead>
              <TableHead><Term tip={t("Format penyimpanan file di partisi. RAW berarti Windows tidak bisa membacanya.", "How files are stored on the partition. RAW means Windows cannot read it.")}>Filesystem</Term></TableHead>
              <TableHead className="text-right">Offset</TableHead>
              <TableHead className="pr-5 text-right">{t("Ukuran", "Size")}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {disk.partitions.map((p, i) => (
              <TableRow key={`${p.number}-${p.offsetBytes}`}>
                <TableCell className="pl-5">
                  <span className="flex items-center gap-2">
                    <span className={cn("size-2.5 rounded-sm", partitionColor(p, i))} aria-hidden />
                    {partitionName(p)}
                    {p.isHidden && <span className="text-xs text-muted-foreground">{t("(tersembunyi)", "(hidden)")}</span>}
                  </span>
                </TableCell>
                <TableCell>{p.typeName}</TableCell>
                <TableCell className={cn(p.fileSystem === "RAW" && "font-medium text-warn")}>{p.fileSystem ?? "—"}</TableCell>
                <TableCell className="text-right font-mono">{formatBytes(p.offsetBytes)}</TableCell>
                <TableCell className="pr-5 text-right font-mono">{formatBytes(p.sizeBytes)}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      <LostPartitionScan disk={disk} />
    </div>
  );
}

function SmartTab({ disk }: { disk: Disk }) {
  if (disk.smart.length === 0) {
    return (
      <div className="rounded-xl border bg-card p-5 text-sm text-muted-foreground">
        {t("Data SMART tidak tersedia untuk disk ini.", "SMART data is not available for this disk.")}
        {disk.busType === "USB" && t(" Banyak adaptor USB tidak meneruskan data SMART dari disk di dalamnya.", " Many USB adapters do not pass on SMART data from the disk inside.")}
        {disk.busType === "NVMe" && t(" Data kesehatan NVMe akan ditampilkan di versi berikutnya.", " NVMe health data will be shown in a later version.")}
      </div>
    );
  }
  return (
    <div className="rounded-xl border bg-card">
      <p className="border-b p-5 text-sm text-muted-foreground">
        <Term tip={t("Self-Monitoring, Analysis and Reporting Technology: catatan kesehatan yang disimpan disk tentang dirinya sendiri.", "Self-Monitoring, Analysis and Reporting Technology: the health record a disk keeps about itself.")}>SMART</Term>{" "}
        {t("adalah laporan kesehatan dari disk itu sendiri. Baris yang ditandai merah menunjukkan tanda kerusakan.", "is the health report from the disk itself. Rows marked red show signs of damage.")}
      </p>
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead className="pl-5">ID</TableHead>
            <TableHead>{t("Atribut", "Attribute")}</TableHead>
            <TableHead className="text-right"><Term tip={t("Nilai normalisasi saat ini (biasanya 100 atau 200 = baik). Turun seiring memburuk.", "Current normalized value (usually 100 or 200 = good). Drops as things get worse.")}>{t("Saat ini", "Current")}</Term></TableHead>
            <TableHead className="text-right"><Term tip={t("Nilai terburuk yang pernah tercatat.", "The worst value ever recorded.")}>{t("Terburuk", "Worst")}</Term></TableHead>
            <TableHead className="text-right"><Term tip={t("Batas dari pabrik. Jika 'Saat ini' turun sampai batas ini, disk dianggap gagal.", "Factory limit. If 'Current' drops to this value, the disk counts as failed.")}>Threshold</Term></TableHead>
            <TableHead className="pr-5 text-right"><Term tip={t("Angka mentah, mis. jumlah sektor rusak atau jam pemakaian.", "Raw number, e.g. count of bad sectors or power-on hours.")}>{t("Nilai mentah", "Raw value")}</Term></TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {disk.smart.map((a) => (
            <TableRow key={a.id} className={cn(a.bad && "bg-crit/10 text-crit hover:bg-crit/15")}>
              <TableCell className="pl-5 font-mono">{a.id.toString(16).toUpperCase().padStart(2, "0")}</TableCell>
              <TableCell className={cn(a.bad && "font-medium")}>{a.name}</TableCell>
              <TableCell className="text-right font-mono">{a.current}</TableCell>
              <TableCell className="text-right font-mono">{a.worst}</TableCell>
              <TableCell className="text-right font-mono">{a.threshold}</TableCell>
              <TableCell className="pr-5 text-right font-mono">{a.raw.toLocaleString(locale())}</TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </div>
  );
}

function TechTab({ disk }: { disk: Disk }) {
  const sectors = Math.floor(disk.sizeBytes / disk.logicalSectorSize);
  const rows: [string, string, string?][] = [
    ["Path", `\\\\.\\PhysicalDrive${disk.number}`],
    ["Model", disk.model],
    ["Serial", disk.serial],
    ["Firmware", disk.firmware],
    ["Interface", disk.busType],
    [t("Kapasitas", "Capacity"), `${disk.sizeBytes.toLocaleString(locale())} ${t("byte", "bytes")} (${formatBytes(disk.sizeBytes)})`],
    [t("Sektor logis", "Logical sector"), `${disk.logicalSectorSize} ${t("byte", "bytes")}`, t("Ukuran sektor yang dilihat Windows.", "Sector size as Windows sees it.")],
    [t("Sektor fisik", "Physical sector"), `${disk.physicalSectorSize} ${t("byte", "bytes")}`, t("Ukuran sektor asli di permukaan disk. 4096 = disk Advanced Format.", "Actual sector size on the disk surface. 4096 = Advanced Format disk.")],
    [t("Jumlah sektor", "Sector count"), sectors.toLocaleString(locale())],
    ["Status", `${disk.isOffline ? "Offline" : "Online"}${disk.isReadOnly ? ", read-only" : ""}`],
    [t("Disk sistem", "System disk"), disk.isSystem ? t("Ya", "Yes") : t("Tidak", "No")],
  ];
  return (
    <dl className="grid grid-cols-[max-content_1fr] gap-x-8 gap-y-3 rounded-xl border bg-card p-5 text-sm">
      {rows.map(([k, v, tip]) => (
        <div key={k} className="contents">
          <dt className="text-muted-foreground">{tip ? <Term tip={tip}>{k}</Term> : k}</dt>
          <dd className="font-mono break-all">{v}</dd>
        </div>
      ))}
    </dl>
  );
}
