//! Puts a found partition back into the partition table. The only code that writes to a disk.
//!
//! `plan` works out the new contents of the few sectors involved (read-only). `apply` first saves
//! the current contents of those sectors to a backup file, then writes and reads back to verify.
//! Undo is `apply` with the backup's contents.

use std::collections::hash_map::RandomState;
use std::fs::{self, File};
use std::hash::BuildHasher;
use std::io::Write;
use std::path::Path;

use serde::Deserialize;

use super::boot;
use super::gpt::{self, crc32};
use super::mbr::{self, PROTECTIVE_GPT};
use crate::disk::diagnose::bytes;
use crate::disk::reader::{BlockReader, BlockWriter};

/// Basic data (ebd0a0a2-b9e5-4433-87c0-68b6b72699c7), on-disk byte order.
const BASIC_DATA: [u8; 16] = [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7];
/// CHS fields are ignored by Windows; this is the conventional "use LBA" filler.
const CHS_LBA: [u8; 3] = [0xFE, 0xFF, 0xFF];

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Want {
    pub offset_bytes: u64,
    pub size_bytes: u64,
    pub file_system: String,
}

/// Sector-aligned regions and their new contents, in write order.
pub type Writes = Vec<(u64, Vec<u8>)>;

fn random16() -> [u8; 16] {
    let s = RandomState::new();
    let mut g = [0u8; 16];
    g[..8].copy_from_slice(&s.hash_one(1u8).to_le_bytes());
    g[8..].copy_from_slice(&s.hash_one(2u8).to_le_bytes());
    g[7] = (g[7] & 0x0F) | 0x40; // GUID version 4
    g[8] = (g[8] & 0x3F) | 0x80; // RFC 4122 variant
    g
}

fn overlaps(a: (u64, u64), b: (u64, u64)) -> bool {
    a.0 < b.0 + b.1 && b.0 < a.0 + a.1
}

fn check_free(taken: &[(u64, u64)], want: (u64, u64)) -> Result<(), String> {
    if taken.contains(&want) {
        return Err(t!("Partisi ini sudah ada di tabel partisi.", "This partition is already in the partition table."));
    }
    match taken.iter().find(|t| overlaps(**t, want)) {
        Some(t) => {
            let at = bytes(t.0);
            Err(t!("Partisi ini bertumpuk dengan partisi lain di tabel (mulai {at}). Tidak ditulis.", "This partition overlaps another one in the table (starting at {at}). Nothing was written."))
        }
        None => Ok(()),
    }
}

fn mbr_slot(s: &mut [u8], slot: usize, type_id: u8, lba: u64, sectors: u64) {
    let e = 0x1BE + slot * 16;
    s[e..e + 16].fill(0);
    s[e + 1..e + 4].copy_from_slice(&CHS_LBA);
    s[e + 4] = type_id;
    s[e + 5..e + 8].copy_from_slice(&CHS_LBA);
    s[e + 8..e + 12].copy_from_slice(&(lba as u32).to_le_bytes());
    s[e + 12..e + 16].copy_from_slice(&(sectors as u32).to_le_bytes());
    s[510] = 0x55;
    s[511] = 0xAA;
}

fn plan_mbr(mut s0: Vec<u8>, w: &Want, ss: u64, taken: &[(u64, u64)]) -> Result<Writes, String> {
    check_free(taken, (w.offset_bytes, w.size_bytes))?;
    let (lba, n) = (w.offset_bytes / ss, w.size_bytes / ss);
    if lba > u32::MAX as u64 || n > u32::MAX as u64 {
        return Err(t!("Partisi ini melewati batas 2 TB tabel MBR.", "This partition goes past the 2 TB limit of an MBR table."));
    }
    let slot = (0..4).find(|i| s0[0x1BE + i * 16 + 4] == 0).ok_or_else(|| t!("Keempat slot tabel MBR sudah terisi.", "All four MBR table slots are in use."))?;
    mbr_slot(&mut s0, slot, if w.file_system == "FAT32" { 0x0C } else { 0x07 }, lba, n);
    Ok(vec![(0, s0)])
}

