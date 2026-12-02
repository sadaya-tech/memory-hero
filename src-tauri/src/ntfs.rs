//! Read-only NTFS: list file records in the $MFT (deleted ones included) and copy their data out.
//! Everything read from disk is untrusted, so every field access is bounds-checked.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::disk::reader::{read_resilient, BlockReader};
use crate::job::Control;
use crate::partition::scanner::Progress;

const RETRIES: u32 = 1;
const CHUNK: u64 = 1 << 20;
const ROOT: u64 = 5;
const BITMAP: u64 = 6;
/// Records 0–15 are NTFS's own metadata files ($MFT, $Bitmap, …).
const FIRST_USER_RECORD: u64 = 16;

/// Little-endian unsigned integer of `n` bytes at `o`; None when out of bounds.
fn le(b: &[u8], o: usize, n: usize) -> Option<u64> {
    let s = b.get(o..o.checked_add(n)?)?;
    Some(s.iter().rev().fold(0, |a, &x| a << 8 | x as u64))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// None = sparse (reads as zeros)
    pub lcn: Option<u64>,
    pub len: u64,
}

pub fn decode_runs(b: &[u8]) -> Option<Vec<Run>> {
    let (mut runs, mut i, mut lcn) = (vec![], 0, 0i64);
    loop {
        let h = *b.get(i)?;
        if h == 0 {
            return Some(runs);
        }
        let (ln, on) = ((h & 0xF) as usize, (h >> 4) as usize);
        if ln == 0 || ln > 8 || on > 8 {
            return None;
        }
        let len = le(b, i + 1, ln)?;
        let at = if on == 0 {
            None
        } else {
            let shift = 64 - 8 * on as u32;
            let delta = ((le(b, i + 1 + ln, on)? << shift) as i64) >> shift; // sign-extend
            lcn = lcn.checked_add(delta).filter(|l| *l >= 0)?;
            Some(lcn as u64)
        };
        runs.push(Run { lcn: at, len });
        i += 1 + ln + on;
    }
}

/// Undo NTFS's update-sequence protection: the last 2 bytes of every 512-byte stride were
/// swapped for a check value. A mismatch means a torn or damaged record.
fn fixup(rec: &mut [u8]) -> Option<()> {
    let off = le(rec, 4, 2)? as usize;
    let count = le(rec, 6, 2)? as usize;
    if count == 0 || (count - 1) * 512 > rec.len() {
        return None;
    }
    let usn: [u8; 2] = rec.get(off..off + 2)?.try_into().ok()?;
    for i in 1..count {
        let end = i * 512;
        let fix: [u8; 2] = rec.get(off + 2 * i..off + 2 * i + 2)?.try_into().ok()?;
        if rec[end - 2..end] != usn {
            return None;
        }
        rec[end - 2..end].copy_from_slice(&fix);
    }
    Some(())
}

