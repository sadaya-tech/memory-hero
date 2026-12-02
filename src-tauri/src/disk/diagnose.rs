//! Rules engine: disk facts → one status, a plain-language explanation and the safest next step.
//! Rules run in priority order; physical failure always wins because every other fix stresses the disk.

use super::smart::{self, PENDING, REALLOCATED, UNCORRECTABLE};
use super::{Action, Diagnosis, Disk};
use crate::i18n::{english, ts};

const GIB: u64 = 1 << 30;

fn action(id: &'static str, label: &'static str, writes_to_disk: bool) -> Action {
    Action { id, label, writes_to_disk, partition: None }
}
fn create_image() -> Action {
    action("create-image", ts("Buat image disk", "Create disk image"), false)
}
fn online_disk() -> Action {
    action("online-disk", ts("Online-kan disk", "Bring disk online"), true)
}
fn deep_scan() -> Action {
    action("deep-scan", ts("Cari partisi hilang", "Find lost partitions"), false)
}
fn scan_recover() -> Action {
    action("scan-recover", ts("Pindai & pulihkan file", "Scan & recover files"), false)
}
fn assign_letter() -> Action {
    action("assign-letter", ts("Berikan huruf drive", "Assign drive letter"), true)
}
fn clear_readonly() -> Action {
    action("clear-readonly", ts("Matikan read-only", "Clear read-only"), true)
}

/// MSFT_PhysicalDisk.HealthStatus
const HEALTH_WARNING: u16 = 1;
const HEALTH_UNHEALTHY: u16 = 2;
/// MSFT_Disk.OfflineReason
const OFFLINE_POLICY: u16 = 1;
const OFFLINE_COLLISION: u16 = 4;
const OFFLINE_WRITE_FAILURES: u16 = 6;

fn dx(status: &'static str, title: String, what: String, rec: String, action: Option<Action>) -> Diagnosis {
    Diagnosis { status, title, what_happened: what, recommendation: rec, primary_action: action }
}