fn plan_gpt(raw: gpt::Raw, s0: Vec<u8>, has_mbr: bool, w: &Want, ss: u64, sectors: u64) -> Result<Writes, String> {
    let u = |o: usize| u64::from_le_bytes(raw.header[o..o + 8].try_into().unwrap());
    let (my, alt, first_usable, last_usable, arr_lba) = (u(24), u(32), u(40), u(48), u(72));
    let want = (w.offset_bytes, w.size_bytes);
    let taken: Vec<_> = gpt::entries(&raw.array, raw.entry_size, ss).iter().map(|e| (e.offset_bytes, e.size_bytes)).collect();
    let mut array = raw.array.clone();
    // Restoring from the backup table: the entry is already there, only the primary copy is rebuilt.
    if !(raw.from_backup && taken.contains(&want)) {
        check_free(&taken, want)?;
        let (first, last) = (w.offset_bytes / ss, (w.offset_bytes + w.size_bytes) / ss - 1);
        if first < first_usable || last > last_usable {
            return Err(t!("Partisi ini berada di luar area yang boleh dipakai tabel GPT.", "This partition lies outside the area the GPT allows."));
        }
        let e = array.chunks_exact_mut(raw.entry_size).find(|e| e[..16].iter().all(|b| *b == 0)).ok_or_else(|| t!("Tabel GPT sudah penuh.", "The GPT is full."))?;
        e.fill(0);
        e[..16].copy_from_slice(&BASIC_DATA);
        e[16..32].copy_from_slice(&random16());
        e[32..40].copy_from_slice(&first.to_le_bytes());
        e[40..48].copy_from_slice(&last.to_le_bytes());
        for (i, c) in "Basic data partition".encode_utf16().enumerate() {
            e[56 + i * 2..58 + i * 2].copy_from_slice(&c.to_le_bytes());
        }
    }
    let arr_sectors = (array.len() as u64).div_ceil(ss);
    let (backup_lba, primary_arr, backup_arr) = if raw.from_backup { (my, 2, arr_lba) } else { (alt, arr_lba, alt.wrapping_sub(arr_sectors)) };
    let sane = backup_lba < sectors
        && backup_arr > last_usable
        && backup_arr + arr_sectors <= backup_lba
        && primary_arr >= 2
        && primary_arr + arr_sectors <= first_usable;
    if !sane {
        return Err(t!("Letak tabel GPT di disk ini tidak biasa, jadi DiskRescue tidak berani menulisnya.", "The GPT layout on this disk is unusual, so DiskRescue will not write to it."));
    }
    let array_crc = crc32(&array);
    array.resize((arr_sectors * ss) as usize, 0);
    let header = |my: u64, alt: u64, arr: u64| {
        let mut h = raw.header.clone();
        h[24..32].copy_from_slice(&my.to_le_bytes());
        h[32..40].copy_from_slice(&alt.to_le_bytes());
        h[72..80].copy_from_slice(&arr.to_le_bytes());
        h[88..92].copy_from_slice(&array_crc.to_le_bytes());
        h[16..20].fill(0);
        let size = u32::from_le_bytes(h[12..16].try_into().unwrap()) as usize;
        let c = crc32(&h[..size]);
        h[16..20].copy_from_slice(&c.to_le_bytes());
        h
    };
    // Backup first: if writing stops halfway, the copy not yet touched is still the old valid one.
    let mut writes = vec![
        (backup_arr * ss, array.clone()),
        (backup_lba * ss, header(backup_lba, 1, backup_arr)),
        (primary_arr * ss, array),
        (ss, header(1, backup_lba, primary_arr)),
    ];
    if !has_mbr {
        // Windows only reads a GPT behind a protective MBR.
        let mut s = s0;
        s[0x1BE..0x200].fill(0);
        mbr_slot(&mut s, 0, PROTECTIVE_GPT, 1, (sectors - 1).min(u32::MAX as u64));
        writes.push((0, s));
    }
    Ok(writes)
}

/// Works out what to write to list `w` in the disk's partition table. Reads only.
pub fn plan(r: &mut dyn BlockReader, w: &Want) -> Result<Writes, String> {
    let ss = r.sector_size() as u64;
    let sectors = r.size() / ss;
    if w.size_bytes == 0 || w.offset_bytes == 0 || w.offset_bytes % ss != 0 || w.size_bytes % ss != 0 || w.offset_bytes + w.size_bytes > sectors * ss {
        return Err(t!("Lokasi partisi ini tidak cocok dengan disk ini.", "This partition's location does not fit this disk."));
    }
    let mut s0 = vec![0u8; ss as usize];
    r.read_at(0, &mut s0).map_err(|e| t!("Sektor 0 tidak bisa dibaca: {e}", "Sector 0 could not be read: {e}"))?;
    // A volume written straight onto the disk (no table) also ends in 55AA; editing "slots" there would corrupt it.
    if boot::parse(&s0).is_some() {
        return Err(t!("Sektor 0 berisi filesystem, bukan tabel partisi. Menulis tabel di sana akan merusak volume itu.", "Sector 0 holds a filesystem, not a partition table. Writing a table there would destroy that volume."));
    }
    let has_mbr = s0[510..512] == [0x55, 0xAA];
    let slot_type = |i: usize| s0[0x1BE + i * 16 + 4];
    if has_mbr && !(0..4).any(|i| slot_type(i) == PROTECTIVE_GPT) {
        let mut taken: Vec<_> = (0..4)
            .filter(|i| slot_type(*i) != 0)
            .map(|i| {
                let e = &s0[0x1BE + i * 16..];
                let n = |o: usize| u32::from_le_bytes(e[o..o + 4].try_into().unwrap()) as u64 * ss;
                (n(8), n(12))
            })
            .collect();
        taken.extend(mbr::read(r).unwrap_or_default().iter().map(|e| (e.offset_bytes, e.size_bytes)));
        return plan_mbr(s0, w, ss, &taken);
    }
    if let Some(raw) = gpt::read_raw(r) {
        return plan_gpt(raw, s0, has_mbr, w, ss, sectors);
    }
    if has_mbr {
        return Err(t!("Disk ini bertanda GPT, tetapi kedua salinan tabel GPT rusak. Membuat tabel GPT baru belum didukung.", "This disk is marked GPT, but both GPT copies are damaged. Creating a new GPT is not supported yet."));
    }
    // No table at all: start a fresh MBR. shortcut: no fresh GPT, so >2 TB disks with no table are refused; add GPT creation if users hit it.
    let mut s = s0;
    s[0x1BE..0x200].fill(0);
    if s[0x1B8..0x1BC] == [0; 4] {
        s[0x1B8..0x1BC].copy_from_slice(&random16()[..4]); // disk signature; Windows needs one
    }
    plan_mbr(s, w, ss, &[])
}