#[derive(Debug, PartialEq)]
pub enum Data {
    None,
    Resident(Vec<u8>),
    /// runs covering less than `alloc` = part of the list lives in another record ($ATTRIBUTE_LIST)
    Runs { runs: Vec<Run>, size: u64, alloc: u64 },
    Unsupported(&'static str),
}

#[derive(Debug)]
pub struct Record {
    pub in_use: bool,
    pub is_dir: bool,
    pub name: Option<String>,
    pub parent: u64,
    /// Unix milliseconds
    pub modified: Option<i64>,
    pub data: Data,
}

impl Record {
    pub fn size(&self) -> u64 {
        match &self.data {
            Data::Resident(v) => v.len() as u64,
            Data::Runs { size, .. } => *size,
            _ => 0,
        }
    }
}

fn filetime_ms(ft: u64) -> Option<i64> {
    (ft > 0).then(|| (ft / 10_000) as i64 - 11_644_473_600_000)
}

/// Parse one MFT record (fixups are applied in place). None = not a usable base record.
pub fn parse_record(rec: &mut [u8]) -> Option<Record> {
    if rec.get(0..4)? != b"FILE" {
        return None;
    }
    fixup(rec)?;
    if le(rec, 0x20, 6)? != 0 {
        return None; // extension record: its attributes belong to another record
    }
    let flags = le(rec, 0x16, 2)?;
    let mut r = Record { in_use: flags & 1 != 0, is_dir: flags & 2 != 0, name: None, parent: 0, modified: None, data: Data::None };
    let mut name_rank = u8::MAX;
    let end = (le(rec, 0x18, 4)? as usize).min(rec.len());
    let mut at = le(rec, 0x14, 2)? as usize;
    while at + 16 <= end {
        let ty = le(rec, at, 4)?;
        let len = le(rec, at + 4, 4)? as usize;
        if ty == 0xFFFF_FFFF || len < 16 || at + len > end {
            break;
        }
        let a = &rec[at..at + len];
        at += len;
        let nonresident = a[8] != 0;
        let named = a[9] != 0;
        let value = if nonresident { None } else { a.get(le(a, 0x14, 2)? as usize..)?.get(..le(a, 0x10, 4)? as usize) };
        match (ty, value) {
            (0x10, Some(v)) => r.modified = le(v, 8, 8).and_then(filetime_ms),
            (0x30, Some(v)) => {
                let ns = *v.get(0x41)?;
                let rank = (ns == 2) as u8; // prefer the long name over the 8.3 DOS alias
                let n = *v.get(0x40)? as usize;
                if let (true, Some(raw)) = (rank < name_rank, v.get(0x42..0x42 + 2 * n)) {
                    let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    r.name = Some(String::from_utf16_lossy(&units));
                    r.parent = le(v, 0, 6)?;
                    name_rank = rank;
                }
            }
            (0x80, _) if !named => {
                let attr_flags = le(a, 0x0C, 2)?;
                r.data = if attr_flags & 0x4000 != 0 {
                    Data::Unsupported(crate::i18n::ts("File terenkripsi (EFS) belum bisa dipulihkan.", "Encrypted (EFS) files cannot be recovered yet."))
                } else if attr_flags & 0x00FF != 0 {
                    Data::Unsupported(crate::i18n::ts("File terkompresi NTFS belum bisa dipulihkan.", "NTFS-compressed files cannot be recovered yet."))
                } else if let Some(v) = value {
                    Data::Resident(v.to_vec())
                } else if le(a, 0x10, 8)? != 0 {
                    continue; // continuation piece; the first piece is what we read
                } else {
                    let runs = a.get(le(a, 0x20, 2)? as usize..).and_then(decode_runs).unwrap_or_default();
                    Data::Runs { runs, alloc: le(a, 0x28, 8)?, size: le(a, 0x30, 8)? }
                };
            }
            _ => {}
        }
    }
    Some(r)
}

pub struct Allocation {
    offset: u64,
    cluster: u64,
    clusters: u64,
    bits: Vec<u8>,
}

impl Allocation {
    /// Whether the cluster holding disk byte `at` belongs to a live file; None = outside this volume.
    pub fn in_use(&self, at: u64) -> Option<bool> {
        let c = at.checked_sub(self.offset)? / self.cluster;
        let byte = *self.bits.get((c / 8) as usize).filter(|_| c < self.clusters)?;
        Some(byte >> (c % 8) & 1 == 1)
    }
}

pub struct Volume {
    offset: u64,
    cluster: u64,
    record: u64,
    clusters: u64,
    mft: Vec<Run>,
    mft_size: u64,
}

/// Read any byte range; the reader only takes sector-aligned requests.
pub fn read_bytes(r: &mut dyn BlockReader, at: u64, buf: &mut [u8]) -> u64 {
    let ss = r.sector_size() as u64;
    let start = at / ss * ss;
    let end = (at + buf.len() as u64).div_ceil(ss) * ss;
    let mut tmp = vec![0u8; (end - start) as usize];
    let bad = read_resilient(r, start, &mut tmp, RETRIES).len() as u64;
    let skip = (at - start) as usize;
    buf.copy_from_slice(&tmp[skip..skip + buf.len()]);
    bad
}

impl Volume {
    /// The whole disk as one "volume" with sector-sized clusters, for copying out raw byte ranges.
    pub fn raw(sector: u64, sectors: u64) -> Volume {
        Volume { offset: 0, cluster: sector, record: 1024, clusters: sectors, mft: vec![], mft_size: 0 }
    }