pub fn diagnose(d: &Disk) -> Diagnosis {
    let realloc = smart::raw(&d.smart, REALLOCATED);
    let pending = smart::raw(&d.smart, PENDING);
    let uncorrectable = smart::raw(&d.smart, UNCORRECTABLE);
    let score = d.health_score.unwrap_or(100);

    // 1. Physical failure
    if d.predict_failure || d.storage_health == Some(HEALTH_UNHEALTHY) || score < 40 {
        let what = if realloc + pending + uncorrectable > 0 {
            let (r, p, u) = (count(realloc), count(pending), count(uncorrectable));
            t!(
                "SMART menunjukkan sektor rusak ({r} dipindah, {p} menunggu, {u} tidak terbaca). Disk ini sedang menurun secara fisik dan bisa mati kapan saja.",
                "SMART shows bad sectors ({r} reallocated, {p} pending, {u} uncorrectable). This disk is failing physically and could die at any moment."
            )
        } else if d.predict_failure {
            t!("Disk ini sendiri melaporkan bahwa ia akan segera gagal (SMART predict failure).", "The disk itself reports that it will fail soon (SMART predict failure).")
        } else {
            t!("Windows melaporkan disk ini dalam kondisi tidak sehat. Disk bisa mati kapan saja.", "Windows reports this disk as unhealthy. It could die at any moment.")
        };
        return dx("crit", t!("Disk kritis", "Disk critical"), what,
            t!(
                "Kurangi pemakaian. Buat image (.img) disk ini ke disk lain dulu, lalu pindai dari image. Jika data sangat penting, pertimbangkan jasa data recovery profesional.",
                "Use it as little as possible. Make an image (.img) of this disk on another disk first, then scan the image. If the data is very important, consider a professional data recovery service."
            ),
            Some(create_image()));
    }

    // 2. Offline
    if d.is_offline {
        let what = match d.offline_reason {
            Some(OFFLINE_COLLISION) => t!(
                "Windows menonaktifkan disk ini karena signature-nya sama dengan disk lain. Biasanya terjadi pada disk hasil clone.",
                "Windows took this disk offline because its signature matches another disk. This usually happens with cloned disks."
            ),
            Some(OFFLINE_POLICY) => t!(
                "Windows membiarkan disk ini Offline karena kebijakan SAN (disk baru tidak otomatis diaktifkan).",
                "Windows leaves this disk Offline because of the SAN policy (new disks are not brought online automatically)."
            ),
            Some(OFFLINE_WRITE_FAILURES) => t!(
                "Windows menonaktifkan disk ini karena terlalu banyak kegagalan tulis. Ini bisa tanda kerusakan fisik.",
                "Windows took this disk offline after too many write failures. This can be a sign of physical damage."
            ),
            _ => t!(
                "Windows mendeteksi disk ini tapi menonaktifkannya (Offline). Penyebab umum: signature disk bentrok dengan disk lain, atau kebijakan SAN.",
                "Windows detects this disk but has taken it Offline. Common causes: its signature collides with another disk, or the SAN policy."
            ),
        };
        if d.offline_reason == Some(OFFLINE_WRITE_FAILURES) {
            return dx("crit", t!("Offline (gagal tulis)", "Offline (write failures)"), what,
                t!("Jangan online-kan dulu. Buat image disk ini untuk mengamankan data.", "Do not bring it online yet. Make an image of this disk to secure the data."),
                Some(create_image()));
        }
        return dx("warn", "Offline".into(), what,
            t!("Online-kan disk. Data tidak diubah, hanya status disk di Windows.", "Bring the disk online. Data is not changed, only the disk's status in Windows."),
            Some(online_disk()));
    }

    // 3. No partition table
    if d.partition_style == "RAW" {
        return dx("warn", t!("Belum diinisialisasi", "Not initialized"),
            t!(
                "Tabel partisi (MBR/GPT) disk ini hilang atau rusak, jadi Windows menganggapnya disk kosong. Datanya kemungkinan besar masih ada.",
                "This disk's partition table (MBR/GPT) is missing or damaged, so Windows treats it as empty. The data is most likely still there."
            ),
            t!(
                "JANGAN klik \"Initialize\" di Disk Management. Jalankan Deep Scan untuk mencari partisi yang hilang.",
                "DO NOT click \"Initialize\" in Disk Management. Run a scan for lost partitions first."
            ),
            Some(deep_scan()));
    }

    // 4. Damaged filesystem
    if let Some(p) = d.partitions.iter().find(|p| p.file_system == Some("RAW")) {
        let letter = p.drive_letter.as_ref().map(|l| format!("{l}: ")).unwrap_or_default();
        let size = bytes(p.size_bytes);
        return dx("warn", t!("Filesystem rusak (RAW)", "Damaged filesystem (RAW)"),
            t!(
                "Partisi {letter}({size}) ada, tapi struktur filesystem-nya rusak, jadi Windows meminta format saat dibuka.",
                "Partition {letter}({size}) exists, but its filesystem structure is damaged, so Windows asks to format it when opened."
            ),
            t!(
                "JANGAN format dulu. Pindai dan pulihkan file ke disk lain, baru format setelahnya.",
                "DO NOT format it yet. Scan and recover the files to another disk, and only format afterwards."
            ),
            Some(scan_recover()));
    }

    // 5. Encrypted Mac volume: nothing else helps without the key, so say so before anything else.
    if d.partitions.iter().any(|p| p.file_system == Some("APFS Encrypted")) {
        return dx("warn", t!("Terenkripsi (FileVault)", "Encrypted (FileVault)"),
            t!(
                "Disk ini berisi volume APFS terenkripsi dari Mac. Windows tidak bisa membukanya, dan isinya hanya bisa dibaca dengan kunci yang benar.",
                "This disk holds an encrypted APFS volume from a Mac. Windows cannot open it, and its contents can only be read with the right key."
            ),
            t!(
                "Siapkan password login macOS atau Recovery Key; tanpa itu file tidak bisa dipulihkan. Jika disk ini dari MacBook 2018 ke atas (chip T2) atau Mac Apple Silicon, kuncinya terikat ke Mac itu sendiri, sehingga pemulihan dari luar tidak mungkin; pulihkan langsung di Mac tersebut. Jangan format atau initialize disk ini.",
                "Have the macOS login password or Recovery Key ready; without it no file can be recovered. If this disk comes from a 2018-or-later MacBook (T2 chip) or an Apple Silicon Mac, the key is bound to that Mac, so recovery from outside is impossible; recover on that Mac itself. Do not format or initialize this disk."
            ),
            None);
    }

    // 6. Large unallocated space: possibly a deleted partition (the lost-partition scan confirms by signature)
    if let Some(gap) = d.partitions.iter().filter(|p| p.file_system.is_none()).map(|p| p.size_bytes).max().filter(|s| *s >= GIB) {
        let gap = bytes(gap);
        return dx("warn", t!("Ruang belum dialokasikan", "Unallocated space"),
            t!(
                "Ada {gap} ruang yang tidak masuk partisi mana pun. Jika dulu bagian ini berisi data, kemungkinan partisinya terhapus.",
                "There is {gap} of space outside any partition. If it used to hold data, the partition was probably deleted."
            ),
            t!(
                "Cari partisi hilang dulu sebelum membuat partisi baru di ruang ini. Membuat partisi baru bisa menimpa data lama.",
                "Look for lost partitions before creating a new partition here. A new partition can overwrite the old data."
            ),
            Some(deep_scan()));
    }

    // 7. Healthy volume without a drive letter
    if let Some(p) = d.partitions.iter().find(|p| {
        matches!(p.file_system, Some("NTFS" | "exFAT" | "FAT32"))
            && matches!(p.type_name.as_str(), "Basic data" | "FAT" | "Hidden data")
            && p.drive_letter.is_none()
    }) {
        let hidden = if p.is_hidden { t!(" Partisi ini juga ditandai tersembunyi.", " This partition is also marked hidden.") } else { String::new() };
        let label = p.label.as_ref().map(|l| format!("\"{l}\" ")).unwrap_or_default();
        let size = bytes(p.size_bytes);
        return dx("warn", t!("Tanpa drive letter", "No drive letter"),
            t!(
                "Disk dan partisinya sehat, tapi partisi {label}{size} tidak diberi huruf drive (mis. E:), jadi tidak muncul di File Explorer.{hidden}",
                "The disk and its partitions are healthy, but partition {label}{size} has no drive letter (e.g. E:), so it does not show up in File Explorer.{hidden}"
            ),
            t!("Berikan huruf drive. Aman: tidak mengubah isi data.", "Assign a drive letter. Safe: data is not changed."),
            Some(Action { partition: Some(p.number), ..assign_letter() }));
    }

    // 8. Read-only
    if d.is_read_only {
        return dx("warn", "Read-only".into(),
            t!(
                "Disk ini dalam mode hanya-baca: file bisa dibuka tapi tidak bisa diubah atau ditambah. Bisa karena atribut disk di Windows, atau karena disk sendiri mengunci diri setelah mendeteksi kerusakan.",
                "This disk is read-only: files open but cannot be changed or added. Either a Windows disk attribute is set, or the disk locked itself after detecting damage."
            ),
            t!(
                "Salin data penting dulu selagi masih bisa dibaca. Setelah itu, matikan atribut read-only.",
                "Copy important data first while it still reads. Then clear the read-only attribute."
            ),
            Some(clear_readonly()));
    }

    // 9. Early SMART warning
    if score < 70 || realloc > 0 || d.storage_health == Some(HEALTH_WARNING) {
        let what = if realloc > 0 {
            let r = count(realloc);
            t!(
                "Disk masih berfungsi, tapi sudah memindahkan {r} sektor rusak ke cadangan. Ini tanda awal penurunan.",
                "The disk still works, but has already reallocated {r} bad sectors to spares. This is an early sign of decline."
            )
        } else {
            t!("Disk masih berfungsi, tapi laporan kesehatannya menunjukkan tanda awal penurunan.", "The disk still works, but its health report shows early signs of decline.")
        };
        return dx("warn", t!("Perlu perhatian", "Needs attention"), what,
            t!("Backup data penting sekarang. Jika jumlahnya terus bertambah, ganti disk ini.", "Back up important data now. If the count keeps growing, replace this disk."),
            Some(create_image()));
    }

    // 10. Healthy
    if let Some(fs) = d.partitions.iter().find_map(|p| p.file_system.filter(|f| matches!(*f, "APFS" | "HFS+" | "HFSX" | "CoreStorage"))) {
        return dx("ok", t!("Disk Mac ({fs})", "Mac disk ({fs})"),
            t!(
                "Disk terbaca normal. Isinya partisi {fs} dari Mac, yang tidak bisa dibuka Windows, jadi tidak muncul di File Explorer. Ini normal, bukan kerusakan.",
                "The disk reads normally. It holds an {fs} partition from a Mac, which Windows cannot open, so it does not show up in File Explorer. This is normal, not damage."
            ),
            if matches!(fs, "HFS+" | "HFSX") {
                t!(
                    "Jangan format atau initialize disk ini meski Windows menawarkannya. Untuk mengambil file, pakai Quick Scan di menu Recovery: nama dan folder asli ikut kembali.",
                    "Do not format or initialize this disk even if Windows offers to. To get files off it, use Quick Scan in Recovery: original names and folders come back."
                )
            } else {
                t!(
                    "Jangan format atau initialize disk ini meski Windows menawarkannya. Di menu Recovery, Quick Scan menyalin file yang masih ada; untuk file yang terhapus pakai Deep Scan.",
                    "Do not format or initialize this disk even if Windows offers to. In Recovery, Quick Scan copies the files that still exist; for deleted files use Deep Scan."
                )
            },
            Some(scan_recover()));
    }
    if d.is_system {
        return dx("ok", t!("Sehat", "Healthy"),
            t!("Ini disk sistem (tempat Windows terpasang). Semua partisi terbaca normal.", "This is the system disk (where Windows is installed). All partitions read normally."),
            t!("Tidak perlu tindakan. Disk sistem tidak bisa dipakai sebagai sumber pemulihan.", "No action needed. The system disk cannot be used as a recovery source."),
            None);
    }
    dx("ok", t!("Sehat", "Healthy"),
        t!("Disk terbaca normal dan semua partisinya bisa diakses.", "The disk reads normally and all its partitions are accessible."),
        t!("Tidak perlu tindakan.", "No action needed."), None)
}

