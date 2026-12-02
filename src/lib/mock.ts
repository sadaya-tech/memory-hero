import type { Disk, Partition, ProblemDevice, SmartAttribute } from "./types";

// Used when the UI runs outside Tauri (plain `pnpm dev` in a browser).

const MB = 1_000_000;

function smart(overrides: Partial<Record<number, Partial<SmartAttribute>>> = {}): SmartAttribute[] {
  const base: SmartAttribute[] = [
    { id: 1, name: "Raw Read Error Rate", current: 100, worst: 100, threshold: 16, raw: 0 },
    { id: 5, name: "Reallocated Sectors Count", current: 100, worst: 100, threshold: 5, raw: 0 },
    { id: 9, name: "Power-On Hours", current: 97, worst: 97, threshold: 0, raw: 3120 },
    { id: 12, name: "Power Cycle Count", current: 99, worst: 99, threshold: 0, raw: 842 },
    { id: 194, name: "Temperature (°C)", current: 64, worst: 52, threshold: 0, raw: 36 },
    { id: 197, name: "Current Pending Sector Count", current: 100, worst: 100, threshold: 0, raw: 0 },
    { id: 198, name: "Offline Uncorrectable", current: 100, worst: 100, threshold: 0, raw: 0 },
    { id: 199, name: "UDMA CRC Error Count", current: 200, worst: 200, threshold: 0, raw: 0 },
  ];
  return base.map((a) => ({ ...a, ...overrides[a.id] }));
}

function part(
  number: number,
  offsetBytes: number,
  sizeBytes: number,
  rest: Omit<Partition, "number" | "offsetBytes" | "sizeBytes">,
): Partition {
  return { number, offsetBytes, sizeBytes, ...rest };
}