    /// `size`: the partition's length, so a destroyed boot sector can fall back to its backup copy
    /// in the partition's last sector.
    pub fn open(r: &mut dyn BlockReader, offset: u64, size: u64) -> Result<Volume, String> {
        let ss = r.sector_size() as u64;
        let mut tried = vec![offset];
        if size >= 2 * ss {
            tried.push(offset + size - ss);
        }
        for at in tried {
            let mut s = vec![0u8; ss as usize];
            if read_bytes(r, at, &mut s) > 0 || crate::partition::boot::parse(&s).map(|b| b.fs) != Some("NTFS") {
                continue;
            }
            let bps = le(&s, 0x0B, 2).unwrap();
            let spc = s[0x0D] as u32;
            let cluster = bps * if spc > 0x80 { 1u64 << (256 - spc).min(20) } else { spc as u64 };
            let cpr = s[0x40] as i8;
            let record = if cpr < 0 { 1u64 << (-(cpr as i32)).min(16) } else { cpr as u64 * cluster };
            let clusters = le(&s, 0x28, 8).unwrap() * bps / cluster;
            if !(512..=65536).contains(&record) {
                continue;
            }
            // $MFT's own record, then its mirror ($MFTMirr) if the first copy is damaged.
            for lcn in [le(&s, 0x30, 8).unwrap(), le(&s, 0x38, 8).unwrap()] {
                let mut rec = vec![0u8; record as usize];
                let Some(at) = lcn.checked_mul(cluster).and_then(|b| b.checked_add(offset)) else { continue };
                read_bytes(r, at, &mut rec);
                let mut v = Volume { offset, cluster, record, clusters, mft: vec![], mft_size: 0 };
                if let Some(Record { data: Data::Runs { runs, size, .. }, .. }) = parse_record(&mut rec) {
                    if v.runs_ok(&runs) && size > 0 {
                        (v.mft, v.mft_size) = (runs, size);
                        return Ok(v);
                    }
                }
            }
        }
        Err(t!("Bukan partisi NTFS, atau struktur NTFS-nya (boot sector dan $MFT) rusak. Coba Deep Scan.", "Not an NTFS partition, or its NTFS structure (boot sector and $MFT) is damaged. Try Deep Scan."))
    }

    fn runs_ok(&self, runs: &[Run]) -> bool {
        runs.iter().all(|r| r.lcn.map_or(true, |l| l.checked_add(r.len).is_some_and(|e| e <= self.clusters)))
    }

    /// Read `buf.len()` bytes of a non-resident stream starting at byte `pos`; holes and
    /// unreadable sectors come back as zeros. Returns the bad-sector count.
    fn read_stream(&self, r: &mut dyn BlockReader, runs: &[Run], pos: u64, buf: &mut [u8]) -> u64 {
        buf.fill(0);
        let (mut run_start, mut bad) = (0u64, 0);
        let end = pos + buf.len() as u64;
        for run in runs {
            let run_end = run_start + run.len * self.cluster;
            let (s, e) = (pos.max(run_start), end.min(run_end));
            if let (true, Some(lcn)) = (s < e, run.lcn) {
                let at = self.offset + lcn * self.cluster + (s - run_start);
                bad += read_bytes(r, at, &mut buf[(s - pos) as usize..(e - pos) as usize]);
            }
            run_start = run_end;
        }
        bad
    }

    pub fn read_record(&self, r: &mut dyn BlockReader, id: u64) -> Option<Record> {
        let mut rec = vec![0u8; self.record as usize];
        let pos = id.checked_mul(self.record).filter(|p| p + self.record <= self.mft_size)?;
        self.read_stream(r, &self.mft, pos, &mut rec);
        parse_record(&mut rec)
    }

    /// Which parts of this volume live files occupy; None when $Bitmap is unreadable.
    pub fn allocation(&self, r: &mut dyn BlockReader) -> Option<Allocation> {
        Some(Allocation { offset: self.offset, cluster: self.cluster, clusters: self.clusters, bits: self.bitmap(r)? })
    }

    /// $Bitmap: one bit per cluster, set = in use by a live file.
    fn bitmap(&self, r: &mut dyn BlockReader) -> Option<Vec<u8>> {
        match self.read_record(r, BITMAP)?.data {
            Data::Runs { runs, size, .. } if size <= self.clusters / 8 + 4096 && self.runs_ok(&runs) => {
                let mut b = vec![0u8; size as usize];
                self.read_stream(r, &runs, 0, &mut b);
                Some(b)
            }
            Data::Resident(v) => Some(v),
            _ => None,
        }
    }