/// 1240 → "1.240" (id-ID) or "1,240" (en-US), like the UI
fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(if english() { ',' } else { '.' });
        }
        out.push(c);
    }
    out
}

/// Decimal units with one digit, same as formatBytes() in the UI.
pub(crate) fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if n < 1000 {
        return format!("{n} B");
    }
    let i = ((n as f64).log10() / 3.0).floor().min(5.0) as i32;
    format!("{:.1} {}", n as f64 / 1000f64.powi(i), UNITS[i as usize])
}

#[cfg(test)]
mod tests {
    use super::super::smart::SmartAttribute;
    use super::super::{layout, Partition};
    use super::*;

    fn disk() -> Disk {
        Disk {
            number: 1,
            model: "m".into(),
            serial: String::new(),
            firmware: String::new(),
            bus_type: "SATA",
            media_type: "HDD",
            size_bytes: 100 * GIB,
            logical_sector_size: 512,
            physical_sector_size: 4096,
            partition_style: "GPT",
            is_offline: false,
            is_read_only: false,
            is_system: false,
            health_score: Some(100),
            partitions: vec![vol(1 << 20, 100 * GIB - (2 << 20), "NTFS", Some("E"))],
            smart: vec![],
            diagnosis: Diagnosis::default(),
            offline_reason: None,
            predict_failure: false,
            storage_health: None,
            trim: None,
        }
    }