export const mockDisks: Disk[] = [
  {
    number: 0,
    model: "Samsung SSD 970 EVO Plus 500GB",
    serial: "S4EVNX0N912345A",
    firmware: "2B2QEXM7",
    busType: "NVMe",
    mediaType: "SSD",
    sizeBytes: 500_107_862_016,
    logicalSectorSize: 512,
    physicalSectorSize: 512,
    partitionStyle: "GPT",
    isOffline: false,
    isReadOnly: false,
    isSystem: true,
    healthScore: 96,
    partitions: [
      part(1, 1 * MB, 100 * MB, { fileSystem: "FAT32", typeName: "EFI System", isHidden: true }),
      part(2, 101 * MB, 16 * MB, { fileSystem: "Unknown", typeName: "Microsoft Reserved", isHidden: true }),
      part(3, 117 * MB, 499_200 * MB, { fileSystem: "NTFS", typeName: "Basic data", label: "Windows", driveLetter: "C" }),
      part(4, 499_317 * MB, 790 * MB, { fileSystem: "NTFS", typeName: "Recovery", isHidden: true }),
    ],
    smart: [],
    diagnosis: {
      status: "ok",
      title: "Sehat",
      whatHappened: "Ini disk sistem (tempat Windows terpasang). Semua partisi terbaca normal.",
      recommendation: "Tidak perlu tindakan. Disk sistem tidak bisa dipakai sebagai sumber pemulihan.",
    },
  },
  {
    number: 1,
    model: "WD Elements 25A3 USB Device",
    serial: "57584B31453932",
    firmware: "1021",
    busType: "USB",
    mediaType: "HDD",
    sizeBytes: 2_000_365_289_472,
    logicalSectorSize: 512,
    physicalSectorSize: 4096,
    partitionStyle: "GPT",
    isOffline: false,
    isReadOnly: false,
    isSystem: false,
    healthScore: null,
    partitions: [
      part(1, 1 * MB, 16 * MB, { fileSystem: "Unknown", typeName: "Microsoft Reserved", isHidden: true }),
      part(2, 17 * MB, 2_000_348 * MB, { fileSystem: "NTFS", typeName: "Basic data", label: "Elements" }),
    ],
    smart: [],
    diagnosis: {
      status: "warn",
      title: "Tanpa drive letter",
      whatHappened:
        "Disk dan partisinya sehat, tapi partisi tidak diberi huruf drive (mis. E:), jadi tidak muncul di File Explorer.",
      recommendation: "Berikan huruf drive. Aman: tidak mengubah isi data.",
      primaryAction: { id: "assign-letter", label: "Berikan huruf drive", writesToDisk: true },
    },
  },
  {
    number: 2,
    model: "ST1000DM010-2EP102",
    serial: "Z9A1B2C3",
    firmware: "CC46",
    busType: "SATA",
    mediaType: "HDD",
    sizeBytes: 1_000_204_886_016,
    logicalSectorSize: 512,
    physicalSectorSize: 4096,
    partitionStyle: "MBR",
    isOffline: true,
    isReadOnly: false,
    isSystem: false,
    healthScore: 91,
    partitions: [
      part(1, 1 * MB, 1_000_202 * MB, { fileSystem: "NTFS", typeName: "Basic data", label: "DATA" }),
    ],
    smart: smart({ 9: { raw: 18_430, current: 80, worst: 80 } }),
    diagnosis: {
      status: "warn",
      title: "Offline",
      whatHappened:
        "Windows mendeteksi disk ini tapi menonaktifkannya (Offline). Penyebab umum: signature disk bentrok dengan disk lain, atau kebijakan SAN.",
      recommendation: "Online-kan disk. Data tidak diubah, hanya status disk di Windows.",
      primaryAction: { id: "online-disk", label: "Online-kan disk", writesToDisk: true },
    },
  },
  {
    number: 3,
    model: "TOSHIBA External USB 3.0",
    serial: "20180731012345F",
    firmware: "5438",
    busType: "USB",
    mediaType: "HDD",
    sizeBytes: 1_000_170_586_112,
    logicalSectorSize: 512,
    physicalSectorSize: 4096,
    partitionStyle: "RAW",
    isOffline: false,
    isReadOnly: false,
    isSystem: false,
    healthScore: null,
    partitions: [part(0, 0, 1_000_170_586_112, { fileSystem: null, typeName: "Unallocated" })],
    smart: [],
    diagnosis: {
      status: "warn",
      title: "Belum diinisialisasi",
      whatHappened:
        "Tabel partisi (MBR/GPT) disk ini hilang atau rusak, jadi Windows menganggapnya disk kosong. Datanya kemungkinan besar masih ada.",
      recommendation:
        "JANGAN klik \"Initialize\" di Disk Management. Jalankan Deep Scan untuk mencari partisi yang hilang.",
      primaryAction: { id: "deep-scan", label: "Cari partisi hilang", writesToDisk: false },
    },
  },
  {
    number: 4,
    model: "SanDisk Ultra USB 3.0",
    serial: "4C530001230512108245",
    firmware: "1.00",
    busType: "USB",
    mediaType: "SSD",
    sizeBytes: 61_530_439_680,
    logicalSectorSize: 512,
    physicalSectorSize: 512,
    partitionStyle: "MBR",
    isOffline: false,
    isReadOnly: false,
    isSystem: false,
    healthScore: null,
    partitions: [
      part(1, 1 * MB, 61_529 * MB, { fileSystem: "RAW", typeName: "Basic data", driveLetter: "F" }),
    ],
    smart: [],
    diagnosis: {
      status: "warn",
      title: "Filesystem rusak (RAW)",
      whatHappened:
        "Partisinya ada, tapi struktur filesystem-nya rusak, jadi Windows meminta format saat dibuka.",
      recommendation: "JANGAN format dulu. Pindai dan pulihkan file ke disk lain, baru format setelahnya.",
      primaryAction: { id: "scan-recover", label: "Pindai & pulihkan file", writesToDisk: false },
    },
  },
  {
    number: 5,
    model: "WDC WD10EZEX-08WN4A0",
    serial: "WD-WCC6Y1234567",
    firmware: "01.01A01",
    busType: "SATA",
    mediaType: "HDD",
    sizeBytes: 1_000_204_886_016,
    logicalSectorSize: 512,
    physicalSectorSize: 4096,
    partitionStyle: "GPT",
    isOffline: false,
    isReadOnly: false,
    isSystem: false,
    healthScore: 18,
    partitions: [
      part(1, 1 * MB, 16 * MB, { fileSystem: "Unknown", typeName: "Microsoft Reserved", isHidden: true }),
      part(2, 17 * MB, 600_000 * MB, { fileSystem: "NTFS", typeName: "Basic data", label: "Foto", driveLetter: "G" }),
      part(3, 600_017 * MB, 400_187 * MB, { fileSystem: null, typeName: "Unallocated" }),
    ],
    smart: smart({
      1: { current: 42, worst: 38, raw: 1_843_220 },
      5: { current: 3, worst: 3, raw: 1240, bad: true },
      9: { raw: 31_872, current: 64, worst: 64 },
      197: { current: 1, worst: 1, raw: 88, bad: true },
      198: { current: 1, worst: 1, raw: 61, bad: true },
    }),
    diagnosis: {
      status: "crit",
      title: "Disk kritis",
      whatHappened:
        "SMART menunjukkan banyak sektor rusak (1.240 dipindah, 88 menunggu). Disk ini sedang menurun secara fisik dan bisa mati kapan saja.",
      recommendation:
        "Kurangi pemakaian. Buat image (.img) disk ini ke disk lain dulu, lalu pindai dari image. Jika data sangat penting, pertimbangkan jasa data recovery profesional.",
      primaryAction: { id: "create-image", label: "Buat image disk", writesToDisk: false },
    },
  },
];

export const mockProblemDevices: ProblemDevice[] = [
  {
    name: "USB Mass Storage Device",
    pnpDeviceId: "USB\\VID_152D&PID_0578\\0000000000AB",
    configManagerErrorCode: 43,
    explanation:
      "Windows menghentikan perangkat ini karena melaporkan masalah (Code 43). Coba port USB lain, kabel lain, atau enclosure lain.",
  },
];