/// Saves the current contents of every region to `backup`, writes, then verifies by reading back.
pub fn apply(w: &mut dyn BlockWriter, writes: &Writes, backup: &Path) -> Result<(), String> {
    let mut saved = vec![];
    for (off, data) in writes {
        let mut old = vec![0u8; data.len()];
        w.read_at(*off, &mut old).map_err(|e| t!("Gagal membaca sektor di {off} untuk cadangan: {e}. Tidak ada yang ditulis.", "Could not read the sector at {off} for the backup: {e}. Nothing was written."))?;
        saved.extend(off.to_le_bytes());
        saved.extend((data.len() as u64).to_le_bytes());
        saved.extend(old);
    }
    if let Some(dir) = backup.parent() {
        fs::create_dir_all(dir).map_err(|e| t!("Gagal membuat folder cadangan: {e}. Tidak ada yang ditulis.", "Could not create the backup folder: {e}. Nothing was written."))?;
    }
    File::create_new(backup)
        .and_then(|mut f| f.write_all(&saved).and_then(|_| f.sync_all()))
        .map_err(|e| {
            let p = backup.display();
            t!("Gagal menyimpan cadangan sektor ke {p}: {e}. Tidak ada yang ditulis.", "Could not save the sector backup to {p}: {e}. Nothing was written.")
        })?;

    let p = backup.display();
    let fail = |what: String| t!("{what} Cadangan sektor sebelumnya ada di {p}; pakai Batalkan untuk mengembalikannya.", "{what} The previous sectors are backed up in {p}; use Undo to put them back.");
    for (off, data) in writes {
        let sector = off / w.sector_size() as u64;
        w.write_at(*off, data).map_err(|e| fail(t!("Gagal menulis ke disk di sektor {sector}: {e}.", "Could not write to the disk at sector {sector}: {e}.")))?;
    }
    for (off, data) in writes {
        let mut back = vec![0u8; data.len()];
        w.read_at(*off, &mut back).map_err(|e| fail(t!("Gagal membaca ulang untuk verifikasi: {e}.", "Could not read back for verification: {e}.")))?;
        if &back != data {
            return Err(fail(t!("Isi yang terbaca ulang tidak sama dengan yang ditulis.", "What was read back does not match what was written.")));
        }
    }
    Ok(())
}