    /// How likely a file's content is still intact.
    fn chance(&self, rec: &Record, bitmap: Option<&[u8]>) -> &'static str {
        match &rec.data {
            Data::None | Data::Resident(_) => "good",
            Data::Unsupported(_) => "poor",
            Data::Runs { runs, alloc, .. } => {
                if !self.runs_ok(runs) {
                    return "poor";
                }
                if runs.iter().map(|r| r.len).sum::<u64>() * self.cluster < *alloc {
                    return "partial";
                }
                if rec.in_use {
                    return "good";
                }
                let Some(bm) = bitmap else { return "unknown" };
                let reused = runs.iter().filter_map(|r| r.lcn.map(|l| l..l + r.len)).flatten().any(|c| bm.get((c / 8) as usize).map_or(true, |b| b >> (c % 8) & 1 == 1));
                if reused { "poor" } else { "good" }
            }
        }
    }
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FoundFile {
    pub id: u64,
    pub name: String,
    /// folder path from the volume root, "/"-separated; starts with "?" when the folder is unknown
    pub dir: String,
    pub size: u64,
    pub modified: Option<i64>,
    pub deleted: bool,
    /// "good" | "partial" | "poor" | "unknown"
    pub chance: &'static str,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ScanOutcome {
    pub files: Vec<FoundFile>,
    pub bad_sectors: u64,
    pub cancelled: bool,
}

/// Quick Scan: walk every MFT record. `include_existing` also lists files that are not deleted
/// (for a volume Windows can no longer open).
pub fn scan(r: &mut dyn BlockReader, vol: &Volume, include_existing: bool, ctl: &Control, mut on_progress: impl FnMut(&Progress)) -> ScanOutcome {
    let bitmap = vol.bitmap(r);
    let total = vol.mft_size / vol.record;
    let per_chunk = (CHUNK / vol.record).max(1);
    let mut names: Vec<Option<(String, u64)>> = Vec::with_capacity(total as usize);
    let mut picked = vec![];
    let mut p = Progress { total_bytes: total * vol.record, ..Default::default() };
    let mut buf = vec![0u8; (per_chunk * vol.record) as usize];
    let mut cancelled = false;
    let mut id = 0;
    while id < total {
        if !ctl.proceed() {
            cancelled = true;
            break;
        }
        let n = per_chunk.min(total - id);
        let chunk = &mut buf[..(n * vol.record) as usize];
        p.bad_sectors += vol.read_stream(r, &vol.mft, id * vol.record, chunk);
        for rec in chunk.chunks_exact_mut(vol.record as usize) {
            let parsed = parse_record(rec);
            names.push(parsed.as_ref().and_then(|x| Some((x.name.clone()?, x.parent))));
            if let Some(x) = parsed.filter(|x| !x.is_dir && x.name.is_some() && id >= FIRST_USER_RECORD && (include_existing || !x.in_use)) {
                picked.push((id, vol.chance(&x, bitmap.as_deref()), x));
                p.found += 1;
            }
            id += 1;
        }
        p.done_bytes = id * vol.record;
        on_progress(&p);
    }
    let files = picked
        .into_iter()
        .map(|(id, chance, x)| FoundFile {
            id,
            dir: dir_path(&names, x.parent),
            size: x.size(),
            modified: x.modified,
            deleted: !x.in_use,
            chance,
            name: x.name.unwrap(),
        })
        .collect();
    ScanOutcome { files, bad_sectors: p.bad_sectors, cancelled }
}

fn dir_path(names: &[Option<(String, u64)>], mut id: u64) -> String {
    let mut parts = vec![];
    while id != ROOT {
        match names.get(id as usize).and_then(|n| n.as_ref()).filter(|_| parts.len() < 256) {
            Some((name, parent)) => {
                parts.push(name.as_str());
                id = *parent;
            }
            None => {
                parts.push("?");
                break;
            }
        }
    }
    parts.reverse();
    parts.join("/")
}

#[derive(Deserialize)]
pub struct Wanted {
    pub id: u64,
    /// relative output path ("dir/name"); sanitised before use
    pub path: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub path: String,
    pub reason: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RecoverOutcome {
    pub saved: usize,
    pub failed: Vec<Failure>,
    pub bad_sectors: u64,
    pub cancelled: bool,
}

/// A relative path safe to create on Windows: no "..", no reserved characters or device names.
pub fn safe_rel(p: &str) -> PathBuf {
    p.split(['/', '\\'])
        .filter(|c| !c.is_empty() && *c != "." && *c != "..")
        .map(|c| {
            let mut s: String = c.chars().map(|ch| if ch.is_control() || r#"<>:"|?*"#.contains(ch) { '_' } else { ch }).collect();
            s = s.trim_end_matches(['.', ' ']).to_string();
            let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
            let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
            if s.is_empty() || reserved {
                s.insert(0, '_');
            }
            s
        })
        .collect()
}

/// `path`, or `name (1).ext`, `name (2).ext`, … — never overwrite something already there.
fn unique(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..).map(|i| path.with_file_name(format!("{stem} ({i}){ext}"))).find(|p| !p.exists()).unwrap()
}

/// Fill `buf` with the file's bytes from `pos` (previews, video streaming). The caller keeps
/// `pos + buf.len()` within `rec.size()`. Err says why the data cannot be read.
pub fn read_range(r: &mut dyn BlockReader, vol: &Volume, rec: &Record, pos: u64, buf: &mut [u8]) -> Result<(), String> {
    match &rec.data {
        Data::Resident(v) => {
            let s = (pos as usize).min(v.len());
            let e = (s + buf.len()).min(v.len());
            buf[..e - s].copy_from_slice(&v[s..e]);
            Ok(())
        }
        Data::Runs { runs, .. } if vol.runs_ok(runs) => {
            vol.read_stream(r, runs, pos, buf);
            Ok(())
        }
        Data::Runs { .. } => Err(t!("Lokasi data file ini tidak masuk akal (catatan rusak).", "This file's data location makes no sense (damaged record).")),
        Data::Unsupported(why) => Err(why.to_string()),
        Data::None => Ok(()),
    }
}

/// Up to `max` bytes from the start of a file, for previews.
pub fn head(r: &mut dyn BlockReader, vol: &Volume, rec: &Record, max: u64) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; rec.size().min(max) as usize];
    read_range(r, vol, rec, 0, &mut buf)?;
    Ok(buf)
}

