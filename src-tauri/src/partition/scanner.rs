//! Lost-partition search: read the current table, sweep sectors for boot sectors, and pair each
//! boot sector with its backup copy so one partition is reported once.

use std::collections::HashSet;

use serde::Serialize;

use super::boot::{self, Boot};
use super::{apple, gpt, mbr};
use crate::disk::{layout, Partition};
use crate::disk::reader::{read_resilient, BlockReader};
use crate::job::Control;

/// Read size per step; also the progress granularity.
const CHUNK: u64 = 1 << 20;
/// Windows has aligned partition starts to 1 MiB since Vista.
const ALIGN: u64 = 1 << 20;

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TableEntry {
    pub offset_bytes: u64,
    pub size_bytes: u64,
    pub type_name: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Table {
    /// "MBR", "GPT" or "RAW" (no readable table)
    pub style: &'static str,
    /// GPT came from the backup header at the end of the disk; Windows does not see it
    pub from_backup: bool,
    pub entries: Vec<TableEntry>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub file_system: &'static str,
    pub offset_bytes: u64,
    pub size_bytes: u64,
    /// "boot", "backup-boot" (primary boot sector is damaged) or "gpt-backup"
    pub source: &'static str,
    /// already listed in the partition table Windows is using
    pub in_table: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub bad_sectors: u64,
    pub found: usize,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub table: Table,
    pub candidates: Vec<Candidate>,
    pub bad_sectors: u64,
    pub cancelled: bool,
}

pub fn read_table(r: &mut dyn BlockReader) -> Table {
    let m = mbr::read(r);
    // Windows treats a disk as MBR unless the MBR holds a protective 0xEE entry.
    if let Some(m) = m.as_ref().filter(|m| !m.iter().any(|e| e.type_id == mbr::PROTECTIVE_GPT)) {
        let entries = m
            .iter()
            .map(|e| TableEntry { offset_bytes: e.offset_bytes, size_bytes: e.size_bytes, type_name: layout::type_name(None, Some(e.type_id as u16)) })
            .collect();
        return Table { style: "MBR", from_backup: false, entries };
    }
    match gpt::read(r) {
        Some(g) => Table {
            style: "GPT",
            from_backup: g.from_backup,
            entries: g
                .entries
                .into_iter()
                .map(|e| TableEntry { offset_bytes: e.offset_bytes, size_bytes: e.size_bytes, type_name: layout::type_name(Some(&e.type_guid), None) })
                .collect(),
        },
        None => Table { style: "RAW", from_backup: false, entries: vec![] },
    }
}

/// Partitions of an image file, which has no Windows volume info: the table, each entry's
/// filesystem from its boot sector, and a table-less volume (USB stick image) as one partition.
pub fn image_partitions(r: &mut dyn BlockReader) -> Vec<Partition> {
    let mut sector = vec![0u8; (r.sector_size() as usize).max(512)];
    let mut fs_at = |r: &mut dyn BlockReader, off: u64| {
        let windows = r.read_at(off, &mut sector).ok().and_then(|_| boot::parse(&sector)).map(|b| (b.fs, None));
        windows.or_else(|| apple::probe(r, off).map(|p| (p.fs, p.label)))
    };
    let mut entries = read_table(r).entries;
    if entries.is_empty() && fs_at(r, 0).is_some() {
        entries.push(TableEntry { offset_bytes: 0, size_bytes: r.size(), type_name: "Volume".into() });
    }
    let parts = entries
        .into_iter()
        .enumerate()
        .map(|(i, e)| {
            let (fs, label) = fs_at(r, e.offset_bytes).unwrap_or(("Unknown", None));
            Partition {
            number: i as u32 + 1,
            offset_bytes: e.offset_bytes,
            size_bytes: e.size_bytes,
            file_system: Some(fs),
            label,
            drive_letter: None,
            type_name: e.type_name,
            is_hidden: false,
            }
        })
        .collect();
    layout::with_gaps(parts, r.size())
}

/// `ranges`: (offset, length) in bytes, typically the unallocated gaps; empty = whole disk.
pub fn scan(r: &mut dyn BlockReader, ranges: &[(u64, u64)], ctl: &Control, mut on_progress: impl FnMut(&Progress)) -> Outcome {
    let ss = r.sector_size() as u64;
    let size = r.size() / ss * ss;
    let table = read_table(r);

    let whole = [(0, size)];
    let ranges: Vec<(u64, u64)> = (if ranges.is_empty() { &whole[..] } else { ranges })
        .iter()
        .map(|&(o, l)| (o / ss * ss, (o.saturating_add(l)).min(size).div_ceil(ss) * ss))
        .filter(|(s, e)| e > s)
        .collect();

    let mut p = Progress { total_bytes: ranges.iter().map(|(s, e)| e - s).sum(), ..Default::default() };
    let mut hits: Vec<(u64, Boot)> = vec![];
    let mut buf = vec![0u8; CHUNK as usize];
    let mut cancelled = false;
    'ranges: for (start, end) in ranges {
        let mut off = start;
        while off < end {
            if !ctl.proceed() {
                cancelled = true;
                break 'ranges;
            }
            let n = (end - off).min(CHUNK) as usize;
            let block = &mut buf[..n];
            // One retry here: the fast pass should not hammer a failing disk (imaging is for that).
            p.bad_sectors += read_resilient(r, off, block, 1).len() as u64;
            for (i, sector) in block.chunks_exact(ss as usize).enumerate() {
                if let Some(b) = boot::parse(sector) {
                    hits.push((off + i as u64 * ss, b));
                }
            }
            off += n as u64;
            p.done_bytes += n as u64;
            p.found = hits.len();
            on_progress(&p);
        }
    }

    let mut candidates = resolve(r, hits);
    if table.from_backup {
        for e in &table.entries {
            match candidates.iter_mut().find(|c| c.offset_bytes == e.offset_bytes) {
                Some(c) => {
                    c.source = "gpt-backup";
                    c.size_bytes = e.size_bytes;
                }
                None => candidates.push(Candidate {
                    file_system: probe(r, e.offset_bytes).map_or("Unknown", |b| b.fs),
                    offset_bytes: e.offset_bytes,
                    size_bytes: e.size_bytes,
                    source: "gpt-backup",
                    in_table: false,
                }),
            }
        }
    } else {
        for c in &mut candidates {
            c.in_table = table.entries.iter().any(|e| e.offset_bytes == c.offset_bytes);
        }
    }
    candidates.sort_by_key(|c| c.offset_bytes);
    Outcome { table, candidates, bad_sectors: p.bad_sectors, cancelled }
}