    fn vol(offset: u64, size: u64, fs: &'static str, letter: Option<&str>) -> Partition {
        Partition {
            number: 1,
            offset_bytes: offset,
            size_bytes: size,
            file_system: Some(fs),
            label: None,
            drive_letter: letter.map(Into::into),
            type_name: "Basic data".into(),
            is_hidden: false,
        }
    }

    fn sm(id: u8, raw: u64) -> SmartAttribute {
        SmartAttribute { id, name: "", current: 100, worst: 100, threshold: 0, raw, bad: false }
    }

    fn title(d: &Disk) -> (String, Option<&'static str>) {
        let x = diagnose(d);
        (x.title, x.primary_action.map(|a| a.id))
    }

    #[test]
    fn healthy() {
        assert_eq!(title(&disk()), ("Sehat".into(), None));
    }

    #[test]
    fn critical_smart_beats_everything() {
        let mut d = disk();
        d.is_offline = true;
        d.smart = vec![sm(5, 1240), sm(197, 88)];
        d.health_score = Some(smart::health_score(&d.smart, false));
        let x = diagnose(&d);
        assert_eq!((x.status, x.title.as_str()), ("crit", "Disk kritis"));
        assert!(x.what_happened.contains("1.240 dipindah, 88 menunggu"), "{}", x.what_happened);
        assert_eq!(x.primary_action.unwrap().id, "create-image");
    }