/// Copy files out by record number into `dest`. The source is only read.
pub fn recover(r: &mut dyn BlockReader, vol: &Volume, wanted: &[Wanted], dest: &Path, ctl: &Control, on_progress: impl FnMut(&Progress)) -> RecoverOutcome {
    let items = wanted.iter().map(|w| (w.path.clone(), vol.read_record(r, w.id))).collect();
    write_out(r, vol, items, dest, ctl, on_progress)
}

/// Write each (relative path, record) under `dest`; None = the record could not be read.
pub fn write_out(
    r: &mut dyn BlockReader,
    vol: &Volume,
    records: Vec<(String, Option<Record>)>,
    dest: &Path,
    ctl: &Control,
    mut on_progress: impl FnMut(&Progress),
) -> RecoverOutcome {
    let mut out = RecoverOutcome { saved: 0, failed: vec![], bad_sectors: 0, cancelled: false };
    let mut p = Progress { total_bytes: records.iter().filter_map(|(_, x)| x.as_ref()).map(Record::size).sum(), ..Default::default() };
    let mut buf = vec![0u8; CHUNK as usize];
    for (path, rec) in records {
        if !ctl.proceed() {
            out.cancelled = true;
            break;
        }
        let fail = |reason: &str| Failure { path: path.clone(), reason: reason.into() };
        let Some(rec) = rec else {
            out.failed.push(fail(&t!("Catatan file tidak terbaca.", "The file record could not be read.")));
            continue;
        };
        if let Data::Unsupported(why) = rec.data {
            out.failed.push(fail(why));
            continue;
        }
        if let Data::Runs { runs, .. } = &rec.data {
            if !vol.runs_ok(runs) {
                out.failed.push(fail(&t!("Lokasi data file ini tidak masuk akal (catatan rusak).", "This file's data location makes no sense (damaged record).")));
                continue;
            }
        }
        let target = unique(dest.join(safe_rel(&path)));
        let written = (|| -> std::io::Result<bool> {
            fs::create_dir_all(target.parent().unwrap_or(dest))?;
            let mut f = File::options().write(true).create_new(true).open(&target)?;
            match &rec.data {
                Data::Resident(v) => f.write_all(v)?,
                Data::Runs { runs, size, .. } => {
                    let mut pos = 0;
                    while pos < *size {
                        if !ctl.proceed() {
                            return Ok(false);
                        }
                        let n = (*size - pos).min(CHUNK) as usize;
                        out.bad_sectors += vol.read_stream(r, runs, pos, &mut buf[..n]);
                        f.write_all(&buf[..n])?;
                        pos += n as u64;
                        p.done_bytes += n as u64;
                        on_progress(&p);
                    }
                }
                _ => {}
            }
            if let Some(ms) = rec.modified.filter(|ms| *ms > 0) {
                let _ = f.set_modified(UNIX_EPOCH + Duration::from_millis(ms as u64));
            }
            Ok(true)
        })();
        match written {
            Ok(true) => {
                out.saved += 1;
                p.found = out.saved;
                on_progress(&p);
            }
            Ok(false) => {
                let _ = fs::remove_file(&target); // half-written file would look like a good one
                out.cancelled = true;
                break;
            }
            Err(e) => {
                let _ = fs::remove_file(&target);
                out.failed.push(fail(&t!("Gagal menulis ke tujuan: {e}", "Could not write to the destination: {e}")));
            }
        }
    }
    out
}

