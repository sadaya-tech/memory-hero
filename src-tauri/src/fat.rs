//! Read-only FAT32 / exFAT: walk the directory tree from the root, deleted entries included, and
//! describe each file's data as an `ntfs::Record` on the raw disk, so NTFS's copy-out and preview
//! code is reused. Everything read from disk is untrusted: sizes and cluster numbers are checked.

use std::collections::HashSet;
use std::path::Path;

use crate::disk::reader::BlockReader;
use crate::job::Control;
use crate::ntfs::{self, read_bytes, Data, FoundFile, Record, RecoverOutcome, Run, ScanOutcome, Wanted};
use crate::partition::{boot, scanner::Progress};

/// Bigger directories are damaged (256 MiB is exFAT's own limit).
const MAX_DIR: u64 = 256 << 20;
const MAX_DEPTH: usize = 64;
/// A deleted file's cluster chain is gone, so its data is assumed to be contiguous. Above this size
/// that guess is often wrong (the file was fragmented), and the UI says so.
const FRAGMENT_RISK: u64 = 1 << 20;
/// FAT / bitmap read granularity.
const BLOCK: u64 = 64 << 10;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Fat32,
    Exfat,
}

pub struct Volume {
    kind: Kind,
    /// cluster size in bytes
    cluster: u64,
    /// disk byte of cluster 2 (the first data cluster)
    heap: u64,
    /// valid cluster numbers are 2..clusters + 2
    clusters: u64,
    /// disk byte of the first FAT
    fat: u64,
    root: u32,
    /// exFAT allocation bitmap: disk byte (the bitmap file is always contiguous in practice)
    bitmap: Option<u64>,
    /// the disk as sector-sized "clusters", which every Record's runs refer to
    disk: ntfs::Volume,
    ss: u64,
}

/// What a directory entry says about a file's data.
#[derive(Debug, PartialEq)]
struct Info {
    deleted: bool,
    dir: bool,
    first: u32,
    size: u64,
    /// exFAT "NoFatChain": the data is known to be contiguous
    contiguous: bool,
    modified: Option<i64>,
}

/// Reads the FAT or bitmap a block at a time; lookups are mostly sequential.
struct Cache {
    at: u64,
    data: Vec<u8>,
    bad: u64,
}

impl Cache {
    fn new() -> Cache {
        Cache { at: u64::MAX, data: vec![0; BLOCK as usize], bad: 0 }
    }
    fn byte(&mut self, r: &mut dyn BlockReader, at: u64) -> u8 {
        let block = at / BLOCK * BLOCK;
        if block != self.at {
            self.bad += read_bytes(r, block, &mut self.data);
            self.at = block;
        }
        self.data[(at - block) as usize]
    }
    fn u32(&mut self, r: &mut dyn BlockReader, at: u64) -> u32 {
        u32::from_le_bytes([0, 1, 2, 3].map(|i| self.byte(r, at + i)))
    }
}