fn probe(r: &mut dyn BlockReader, offset: u64) -> Option<Boot> {
    let ss = r.sector_size() as u64;
    if offset % ss != 0 || offset + ss > r.size() {
        return None;
    }
    let mut s = vec![0u8; ss as usize];
    read_resilient(r, offset, &mut s, 1).is_empty().then_some(())?;
    boot::parse(&s)
}

fn same(a: &Boot, b: &Boot) -> bool {
    a.fs == b.fs && a.serial == b.serial && a.size_bytes == b.size_bytes
}

/// Each volume has a primary boot sector and a backup `backup_rel_bytes` later. Pair them;
/// a lone copy whose would-be primary position is 1 MiB-aligned (and its own is not) is a
/// backup whose primary was destroyed.
fn resolve(r: &mut dyn BlockReader, mut hits: Vec<(u64, Boot)>) -> Vec<Candidate> {
    hits.sort_by_key(|h| h.0);
    let mut consumed = HashSet::new();
    let mut out = vec![];
    for (off, b) in &hits {
        if consumed.contains(off) {
            continue;
        }
        let rel = b.backup_rel_bytes;
        let backup_at = off + rel;
        let has_backup = rel > 0
            && (hits.iter().any(|(o, h)| *o == backup_at && same(h, b)) || probe(r, backup_at).is_some_and(|h| same(&h, b)));
        let (start, source) = if has_backup {
            consumed.insert(backup_at);
            (*off, "boot")
        } else if rel > 0 && *off >= rel && (off - rel) % ALIGN == 0 && off % ALIGN != 0 {
            (off - rel, "backup-boot")
        } else {
            (*off, "boot")
        };
        if start + b.size_bytes <= r.size() {
            out.push(Candidate { file_system: b.fs, offset_bytes: start, size_bytes: b.size_bytes, source, in_table: false });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::boot::fixture::{exfat, fat32, ntfs};
    use super::super::{gpt, mbr};
    use super::*;
    use crate::disk::reader::MemReader;

    const MIB: usize = 1 << 20;
    /// NTFS fixture volume: 2047 sectors + backup = exactly 1 MiB
    const NTFS_T: u64 = 2047;

    fn put(r: &mut MemReader, off: usize, sector: &[u8]) {
        r.data[off..off + 512].copy_from_slice(sector);
    }
    fn put_ntfs(r: &mut MemReader, off: usize, serial: u64, primary: bool, backup: bool) {
        let s = ntfs(NTFS_T, serial);
        if primary {
            put(r, off, &s);
        }
        if backup {
            put(r, off + NTFS_T as usize * 512, &s);
        }
    }
    fn run(r: &mut MemReader, ranges: &[(u64, u64)]) -> Outcome {
        scan(r, ranges, &Control::default(), |_| {})
    }
    fn short(o: &Outcome) -> Vec<(&str, usize, &str, bool)> {
        o.candidates.iter().map(|c| (c.file_system, c.offset_bytes as usize / MIB, c.source, c.in_table)).collect()
    }

    #[test]
    fn image_partitions_reads_table_and_filesystems() {
        let mut r = MemReader::new(32 * MIB);
        mbr::fixture::put(&mut r.data, 0, 0, 0x07, 2048, 2048);
        mbr::fixture::put(&mut r.data, 0, 1, 0x0C, 4096, 8192);
        put_ntfs(&mut r, MIB, 1, true, true);
        put(&mut r, 2 * MIB, &fat32(8192, 9));
        let p = image_partitions(&mut r);
        let got: Vec<_> = p.iter().map(|p| (p.number, p.offset_bytes as usize / MIB, p.file_system)).collect();
        // 6 MiB..32 MiB is unallocated
        assert_eq!(got, [(1, 1, Some("NTFS")), (2, 2, Some("FAT32")), (0, 6, None)]);
    }

    #[test]
    fn image_without_table_is_one_volume_or_nothing() {
        let mut r = MemReader::new(MIB);
        assert_eq!(image_partitions(&mut r).iter().filter(|p| p.number > 0).count(), 0);
        put(&mut r, 0, &exfat(2048, 3));
        let p = image_partitions(&mut r);
        assert_eq!((p.len(), p[0].offset_bytes, p[0].size_bytes, p[0].file_system), (1, 0, MIB as u64, Some("exFAT")));
    }

    #[test]
    fn deleted_mbr_entry_is_found_and_existing_one_is_marked() {
        let mut r = MemReader::new(8 * MIB);
        mbr::fixture::put(&mut r.data, 0, 0, 0x07, 2048, 2048);
        put_ntfs(&mut r, MIB, 1, true, true);
        put_ntfs(&mut r, 4 * MIB, 2, true, true); // its MBR entry was deleted
        let o = run(&mut r, &[]);
        assert_eq!(o.table.style, "MBR");
        assert_eq!(short(&o), [("NTFS", 1, "boot", true), ("NTFS", 4, "boot", false)]);
        assert_eq!(o.candidates[1].size_bytes, MIB as u64);
    }

    #[test]
    fn destroyed_boot_sector_is_recovered_from_backup() {
        let mut r = MemReader::new(8 * MIB);
        put_ntfs(&mut r, 4 * MIB, 2, false, true);
        let o = run(&mut r, &[]);
        assert_eq!(o.table.style, "RAW");
        assert_eq!(short(&o), [("NTFS", 4, "backup-boot", false)]);
    }

    #[test]
    fn fat32_and_exfat_backups_are_not_double_counted() {
        let mut r = MemReader::new(8 * MIB);
        let f = fat32(4096, 9);
        put(&mut r, MIB, &f);
        put(&mut r, MIB + 6 * 512, &f);
        let e = exfat(4096, 3);
        put(&mut r, 4 * MIB, &e);
        put(&mut r, 4 * MIB + 12 * 512, &e);
        assert_eq!(short(&run(&mut r, &[])), [("FAT32", 1, "boot", false), ("exFAT", 4, "boot", false)]);
    }

    #[test]
    fn backup_found_outside_scanned_range_still_pairs() {
        let mut r = MemReader::new(8 * MIB);
        put_ntfs(&mut r, 4 * MIB, 2, true, true);
        // scan only the first sector of the volume; the backup is checked by a direct read
        let o = run(&mut r, &[(4 * MIB as u64, 512)]);
        assert_eq!(short(&o), [("NTFS", 4, "boot", false)]);
    }

    #[test]
    fn wiped_gpt_header_uses_backup_table() {
        let mut r = MemReader::new(8 * MIB);
        gpt::fixture::write(&mut r.data, &[(gpt::fixture::BASIC_DATA, 2048, 4095), (gpt::fixture::BASIC_DATA, 8192, 10239)]);
        r.data[512..1024].fill(0);
        put_ntfs(&mut r, MIB, 1, true, true);
        let o = run(&mut r, &[]);
        assert!(o.table.from_backup);
        assert_eq!(short(&o), [("NTFS", 1, "gpt-backup", false), ("Unknown", 4, "gpt-backup", false)]);
    }

    #[test]
    fn bad_sectors_are_counted_and_scan_continues() {
        let mut r = MemReader::new(8 * MIB);
        r.bad.insert(2 * MIB as u64);
        r.bad.insert(2 * MIB as u64 + 512);
        put_ntfs(&mut r, 4 * MIB, 2, true, true);
        let o = run(&mut r, &[]);
        assert_eq!(o.bad_sectors, 2);
        assert_eq!(o.candidates.len(), 1);
    }

    #[test]
    fn cancel_and_progress() {
        let mut r = MemReader::new(8 * MIB);
        let ctl = Control::default();
        let mut last = Progress::default();
        let o = scan(&mut r, &[(MIB as u64, 3 * MIB as u64)], &ctl, |p| last = p.clone());
        assert!(!o.cancelled);
        assert_eq!((last.done_bytes, last.total_bytes), (3 * MIB as u64, 3 * MIB as u64));

        ctl.cancel();
        let o = scan(&mut r, &[], &ctl, |_| panic!("no progress after cancel"));
        assert!(o.cancelled);
    }

    #[test]
    fn candidate_larger_than_disk_is_dropped() {
        let mut r = MemReader::new(2 * MIB);
        put(&mut r, MIB, &ntfs(100_000, 5));
        assert!(run(&mut r, &[]).candidates.is_empty());
    }
}