/// Reads a backup made by `apply`, as writes that put the old contents back.
pub fn load_backup(path: &Path, sector: u32) -> Result<Writes, String> {
    let p = path.display();
    let b = fs::read(path).map_err(|e| t!("Gagal membaca cadangan {p}: {e}", "Could not read the backup {p}: {e}"))?;
    let bad = || t!("File cadangan {p} rusak atau bukan buatan DiskRescue.", "The backup file {p} is damaged or was not made by DiskRescue.");
    let mut out = vec![];
    let mut rest = &b[..];
    while !rest.is_empty() {
        if rest.len() < 16 {
            return Err(bad());
        }
        let off = u64::from_le_bytes(rest[..8].try_into().unwrap());
        let len = u64::from_le_bytes(rest[8..16].try_into().unwrap()) as usize;
        if len == 0 || len % sector as usize != 0 || off % sector as u64 != 0 || rest.len() < 16 + len {
            return Err(bad());
        }
        out.push((off, rest[16..16 + len].to_vec()));
        rest = &rest[16 + len..];
    }
    if out.is_empty() {
        return Err(bad());
    }
    // Undo in reverse, so the sector written last (MBR / primary header) is restored first.
    out.reverse();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::reader::MemReader;
    use crate::partition::gpt::fixture::{write as write_gpt, BASIC_DATA as BD};
    use crate::partition::mbr::fixture::put;
    use crate::partition::scanner::read_table;

    fn tmp(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("diskrescue-restore-{}-{name}.bin", std::process::id()));
        let _ = fs::remove_file(&p);
        p
    }

    fn want(lba: u64, sectors: u64, fs: &str) -> Want {
        Want { offset_bytes: lba * 512, size_bytes: sectors * 512, file_system: fs.into() }
    }

    fn table(r: &mut MemReader) -> (&'static str, bool, Vec<(u64, u64)>) {
        let t = read_table(r);
        (t.style, t.from_backup, t.entries.iter().map(|e| (e.offset_bytes / 512, e.size_bytes / 512)).collect())
    }

    #[test]
    fn mbr_free_slot_and_undo() {
        let mut r = MemReader::new(8192 * 512);
        put(&mut r.data, 0, 0, 0x07, 2048, 1000);
        let before = r.data.clone();
        let writes = plan(&mut r, &want(4096, 2048, "FAT32")).unwrap();
        let bk = tmp("mbr");
        apply(&mut r, &writes, &bk).unwrap();
        assert_eq!(table(&mut r), ("MBR", false, vec![(2048, 1000), (4096, 2048)]));
        assert_eq!(r.data[0x1BE + 16 + 4], 0x0C);

        // a second apply never overwrites an existing backup
        assert!(apply(&mut r, &writes, &bk).unwrap_err().contains("cadangan"));
        let undo = load_backup(&bk, 512).unwrap();
        apply(&mut r, &undo, &tmp("mbr-undo")).unwrap();
        assert!(r.data == before);
    }

    #[test]
    fn refuses_overlap_duplicate_and_full_table() {
        let mut r = MemReader::new(8192 * 512);
        put(&mut r.data, 0, 0, 0x07, 2048, 1000);
        assert!(plan(&mut r, &want(2048, 1000, "NTFS")).unwrap_err().contains("sudah ada"));
        assert!(plan(&mut r, &want(3000, 100, "NTFS")).unwrap_err().contains("bertumpuk"));
        for i in 1..4 {
            put(&mut r.data, 0, i, 0x07, 3048 + i as u32 * 100, 50);
        }
        assert!(plan(&mut r, &want(6000, 100, "NTFS")).unwrap_err().contains("slot"));
        assert!(plan(&mut r, &want(8000, 500, "NTFS")).unwrap_err().contains("tidak cocok"));
    }

    #[test]
    fn gpt_adds_entry_to_both_copies() {
        let mut r = MemReader::new(16384 * 512);
        write_gpt(&mut r.data, &[(BD, 2048, 4095)]);
        let writes = plan(&mut r, &want(6144, 4096, "NTFS")).unwrap();
        apply(&mut r, &writes, &tmp("gpt")).unwrap();
        assert_eq!(table(&mut r), ("GPT", false, vec![(2048, 2048), (6144, 4096)]));
        r.data[512..1024].fill(0); // backup must hold the new entry too
        assert_eq!(table(&mut r), ("GPT", true, vec![(2048, 2048), (6144, 4096)]));
    }

    #[test]
    fn gpt_primary_rebuilt_from_backup() {
        let mut r = MemReader::new(16384 * 512);
        write_gpt(&mut r.data, &[(BD, 2048, 4095)]);
        r.data[..34 * 512].fill(0); // MBR, primary header and array wiped
        let writes = plan(&mut r, &want(2048, 2048, "NTFS")).unwrap();
        apply(&mut r, &writes, &tmp("gpt-backup")).unwrap();
        assert_eq!(table(&mut r), ("GPT", false, vec![(2048, 2048)]));
        assert_eq!(r.data[0x1BE + 4], PROTECTIVE_GPT);
    }

    #[test]
    fn raw_disk_gets_fresh_mbr_but_superfloppy_is_refused() {
        let mut r = MemReader::new(8192 * 512);
        let writes = plan(&mut r, &want(2048, 4096, "NTFS")).unwrap();
        apply(&mut r, &writes, &tmp("raw")).unwrap();
        assert_eq!(table(&mut r), ("MBR", false, vec![(2048, 4096)]));
        assert_ne!(r.data[0x1B8..0x1BC], [0; 4]);

        let mut r = MemReader::new(8192 * 512);
        r.data[..512].copy_from_slice(&boot::fixture::ntfs(8191, 7));
        assert!(plan(&mut r, &want(2048, 100, "NTFS")).unwrap_err().contains("filesystem"));
    }

    #[test]
    fn corrupt_backup_file_rejected() {
        let p = tmp("corrupt");
        fs::write(&p, [1u8; 20]).unwrap();
        assert!(load_backup(&p, 512).is_err());
    }
}