    #[test]
    fn unhealthy_storage_status_without_smart_is_critical() {
        let mut d = disk();
        d.health_score = None;
        d.storage_health = Some(HEALTH_UNHEALTHY);
        assert_eq!(diagnose(&d).status, "crit");
    }

    #[test]
    fn offline_reasons() {
        let mut d = disk();
        d.is_offline = true;
        d.offline_reason = Some(OFFLINE_COLLISION);
        let x = diagnose(&d);
        assert!(x.what_happened.contains("signature"));
        assert_eq!(x.primary_action.unwrap().id, "online-disk");
        d.offline_reason = Some(OFFLINE_WRITE_FAILURES);
        assert_eq!(title(&d).1, Some("create-image"));
    }

    #[test]
    fn not_initialized() {
        let mut d = disk();
        d.partition_style = "RAW";
        d.partitions = layout::with_gaps(vec![], d.size_bytes);
        assert_eq!(title(&d), ("Belum diinisialisasi".into(), Some("deep-scan")));
    }

    #[test]
    fn mac_disks_are_explained_and_encryption_wins() {
        let mut d = disk();
        d.partitions = vec![vol(1 << 20, 99 * GIB, "APFS", None)];
        assert_eq!(title(&d), ("Disk Mac (APFS)".into(), Some("scan-recover")));
        d.partitions.push(vol(100 * GIB, GIB / 2, "APFS Encrypted", None));
        let x = diagnose(&d);
        assert_eq!((x.status, x.title.as_str(), x.primary_action.is_none()), ("warn", "Terenkripsi (FileVault)", true));
        assert!(x.recommendation.contains("T2"));
    }

    #[test]
    fn raw_filesystem() {
        let mut d = disk();
        d.partitions = vec![vol(1 << 20, 50 * GIB, "RAW", Some("F"))];
        let x = diagnose(&d);
        assert_eq!(x.title, "Filesystem rusak (RAW)");
        assert!(x.what_happened.contains("F: (53.7 GB)"), "{}", x.what_happened);
    }

    #[test]
    fn big_gap_suggests_lost_partition_small_gap_does_not() {
        let mut d = disk();
        d.partitions = layout::with_gaps(vec![vol(1 << 20, 40 * GIB, "NTFS", Some("E"))], d.size_bytes);
        assert_eq!(title(&d), ("Ruang belum dialokasikan".into(), Some("deep-scan")));
        d.partitions = layout::with_gaps(vec![vol(1 << 20, 100 * GIB - (600 << 20), "NTFS", Some("E"))], d.size_bytes);
        assert_eq!(title(&d).0, "Sehat");
    }

    #[test]
    fn no_letter_only_for_data_volumes() {
        let mut d = disk();
        let mut efi = vol(1 << 20, 100 << 20, "FAT32", None);
        efi.type_name = "EFI System".into();
        d.partitions = vec![efi, vol(101 << 20, 100 * GIB - (102 << 20), "NTFS", Some("E"))];
        assert_eq!(title(&d).0, "Sehat");
        d.partitions[1].drive_letter = None;
        assert_eq!(title(&d), ("Tanpa drive letter".into(), Some("assign-letter")));
        d.partitions[1].number = 2;
        assert_eq!(diagnose(&d).primary_action.unwrap().partition, Some(2));
    }

    #[test]
    fn read_only_and_early_warning() {
        let mut d = disk();
        d.is_read_only = true;
        assert_eq!(title(&d).1, Some("clear-readonly"));
        d.is_read_only = false;
        d.smart = vec![sm(5, 8)];
        d.health_score = Some(smart::health_score(&d.smart, false));
        let x = diagnose(&d);
        assert_eq!((x.status, x.title.as_str()), ("warn", "Perlu perhatian"));
        assert!(x.what_happened.contains("8 sektor"));
    }

    #[test]
    fn formatting() {
        assert_eq!((count(0), count(999), count(1240), count(1234567)), ("0".into(), "999".into(), "1.240".into(), "1.234.567".into()));
        assert_eq!((bytes(512), bytes(2_000_365_289_472)), ("512 B".into(), "2.0 TB".into()));
    }
}