fn u16_at(b: &[u8], o: usize) -> u64 {
    u16::from_le_bytes([b[o], b[o + 1]]) as u64
}
fn u32_at(b: &[u8], o: usize) -> u64 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as u64
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Days since 1970-01-01 (Howard Hinnant's days_from_civil).
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// DOS date + time → Unix ms. `utc_offset_min` is 0 for FAT, which stores local time and is
/// treated as UTC (shortcut: off by the time zone, upgrade if someone needs exact FAT times).
fn dos_time(date: u64, time: u64, utc_offset_min: i64) -> Option<i64> {
    let (y, m, d) = (1980 + (date >> 9 & 0x7F) as i64, (date >> 5 & 0xF) as i64, (date & 0x1F) as i64);
    let (h, min, s) = ((time >> 11) as i64, (time >> 5 & 0x3F) as i64, (time & 0x1F) as i64 * 2);
    ((1..=12).contains(&m) && (1..=31).contains(&d) && h < 24 && min < 60 && s < 60)
        .then(|| ((days(y, m, d) * 24 + h) * 60 + min - utc_offset_min) * 60_000 + s * 1000)
}

/// FAT long-file-name checksum of an 8.3 name.
fn lfn_checksum(short: &[u8]) -> u8 {
    short[..11].iter().fold(0u8, |sum, &c| sum.rotate_right(1).wrapping_add(c))
}

fn utf16(units: impl Iterator<Item = u16>) -> String {
    let v: Vec<u16> = units.take_while(|&c| c != 0 && c != 0xFFFF).collect();
    String::from_utf16_lossy(&v)
}

/// A FAT32 short (8.3) directory entry.
fn fat_info(e: &[u8]) -> Info {
    Info {
        deleted: e[0] == 0xE5,
        dir: e[11] & 0x10 != 0,
        first: (u16_at(e, 20) << 16 | u16_at(e, 26)) as u32,
        size: u32_at(e, 28),
        contiguous: false,
        modified: dos_time(u16_at(e, 24), u16_at(e, 22), 0),
    }
}

fn fat_short_name(e: &[u8]) -> String {
    let part = |b: &[u8], lower: bool| {
        let s: String = b.iter().map(|&c| c as char).collect::<String>().trim_end().to_string();
        if lower { s.to_lowercase() } else { s }
    };
    let mut base = e[..8].to_vec();
    base[0] = match base[0] {
        0xE5 => b'_', // the first letter of a deleted 8.3 name is lost
        0x05 => 0xE5,
        c => c,
    };
    let (base, ext) = (part(&base, e[12] & 0x08 != 0), part(&e[8..11], e[12] & 0x10 != 0));
    if ext.is_empty() { base } else { format!("{base}.{ext}") }
}

/// exFAT File entry + its Stream Extension entry.
fn exfat_info(file: &[u8], stream: &[u8]) -> Option<Info> {
    let deleted = file[0] == 0x05;
    let stream_type = if deleted { 0x40 } else { 0xC0 };
    ((file[0] & 0x7F) == 0x05 && stream[0] == stream_type).then(|| {
        let ts = u32_at(file, 12);
        let tz = file[22];
        // bit 7 = offset valid; bits 0-6 = signed offset in 15-minute steps
        let offset = if tz & 0x80 != 0 { (((tz << 1) as i8) >> 1) as i64 * 15 } else { 0 };
        Info {
            deleted,
            dir: u16_at(file, 4) & 0x10 != 0,
            first: u32_at(stream, 20) as u32,
            size: u64_at(stream, 24),
            contiguous: stream[1] & 0x02 != 0,
            modified: dos_time(ts >> 16, ts & 0xFFFF, offset),
        }
    })
}

/// (index of the entry `Info` came from, name, info) for every file and folder in a directory.
fn entries(kind: Kind, buf: &[u8]) -> Vec<(usize, String, Info)> {
    let n = buf.len() / 32;
    let e = |i: usize| &buf[i * 32..i * 32 + 32];
    let mut out = vec![];
    let mut i = 0;
    let mut lfn: Vec<&[u8]> = vec![];
    while i < n {
        let x = e(i);
        if x[0] == 0 {
            break; // end of directory: nothing after this was ever used
        }
        match kind {
            Kind::Fat32 => {
                if x[11] == 0x0F {
                    lfn.push(x);
                    i += 1;
                    continue;
                }
                let info = fat_info(x);
                // A long name belongs to this entry only if it was deleted with it (and, while live, checksums).
                let long = (!lfn.is_empty()
                    && lfn.iter().all(|l| (l[0] == 0xE5) == info.deleted && (info.deleted || l[13] == lfn_checksum(x))))
                .then(|| utf16(lfn.iter().rev().flat_map(|l| [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].map(|o| u16_at(l, o) as u16))));
                lfn.clear();
                let name = long.filter(|s| !s.is_empty()).unwrap_or_else(|| fat_short_name(x));
                if x[11] & 0x08 == 0 && name != "." && name != ".." {
                    out.push((i, name, info));
                }
                i += 1;
            }
            Kind::Exfat => {
                let secondaries = x[1] as usize;
                let info = (secondaries >= 2 && i + secondaries < n).then(|| exfat_info(x, e(i + 1))).flatten();
                let Some(info) = info else {
                    i += 1;
                    continue;
                };
                let name_type = if info.deleted { 0x41 } else { 0xC1 };
                let len = e(i + 1)[3] as usize;
                let name = utf16((i + 2..=i + secondaries).filter(|&j| e(j)[0] == name_type).flat_map(|j| (0..15).map(move |k| u16_at(e(j), 2 + 2 * k) as u16)).take(len));
                if !name.is_empty() {
                    out.push((i, name, info));
                }
                i += 1 + secondaries;
            }
        }
    }
    out
}

impl Volume {
    /// None = the boot sector at `offset` is not FAT32/exFAT; Err = it is, but its layout is impossible.
    pub fn open(r: &mut dyn BlockReader, offset: u64) -> Option<Result<Volume, String>> {
        let ss = r.sector_size() as u64;
        let mut s = vec![0u8; ss.max(512) as usize];
        read_bytes(r, offset, &mut s);
        let fs = boot::parse(&s)?.fs;
        let bad = || Err(t!("Struktur {fs} di partisi ini rusak. Coba Deep Scan.", "The {fs} structure on this partition is damaged. Try Deep Scan."));
        let disk = ntfs::Volume::raw(ss, r.size() / ss);
        let mut v = if fs == "FAT32" {
            let bps = u16_at(&s, 0x0B);
            let cluster = bps * s[0x0D] as u64;
            let fat = offset + u16_at(&s, 0x0E) * bps;
            let fat_bytes = u32_at(&s, 0x24) * bps;
            let heap = fat + s[0x10] as u64 * fat_bytes;
            let end = offset + u32_at(&s, 0x20) * bps;
            let clusters = (end.saturating_sub(heap) / cluster).min((fat_bytes / 4).saturating_sub(2));
            Volume { kind: Kind::Fat32, cluster, heap, clusters, fat, root: u32_at(&s, 0x2C) as u32, bitmap: None, disk, ss }
        } else if fs == "exFAT" {
            let bps = 1u64 << s[108];
            let cluster = bps << s[109];
            let (fat, heap) = (offset + u32_at(&s, 80) * bps, offset + u32_at(&s, 88) * bps);
            let clusters = u32_at(&s, 92).min((u32_at(&s, 84) * bps / 4).saturating_sub(2));
            Volume { kind: Kind::Exfat, cluster, heap, clusters, fat, root: u32_at(&s, 96) as u32, bitmap: None, disk, ss }
        } else {
            return None;
        };
        if v.clusters == 0 || v.cluster % ss != 0 || v.heap % ss != 0 || !v.valid(v.root) {
            return Some(bad());
        }
        if v.kind == Kind::Exfat {
            let mut cache = Cache::new();
            let root = v.dir_clusters(r, &mut cache, v.root, None, false);
            let (buf, _) = v.read_clusters(r, &root);
            // Allocation Bitmap entry (0x81): first cluster at 20
            v.bitmap = buf.chunks_exact(32).take_while(|e| e[0] != 0).find(|e| e[0] == 0x81).map(|e| u32_at(e, 20) as u32).filter(|&c| v.valid(c)).map(|c| v.at(c));
        }
        Some(Ok(v))
    }

    fn valid(&self, c: u32) -> bool {
        c >= 2 && (c as u64) < self.clusters + 2
    }
    fn at(&self, c: u32) -> u64 {
        self.heap + (c as u64 - 2) * self.cluster
    }
    /// Next cluster in the chain; None = end of chain, free, bad, or out of range.
    fn next(&self, r: &mut dyn BlockReader, cache: &mut Cache, c: u32) -> Option<u32> {
        let v = cache.u32(r, self.fat + c as u64 * 4);
        let v = if self.kind == Kind::Fat32 { v & 0x0FFF_FFFF } else { v };
        Some(v).filter(|&v| self.valid(v))
    }
    /// Whether cluster `c` belongs to a live file; None = cannot tell.
    fn used(&self, r: &mut dyn BlockReader, cache: &mut Cache, c: u32) -> Option<bool> {
        match self.kind {
            Kind::Fat32 => Some(cache.u32(r, self.fat + c as u64 * 4) & 0x0FFF_FFFF != 0),
            Kind::Exfat => {
                let i = c as u64 - 2;
                self.bitmap.map(|b| cache.byte(r, b + i / 8) >> (i % 8) & 1 == 1)
            }
        }
    }

    /// Clusters holding `count` clusters of data from `first` (None = follow the chain to its end).
    /// The chain is followed when there is one; a deleted file's chain is freed, so its data is
    /// assumed to be contiguous. Returns the clusters and whether that layout is a guess.
    fn clusters_of(&self, r: &mut dyn BlockReader, cache: &mut Cache, first: u32, count: Option<u64>, contiguous: bool, deleted: bool) -> (Vec<u32>, bool) {
        if !self.valid(first) {
            return (vec![], false);
        }
        // No file is longer than the volume; this also stops a looping chain.
        let cap = count.unwrap_or(MAX_DIR / self.cluster).min(self.clusters);
        let room = self.clusters + 2 - first as u64;
        let run = |n: u64| (first..first + n.min(room) as u32).collect::<Vec<u32>>();
        if contiguous {
            return (run(cap), false);
        }
        if !deleted {
            let mut chain = vec![first];
            while (chain.len() as u64) < cap {
                match self.next(r, cache, *chain.last().unwrap()) {
                    Some(c) => chain.push(c),
                    None => break,
                }
            }
            // A full chain (or a folder, whose length is not stored) is trustworthy.
            if count.is_none() || chain.len() as u64 == cap {
                return (chain, false);
            }
        }
        // Deleted, or a live entry whose chain was freed (inside a deleted folder): guess.
        // A deleted FAT32 folder's length is unknown; read just its first cluster.
        (run(if count.is_none() { 1 } else { cap }), true)
    }

    fn dir_clusters(&self, r: &mut dyn BlockReader, cache: &mut Cache, first: u32, size: Option<u64>, contiguous: bool) -> Vec<u32> {
        // FAT32 folders store no length; exFAT ones do.
        let count = size.filter(|_| self.kind == Kind::Exfat).map(|s| s.div_ceil(self.cluster));
        self.clusters_of(r, cache, first, count, contiguous, false).0
    }

    fn read_clusters(&self, r: &mut dyn BlockReader, clusters: &[u32]) -> (Vec<u8>, u64) {
        let mut buf = vec![0u8; clusters.len() * self.cluster as usize];
        let bad = clusters.iter().zip(buf.chunks_exact_mut(self.cluster as usize)).map(|(&c, b)| read_bytes(r, self.at(c), b)).sum();
        (buf, bad)
    }

    fn runs(&self, clusters: &[u32]) -> Vec<Run> {
        let per = self.cluster / self.ss;
        let mut runs: Vec<Run> = vec![];
        for (i, &c) in clusters.iter().enumerate() {
            match runs.last_mut() {
                Some(last) if i > 0 && clusters[i - 1] + 1 == c => last.len += per,
                _ => runs.push(Run { lcn: Some(self.at(c) / self.ss), len: per }),
            }
        }
        runs
    }

    fn file_clusters(&self, r: &mut dyn BlockReader, cache: &mut Cache, f: &Info, deleted: bool) -> (Vec<u32>, bool) {
        self.clusters_of(r, cache, f.first, Some(f.size.div_ceil(self.cluster)), f.contiguous, deleted)
    }

    /// "good" | "partial" | "poor" | "fragmented" | "unknown", like `ntfs::Volume::chance`.
    fn chance(&self, r: &mut dyn BlockReader, cache: &mut Cache, f: &Info, deleted: bool) -> &'static str {
        if !deleted || f.size == 0 {
            return "good";
        }
        let (clusters, guessed) = self.file_clusters(r, cache, f, deleted);
        if clusters.is_empty() {
            return "poor";
        }
        let used: Option<Vec<bool>> = clusters.iter().map(|&c| self.used(r, cache, c)).collect();
        match used {
            None => "unknown",
            Some(u) if u[0] => "poor",
            Some(u) if u.contains(&true) || (clusters.len() as u64) < f.size.div_ceil(self.cluster) => "partial",
            _ if guessed && f.size > FRAGMENT_RISK => "fragmented",
            _ => "good",
        }
    }

    /// Quick Scan: every file in the directory tree. `include_existing` also lists live files.
    pub fn scan(&self, r: &mut dyn BlockReader, include_existing: bool, ctl: &Control, mut on_progress: impl FnMut(&Progress)) -> ScanOutcome {
        let mut cache = Cache::new();
        let mut p = Progress::default();
        let mut files = vec![];
        let mut seen = HashSet::from([self.root]);
        // (clusters, path, inside a deleted folder, depth)
        let mut todo = vec![(self.dir_clusters(r, &mut cache, self.root, None, false), String::new(), false, 0)];
        let mut cancelled = false;
        while let Some((clusters, path, in_deleted, depth)) = todo.pop() {
            if !ctl.proceed() {
                cancelled = true;
                break;
            }
            let (buf, bad) = self.read_clusters(r, &clusters);
            p.bad_sectors += bad;
            for (i, name, f) in entries(self.kind, &buf) {
                let deleted = f.deleted || in_deleted;
                if f.dir {
                    if depth < MAX_DEPTH && self.valid(f.first) && seen.insert(f.first) {
                        let size = (self.kind == Kind::Exfat).then_some(f.size);
                        let sub = if deleted {
                            self.clusters_of(r, &mut cache, f.first, size.map(|s| s.div_ceil(self.cluster)), f.contiguous, true).0
                        } else {
                            self.dir_clusters(r, &mut cache, f.first, size, f.contiguous)
                        };
                        let sub_path = if path.is_empty() { name } else { format!("{path}/{name}") };
                        todo.push((sub, sub_path, deleted, depth + 1));
                    }
                    continue;
                }
                if !(include_existing || deleted) {
                    continue;
                }
                // shortcut: an exFAT entry set split across a fragmented folder's clusters gets an id whose
                // next 32 bytes are not its stream entry, so `record` refuses it; rare, upgrade if reported.
                let id = self.at(clusters[i * 32 / self.cluster as usize]) + (i * 32) as u64 % self.cluster;
                let chance = self.chance(r, &mut cache, &f, deleted);
                files.push(FoundFile { id, name, dir: path.clone(), size: f.size, modified: f.modified, deleted, chance });
                p.found += 1;
            }
            p.done_bytes += buf.len() as u64;
            // Folder count is only known as we go; this keeps the bar moving without claiming an end.
            p.total_bytes = p.done_bytes + todo.iter().map(|t| t.0.len() as u64 * self.cluster).sum::<u64>();
            on_progress(&p);
        }
        p.bad_sectors += cache.bad;
        ScanOutcome { files, bad_sectors: p.bad_sectors, cancelled }
    }

    /// The file whose directory entry is at disk byte `id` (from `scan`), as a Record on `disk()`.
    pub fn record(&self, r: &mut dyn BlockReader, id: u64) -> Option<Record> {
        let mut e = [0u8; 64];
        read_bytes(r, id, &mut e);
        let f = match self.kind {
            Kind::Fat32 => Some(fat_info(&e[..32])).filter(|f| e[11] & 0x18 == 0 && !f.dir),
            Kind::Exfat => exfat_info(&e[..32], &e[32..]).filter(|f| !f.dir),
        }?;
        let mut cache = Cache::new();
        let data = if f.size == 0 {
            Data::Resident(vec![])
        } else {
            let (clusters, _) = self.file_clusters(r, &mut cache, &f, f.deleted);
            if clusters.is_empty() {
                Data::Unsupported(crate::i18n::ts("Lokasi data file ini sudah hilang dari direktori.", "This file's data location is gone from the directory."))
            } else {
                let alloc = clusters.len() as u64 * self.cluster;
                Data::Runs { runs: self.runs(&clusters), size: f.size, alloc }
            }
        };
        Some(Record { in_use: !f.deleted, is_dir: false, name: None, parent: 0, modified: f.modified, data })
    }

    /// The volume `record`'s runs refer to.
    pub fn into_disk(self) -> ntfs::Volume {
        self.disk
    }

    /// Copy files out by directory-entry id into `dest`. The source is only read.
    pub fn recover(&self, r: &mut dyn BlockReader, wanted: &[Wanted], dest: &Path, ctl: &Control, on_progress: impl FnMut(&Progress)) -> RecoverOutcome {
        let items = wanted.iter().map(|w| (w.path.clone(), self.record(r, w.id))).collect();
        ntfs::write_out(r, &self.disk, items, dest, ctl, on_progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::reader::MemReader;
    use crate::partition::boot::fixture;

    const C: usize = 4096;

    fn put32(d: &mut [u8], at: usize, v: u32) {
        d[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn scan(v: &Volume, r: &mut MemReader, all: bool) -> Vec<(String, String, bool, &'static str)> {
        let mut f: Vec<_> = v.scan(r, all, &Control::default(), |_| {}).files.into_iter().map(|f| (f.dir, f.name, f.deleted, f.chance)).collect();
        f.sort();
        f
    }
    fn content(v: &Volume, r: &mut MemReader, name: &str) -> Vec<u8> {
        let f = v.scan(r, true, &Control::default(), |_| {}).files.into_iter().find(|f| f.name == name).unwrap();
        let rec = v.record(r, f.id).unwrap();
        let disk = ntfs::Volume::raw(512, r.data.len() as u64 / 512);
        ntfs::head(r, &disk, &rec, 1 << 20).unwrap()
    }

    /// FAT32: 512-byte sectors, 4 KiB clusters, 32 reserved sectors, 2 FATs of 16 sectors → heap at 32 KiB.
    struct Fat {
        r: MemReader,
    }
    impl Fat {
        const FAT: usize = 32 * 512;
        const HEAP: usize = Self::FAT + 2 * 16 * 512;
        fn new() -> Fat {
            let mut r = MemReader::new(4 << 20);
            let mut b = fixture::fat32(8192, 1);
            b[0x24..0x28].copy_from_slice(&16u32.to_le_bytes());
            b[0x2C..0x30].copy_from_slice(&2u32.to_le_bytes());
            r.data[..512].copy_from_slice(&b);
            let mut f = Fat { r };
            f.chain(&[2]);
            f
        }
        fn chain(&mut self, cs: &[u32]) {
            for (i, &c) in cs.iter().enumerate() {
                put32(&mut self.r.data, Self::FAT + c as usize * 4, cs.get(i + 1).copied().unwrap_or(0x0FFF_FFFF));
            }
        }
        fn at(c: u32) -> usize {
            Self::HEAP + (c as usize - 2) * C
        }
        /// Directory entries for `long` (LFN entries + 8.3 entry), written at slot `slot` of folder cluster `dir`.
        fn entry(&mut self, dir: u32, slot: usize, short: &[u8; 11], long: &str, attr: u8, first: u32, size: u32, deleted: bool) -> usize {
            let mut sh = [0u8; 32];
            sh[..11].copy_from_slice(short);
            sh[11] = attr;
            sh[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
            sh[26..28].copy_from_slice(&(first as u16).to_le_bytes());
            sh[28..32].copy_from_slice(&size.to_le_bytes());
            sh[22..24].copy_from_slice(&((12 << 11) as u16).to_le_bytes()); // 12:00:00
            sh[24..26].copy_from_slice(&((44 << 9 | 3 << 5 | 15) as u16).to_le_bytes()); // 2024-03-15
            let sum = lfn_checksum(&sh);
            let units: Vec<u16> = long.encode_utf16().chain([0]).chain(std::iter::repeat(0xFFFF)).take(long.len().div_ceil(13) * 13).collect();
            let parts: Vec<&[u16]> = units.chunks(13).collect();
            let mut slots = vec![];
            for (n, part) in parts.iter().enumerate().rev() {
                let mut l = [0u8; 32];
                l[0] = if deleted { 0xE5 } else { (n as u8 + 1) | if n + 1 == parts.len() { 0x40 } else { 0 } };
                l[11] = 0x0F;
                l[13] = sum;
                for (k, o) in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].iter().enumerate() {
                    l[*o..*o + 2].copy_from_slice(&part[k].to_le_bytes());
                }
                slots.push(l);
            }
            if deleted {
                sh[0] = 0xE5;
            }
            slots.push(sh);
            let base = Self::at(dir) + slot * 32;
            for (k, s) in slots.iter().enumerate() {
                self.r.data[base + k * 32..base + k * 32 + 32].copy_from_slice(s);
            }
            slot + slots.len()
        }
        fn fill(&mut self, c: u32, len: usize, byte: u8) {
            self.r.data[Self::at(c)..Self::at(c) + len].fill(byte);
        }
    }

    #[test]
    fn fat32_finds_deleted_files_with_long_names_and_chance() {
        let mut f = Fat::new();
        let mut s = f.entry(2, 0, b"HELLO   TXT", "hello world.txt", 0x20, 3, 5000, false);
        f.chain(&[3, 4]);
        f.fill(3, 5000, b'h');
        s = f.entry(2, s, b"PHOTO   JPG", "photo.jpg", 0x20, 10, 6000, true);
        f.fill(10, 6000, b'p');
        s = f.entry(2, s, b"OLD     DOC", "old.doc", 0x20, 4, 100, true); // cluster 4 now belongs to hello
        s = f.entry(2, s, b"SUB        ", "Sub Folder", 0x10, 20, 0, false);
        f.chain(&[20]);
        f.entry(20, 0, b"X       BIN", "x.bin", 0x20, 30, 10, true);
        f.entry(2, s, b"GONE       ", "gone", 0x10, 40, 0, true); // deleted folder, its files stay "live"
        f.entry(40, 0, b"KEEP    TXT", "keep.txt", 0x20, 41, 3, false);
        f.fill(41, 3, b'k');
        let v = Volume::open(&mut f.r, 0).unwrap().unwrap();
        let r = &mut f.r;
        let s = |a: &str, b: &str, c: &'static str| (a.to_string(), b.to_string(), true, c);
        assert_eq!(scan(&v, r, false), [s("", "old.doc", "poor"), s("", "photo.jpg", "good"), s("Sub Folder", "x.bin", "good"), s("gone", "keep.txt", "good")]);
        assert_eq!(scan(&v, r, true).len(), 5);
        assert_eq!(content(&v, r, "photo.jpg"), vec![b'p'; 6000]);
        assert_eq!(content(&v, r, "hello world.txt"), vec![b'h'; 5000]);
        assert_eq!(content(&v, r, "keep.txt"), b"kkk");
    }

    #[test]
    fn deleted_short_name_without_long_name_and_big_file_risk() {
        let mut f = Fat::new();
        let mut sh = [0u8; 32];
        sh[..11].copy_from_slice(b"\xE5EPORT  PDF");
        sh[11] = 0x20;
        sh[26..28].copy_from_slice(&5u16.to_le_bytes());
        sh[28..32].copy_from_slice(&(2u32 << 20).to_le_bytes());
        let at = Fat::at(2);
        f.r.data[at..at + 32].copy_from_slice(&sh);
        let v = Volume::open(&mut f.r, 0).unwrap().unwrap();
        assert_eq!(scan(&v, &mut f.r, false), [(String::new(), "_EPORT.PDF".into(), true, "fragmented")]);
    }

    #[test]
    fn dos_time_converts() {
        assert_eq!(dos_time(44 << 9 | 3 << 5 | 15, 12 << 11, 0), Some(1_710_504_000_000)); // 2024-03-15T12:00Z
        assert_eq!(dos_time(0, 0, 0), None);
        assert_eq!(dos_time(44 << 9 | 3 << 5 | 15, 12 << 11, 60), Some(1_710_500_400_000));
    }

    /// exFAT: FAT at sector 24, heap at sector 64, 4 KiB clusters; bitmap in cluster 2, root in cluster 4.
    fn exfat() -> MemReader {
        let mut r = MemReader::new(4 << 20);
        let mut b = fixture::exfat(8192, 1);
        put32(&mut b, 80, 24);
        put32(&mut b, 84, 8);
        put32(&mut b, 88, 64);
        put32(&mut b, 92, 1000);
        put32(&mut b, 96, 4);
        r.data[..512].copy_from_slice(&b);
        let (fat, heap) = (24 * 512, 64 * 512);
        let at = |c: usize| heap + (c - 2) * C;
        put32(&mut r.data, fat + 4 * 4, 0xFFFF_FFFF); // root: one cluster
        let set = |d: &mut Vec<u8>, slot: usize, deleted: bool, name: &str, first: u32, size: u64, attr: u16| {
            let base = at(4) + slot * 32;
            let flag = if deleted { 0 } else { 0x80 };
            d[base] = 0x05 | flag;
            d[base + 1] = 2;
            d[base + 4..base + 6].copy_from_slice(&attr.to_le_bytes());
            d[base + 12..base + 16].copy_from_slice(&((44u32 << 9 | 3 << 5 | 15) << 16 | 12 << 11).to_le_bytes());
            d[base + 22] = 0x80 | 28; // UTC+7
            let s = base + 32;
            d[s] = 0x40 | flag;
            d[s + 1] = 0x03; // NoFatChain
            d[s + 3] = name.len() as u8;
            d[s + 20..s + 24].copy_from_slice(&first.to_le_bytes());
            d[s + 24..s + 32].copy_from_slice(&size.to_le_bytes());
            let n = base + 64;
            d[n] = 0x41 | flag;
            for (k, u) in name.encode_utf16().enumerate() {
                d[n + 2 + 2 * k..n + 4 + 2 * k].copy_from_slice(&u.to_le_bytes());
            }
        };
        let root = at(4);
        r.data[root] = 0x81;
        r.data[root + 20..root + 24].copy_from_slice(&2u32.to_le_bytes());
        set(&mut r.data, 1, true, "gone.txt", 10, 5000, 0x20);
        r.data[at(10)..at(10) + 5000].fill(b'g');
        set(&mut r.data, 4, false, "keep.txt", 6, 100, 0x20);
        set(&mut r.data, 7, true, "lost.txt", 7, 100, 0x20); // cluster 7 reused by a live file
        r.data[at(2)] = 1 | 1 << 2 | 1 << 4 | 1 << 5; // bit = cluster - 2: bitmap, root, keep.txt, the new owner of 7
        r
    }

    #[test]
    fn exfat_finds_deleted_files_via_bitmap() {
        let mut r = exfat();
        let v = Volume::open(&mut r, 0).unwrap().unwrap();
        let s = |b: &str, del: bool, c: &'static str| (String::new(), b.to_string(), del, c);
        assert_eq!(scan(&v, &mut r, false), [s("gone.txt", true, "good"), s("lost.txt", true, "poor")]);
        assert_eq!(scan(&v, &mut r, true).len(), 3);
        assert_eq!(content(&v, &mut r, "gone.txt"), vec![b'g'; 5000]);
        let f = v.scan(&mut r, false, &Control::default(), |_| {}).files.into_iter().find(|f| f.name == "gone.txt").unwrap();
        assert_eq!(f.modified, Some(1_710_504_000_000 - 7 * 3_600_000));
    }

    #[test]
    fn not_fat_is_none() {
        let mut r = MemReader::new(1 << 20);
        r.data[..512].copy_from_slice(&fixture::ntfs(2047, 1));
        assert!(Volume::open(&mut r, 0).is_none());
    }
}