/// Builder for a tiny NTFS volume in memory (also usable by other modules' tests).
#[cfg(test)]
pub mod fixture {
    use super::super::partition::boot::fixture::ntfs;

    pub const CLUSTER: usize = 4096;
    pub const RECORD: usize = 1024;

    /// Encode runs as (lcn, len) with absolute lcns.
    pub fn runs(list: &[(u64, u64)]) -> Vec<u8> {
        let (mut out, mut prev) = (vec![], 0i64);
        for &(lcn, len) in list {
            let delta = lcn as i64 - prev;
            prev = lcn as i64;
            out.push(0x48); // 8-byte length, 4-byte offset
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(delta as i32).to_le_bytes());
        }
        out.push(0);
        out
    }

    pub enum D<'a> {
        Res(&'a [u8]),
        Runs(&'a [(u64, u64)], u64),
    }

    /// One MFT record with fixups applied (so parse must undo them).
    pub fn record(in_use: bool, dir: bool, name: &str, parent: u64, data: Option<D>) -> Vec<u8> {
        let mut r = vec![0u8; RECORD];
        r[0..4].copy_from_slice(b"FILE");
        r[4..6].copy_from_slice(&0x30u16.to_le_bytes());
        r[6..8].copy_from_slice(&3u16.to_le_bytes());
        r[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
        r[0x16..0x18].copy_from_slice(&((in_use as u16) | (dir as u16) << 1).to_le_bytes());
        let mut at = 0x38;
        let mut attr = |r: &mut Vec<u8>, ty: u32, body: Vec<u8>| {
            let len = (body.len() + 7) / 8 * 8;
            r[at..at + 4].copy_from_slice(&ty.to_le_bytes());
            r[at + 4..at + 8].copy_from_slice(&(len as u32).to_le_bytes());
            r[at + 8..at + body.len()].copy_from_slice(&body[8..]);
            at += len;
        };
        let resident = |value: &[u8]| {
            let mut b = vec![0u8; 0x18];
            b[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
            b[0x14..0x16].copy_from_slice(&0x18u16.to_le_bytes());
            b.extend_from_slice(value);
            b
        };
        let mut si = vec![0u8; 0x30];
        si[8..16].copy_from_slice(&(116_444_736_000_000_000u64 + 10_000 * 1_000).to_le_bytes()); // 1970-01-01 + 1 s
        attr(&mut r, 0x10, resident(&si));
        let units: Vec<u16> = name.encode_utf16().collect();
        let mut fname = vec![0u8; 0x42];
        fname[0..6].copy_from_slice(&parent.to_le_bytes()[..6]);
        fname[0x40] = units.len() as u8;
        fname[0x41] = 1;
        fname.extend(units.iter().flat_map(|u| u.to_le_bytes()));
        attr(&mut r, 0x30, resident(&fname));
        match data {
            Some(D::Res(v)) => attr(&mut r, 0x80, resident(v)),
            Some(D::Runs(list, size)) => {
                let mut b = vec![0u8; 0x40];
                b[8] = 1;
                b[0x20..0x22].copy_from_slice(&0x40u16.to_le_bytes());
                let alloc = list.iter().map(|x| x.1).sum::<u64>() * CLUSTER as u64;
                b[0x28..0x30].copy_from_slice(&alloc.to_le_bytes());
                b[0x30..0x38].copy_from_slice(&size.to_le_bytes());
                b.extend(runs(list));
                attr(&mut r, 0x80, b);
            }
            None => {}
        }
        r[at..at + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        r[0x18..0x1C].copy_from_slice(&((at + 8) as u32).to_le_bytes());
        // update sequence: USN 0x0001, original tails saved, tails replaced
        r[0x30..0x32].copy_from_slice(&[1, 0]);
        for i in 1..3 {
            let end = i * 512;
            let tail = [r[end - 2], r[end - 1]];
            r[0x30 + 2 * i..0x32 + 2 * i].copy_from_slice(&tail);
            r[end - 2..end].copy_from_slice(&[1, 0]);
        }
        r
    }

    /// Volume of `clusters` 4 KiB clusters; $MFT at cluster 4 (16 records), $Bitmap data at cluster 2.
    /// `extra` records go at ids 16.., `used` clusters are marked in $Bitmap.
    pub fn volume(clusters: u64, extra: &[Vec<u8>], used: &[u64]) -> Vec<u8> {
        let mut v = vec![0u8; clusters as usize * CLUSTER];
        let mut boot = ntfs(clusters * 8 - 1, 42);
        boot[0x30..0x38].copy_from_slice(&4u64.to_le_bytes());
        boot[0x38..0x40].copy_from_slice(&4u64.to_le_bytes());
        boot[0x40] = (-10i8) as u8; // 1024-byte records
        v[..512].copy_from_slice(&boot);
        let n = 16 + extra.len() as u64;
        let mft_clusters = (n * RECORD as u64).div_ceil(CLUSTER as u64);
        let mut recs = vec![record(true, false, "$MFT", ROOT_ID, Some(D::Runs(&[(4, mft_clusters)], n * RECORD as u64)))];
        for i in 1..16 {
            recs.push(match i {
                5 => record(true, true, ".", ROOT_ID, None),
                6 => record(true, false, "$Bitmap", ROOT_ID, Some(D::Runs(&[(2, 1)], clusters.div_ceil(8)))),
                _ => record(true, false, &format!("$Meta{i}"), ROOT_ID, None),
            });
        }
        recs.extend(extra.iter().cloned());
        for (i, r) in recs.iter().enumerate() {
            let at = 4 * CLUSTER + i * RECORD;
            v[at..at + RECORD].copy_from_slice(r);
        }
        for c in used.iter().chain(&[0, 1, 2, 3]).chain(&(4..4 + mft_clusters).collect::<Vec<_>>()) {
            v[2 * CLUSTER + (*c / 8) as usize] |= 1 << (c % 8);
        }
        v
    }
    pub const ROOT_ID: u64 = 5;
}

#[cfg(test)]
mod tests {
    use super::fixture::*;
    use super::*;
    use crate::disk::reader::MemReader;

    fn reader(vol: Vec<u8>, at: usize) -> MemReader {
        let mut r = MemReader::new(at + vol.len());
        r.data[at..].copy_from_slice(&vol);
        r
    }

    #[test]
    fn decode_runs_handles_negative_and_sparse() {
        // 0x21: len 1 byte, off 2 bytes. 2nd run jumps back by 0x10; 3rd is sparse.
        let b = [0x21, 0x04, 0x00, 0x01, 0x21, 0x02, 0xF0, 0xFF, 0x01, 0x05, 0x00];
        assert_eq!(
            decode_runs(&b).unwrap(),
            [Run { lcn: Some(0x100), len: 4 }, Run { lcn: Some(0xF0), len: 2 }, Run { lcn: None, len: 5 }]
        );
        assert!(decode_runs(&[0x21, 0x04]).is_none(), "truncated");
        assert!(decode_runs(&[0x21, 0x01, 0x00, 0x80]).is_none(), "negative lcn");
    }

    #[test]
    fn damaged_fixup_rejects_record() {
        let mut rec = record(true, false, "a.txt", ROOT_ID, Some(D::Res(b"hi")));
        assert_eq!(parse_record(&mut rec.clone()).unwrap().data, Data::Resident(b"hi".to_vec()));
        rec[1022] = 9; // torn sector tail
        assert!(parse_record(&mut rec).is_none());
        assert!(parse_record(&mut [0u8; 8]).is_none());
    }

    #[test]
    fn quick_scan_finds_deleted_files_with_paths_and_chance() {
        let docs = 16;
        let extra = vec![
            record(false, true, "Docs", ROOT_ID, None),                                  // 16 deleted folder
            record(false, false, "note.txt", docs, Some(D::Res(b"hello"))),             // 17
            record(false, false, "photo.jpg", docs, Some(D::Runs(&[(10, 2)], 5000))),   // 18 clusters free
            record(false, false, "old.bin", ROOT_ID, Some(D::Runs(&[(12, 1)], 100))),  // 19 cluster reused
            record(true, false, "live.doc", ROOT_ID, Some(D::Res(b"x"))),               // 20 not deleted
            record(false, false, "lost.txt", 999, None),                                // 21 parent gone
        ];
        let vol = volume(32, &extra, &[12]);
        let mut r = reader(vol, 1 << 20);
        let v = Volume::open(&mut r, 1 << 20, 32 * CLUSTER as u64).unwrap();
        let o = scan(&mut r, &v, false, &Control::default(), |_| {});
        let got: Vec<_> = o.files.iter().map(|f| (f.dir.as_str(), f.name.as_str(), f.size, f.chance)).collect();
        assert_eq!(
            got,
            [("Docs", "note.txt", 5, "good"), ("Docs", "photo.jpg", 5000, "good"), ("", "old.bin", 100, "poor"), ("?", "lost.txt", 0, "good")]
        );
        assert_eq!(o.files[0].modified, Some(1000));
        let all = scan(&mut r, &v, true, &Control::default(), |_| {});
        assert!(all.files.iter().any(|f| f.name == "live.doc" && !f.deleted));
    }

    #[test]
    fn boot_backup_used_when_primary_wiped() {
        let mut vol = volume(32, &[], &[]);
        let boot = vol[..512].to_vec();
        let n = vol.len();
        vol[n - 512..].copy_from_slice(&boot);
        vol[..512].fill(0);
        let mut r = reader(vol, 0);
        assert!(Volume::open(&mut r, 0, n as u64).is_ok());
        assert!(Volume::open(&mut r, 0, 0).is_err());
    }

    #[test]
    fn recover_writes_content_and_never_overwrites() {
        let mut vol_bytes = volume(32, &[record(false, false, "photo.jpg", ROOT_ID, Some(D::Runs(&[(10, 2)], 5000)))], &[]);
        for (i, b) in vol_bytes[10 * CLUSTER..12 * CLUSTER].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let expect: Vec<u8> = (0..5000).map(|i| (i % 251) as u8).collect();
        let mut r = reader(vol_bytes, 0);
        let v = Volume::open(&mut r, 0, 32 * CLUSTER as u64).unwrap();
        let dest = std::env::temp_dir().join(format!("diskrescue-ntfs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let wanted = [Wanted { id: 16, path: "../Pics/photo.jpg".into() }, Wanted { id: 16, path: "Pics/photo.jpg".into() }, Wanted { id: 9999, path: "x".into() }];
        let o = recover(&mut r, &v, &wanted, &dest, &Control::default(), |_| {});
        assert_eq!((o.saved, o.failed.len(), o.cancelled), (2, 1, false));
        assert_eq!(fs::read(dest.join("Pics/photo.jpg")).unwrap(), expect);
        assert_eq!(fs::read(dest.join("Pics/photo (1).jpg")).unwrap(), expect);
        fs::remove_dir_all(&dest).unwrap();
    }

    #[test]
    fn head_reads_only_the_start() {
        let mut vol_bytes = volume(32, &[record(false, false, "photo.jpg", ROOT_ID, Some(D::Runs(&[(10, 2)], 5000)))], &[]);
        for (i, b) in vol_bytes[10 * CLUSTER..12 * CLUSTER].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let mut r = reader(vol_bytes, 0);
        let v = Volume::open(&mut r, 0, 32 * CLUSTER as u64).unwrap();
        let rec = v.read_record(&mut r, 16).unwrap();
        let all = head(&mut r, &v, &rec, 1 << 20).unwrap();
        assert_eq!(all.len(), 5000, "never past the file size");
        assert_eq!(head(&mut r, &v, &rec, 100).unwrap(), all[..100]);
        let mut mid = [0u8; 10];
        read_range(&mut r, &v, &rec, 4990, &mut mid).unwrap();
        assert_eq!(mid, all[4990..5000]);
    }

    #[test]
    fn safe_rel_strips_traversal_and_reserved_names() {
        assert_eq!(safe_rel(r"..\a/./b:c?/CON.txt"), PathBuf::from("a").join("b_c_").join("_CON.txt"));
        assert_eq!(safe_rel("dir. /x"), PathBuf::from("dir").join("x"));
        assert_eq!(safe_rel("COM1"), PathBuf::from("_COM1"));
        assert_eq!(safe_rel("COMMON"), PathBuf::from("COMMON"));
    }
}
