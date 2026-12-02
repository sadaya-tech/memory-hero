//! Read-only HFS+ / HFSX (Mac disks before APFS): list files from the Catalog B-tree and find
//! deleted ones from record remnants left in node slack and in freed nodes. File data is described
//! as an `ntfs::Record` on the raw disk, so NTFS's copy-out and preview code is reused.
//! All fields are big-endian. Everything read from disk is untrusted and bounds-checked.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::disk::reader::BlockReader;
use crate::job::Control;
use crate::ntfs::{self, read_bytes, read_range, Data, FoundFile, Record, RecoverOutcome, Run, ScanOutcome, Wanted};
use crate::partition::scanner::Progress;

const ROOT_FOLDER: u32 = 2;
/// IDs below this belong to HFS+'s own files (catalog, extents, …).
const FIRST_USER_ID: u32 = 16;
const FILE_RECORD: u64 = 2;
const FOLDER_RECORD: u64 = 1;
const FILE_RECORD_LEN: usize = 248;
const FOLDER_RECORD_LEN: usize = 88;
const LEAF: u8 = 0xFF;
/// Seconds between 1904-01-01 (HFS+ epoch) and 1970-01-01.
const MAC_EPOCH: i64 = 2_082_844_800;
/// BSD UF_COMPRESSED in ownerFlags: the data lives in a decmpfs attribute / resource fork.
const UF_COMPRESSED: u64 = 0x20;
const NODES_PER_READ: usize = 64;

fn be(b: &[u8], o: usize, n: usize) -> Option<u64> {
    Some(b.get(o..o.checked_add(n)?)?.iter().fold(0, |a, &x| a << 8 | x as u64))
}

type Extent = (u64, u64); // (start block, block count)

fn extents(b: &[u8], o: usize) -> Vec<Extent> {
    (0..8).filter_map(|i| Some((be(b, o + 8 * i, 4)?, be(b, o + 8 * i + 4, 4)?))).filter(|e| e.1 > 0).collect()
}

/// A catalog file record found in a node (live or a remnant).
#[derive(Debug, Clone)]
struct FileRec {
    /// byte position of the record's key in the catalog file: the id the UI gets
    pos: u64,
    parent: u32,
    name: String,
    id: u32,
    modified: Option<i64>,
    size: u64,
    extents: Vec<Extent>,
    total_blocks: u64,
    compressed: bool,
    hard_link: bool,
}

/// Parse a catalog key + file/folder record at byte `o` of a node.
/// Some(Ok(file)) / Some(Err((folder id, parent, name))) / None.
fn parse_at(node: &[u8], o: usize, next_id: u64) -> Option<Result<FileRec, (u32, u32, String)>> {
    let k = be(node, o, 2)? as usize;
    let n = be(node, o + 6, 2)? as usize;
    if k != 6 + 2 * n || n == 0 || n > 255 {
        return None;
    }
    let parent = be(node, o + 2, 4)?;
    let units: Vec<u16> = (0..n).map(|i| be(node, o + 8 + 2 * i, 2).map(|u| u as u16)).collect::<Option<_>>()?;
    if parent == 0 || parent >= next_id || units.contains(&0) {
        return None;
    }
    let name = String::from_utf16(&units).ok()?.replace('/', ":"); // HFS+ stores ':' as '/'
    let d = o + 2 + k;
    let id = be(node, d + 8, 4)?;
    if !(FIRST_USER_ID as u64..next_id).contains(&id) && id != ROOT_FOLDER as u64 {
        return None;
    }
    match be(node, d, 2)? {
        FILE_RECORD if d + FILE_RECORD_LEN <= node.len() => {
            let mac = be(node, d + 16, 4)? as i64;
            Some(Ok(FileRec {
                pos: o as u64,
                parent: parent as u32,
                name,
                id: id as u32,
                modified: (mac > 0).then(|| (mac - MAC_EPOCH) * 1000),
                size: be(node, d + 88, 8)?,
                total_blocks: be(node, d + 88 + 12, 4)?,
                extents: extents(node, d + 88 + 16),
                compressed: be(node, d + 41, 1)? & UF_COMPRESSED != 0,
                hard_link: node.get(d + 48..d + 56) == Some(b"hlnkhfs+"),
            }))
        }
        FOLDER_RECORD if d + FOLDER_RECORD_LEN <= node.len() => Some(Err((id as u32, parent as u32, name))),
        _ => None,
    }
}

/// Record start offsets from a node's offset table, when the table makes sense.
fn table(node: &[u8]) -> Option<Vec<usize>> {
    let n = be(node, 10, 2)? as usize;
    let len = node.len();
    if 14 + 2 * (n + 1) > len {
        return None;
    }
    let offs: Vec<usize> = (0..n).map(|i| be(node, len - 2 * (i + 1), 2).map(|o| o as usize)).collect::<Option<_>>()?;
    offs.iter().all(|&o| (14..len).contains(&o)).then_some(offs)
}

pub struct Volume {
    block: u64,
    total_blocks: u64,
    next_id: u64,
    catalog: Record,
    alloc: Record,
    /// data-fork extents beyond the 8 in the catalog record, per file id, in file order
    overflow: HashMap<u32, Vec<Extent>>,
    offset: u64,
    ss: u64,
    disk: ntfs::Volume,
}

impl Volume {
    /// None = no HFS+/HFSX volume header at `offset`; Err = there is one, but it is unusable.
    pub fn open(r: &mut dyn BlockReader, offset: u64) -> Option<Result<Volume, String>> {
        let mut h = [0u8; 512];
        read_bytes(r, offset + 1024, &mut h);
        if !matches!((&h[0..2], be(&h, 2, 2)?), (b"H+", 4) | (b"HX", 5)) {
            return None;
        }
        let ss = r.sector_size() as u64;
        let damaged = || Err(t!("Struktur HFS+ di partisi ini rusak. Coba Deep Scan.", "The HFS+ structure on this partition is damaged. Try Deep Scan."));
        let block = be(&h, 40, 4)?;
        if !block.is_power_of_two() || block < 512 || block % ss != 0 || offset % ss != 0 {
            return Some(damaged());
        }
        let mut v = Volume {
            block,
            total_blocks: be(&h, 44, 4)?,
            next_id: be(&h, 64, 4)?,
            catalog: Record { in_use: true, is_dir: false, name: None, parent: 0, modified: None, data: Data::None },
            alloc: Record { in_use: true, is_dir: false, name: None, parent: 0, modified: None, data: Data::None },
            overflow: HashMap::new(),
            offset,
            ss,
            disk: ntfs::Volume::raw(ss, r.size() / ss),
        };
        let fork = |o: usize| (be(&h, o, 8).unwrap_or(0), extents(&h, o + 16));
        let ((alloc_size, alloc_ext), (ext_size, ext_ext), (cat_size, mut cat_ext)) = (fork(112), fork(192), fork(272));
        v.alloc = v.record_of(alloc_size, &alloc_ext);
        let extents_file = v.record_of(ext_size, &ext_ext);
        v.overflow = v.read_overflow(r, &extents_file);
        cat_ext.extend(v.overflow.get(&4).cloned().unwrap_or_default()); // catalog file id = 4
        v.catalog = v.record_of(cat_size, &cat_ext);
        if cat_size == 0 || v.node_size(r).is_none() {
            return Some(damaged());
        }
        Some(Ok(v))
    }

    fn runs(&self, ext: &[Extent]) -> Vec<Run> {
        let per = self.block / self.ss;
        ext.iter()
            .filter(|e| e.0 + e.1 <= self.total_blocks)
            .map(|&(s, n)| Run { lcn: Some((self.offset + s * self.block) / self.ss), len: n * per })
            .collect()
    }

    fn record_of(&self, size: u64, ext: &[Extent]) -> Record {
        let alloc = ext.iter().map(|e| e.1 * self.block).sum();
        Record { in_use: true, is_dir: false, name: None, parent: 0, modified: None, data: Data::Runs { runs: self.runs(ext), size, alloc } }
    }

    fn read(&self, r: &mut dyn BlockReader, file: &Record, pos: u64, buf: &mut [u8]) -> bool {
        pos + buf.len() as u64 <= file.size() && read_range(r, &self.disk, file, pos, buf).is_ok()
    }

    /// Node size from a B-tree's header node.
    fn btree_header(&self, r: &mut dyn BlockReader, file: &Record) -> Option<(usize, u64)> {
        let mut h = [0u8; 512];
        self.read(r, file, 0, &mut h[..file.size().min(512) as usize]).then_some(())?;
        let size = be(&h, 14 + 18, 2)? as usize;
        (h[8] == 1 && (512..=32768).contains(&size) && size.is_power_of_two()).then_some((size, be(&h, 14 + 10, 4)?))
    }

    fn node_size(&self, r: &mut dyn BlockReader) -> Option<usize> {
        self.btree_header(r, &self.catalog).map(|h| h.0)
    }

    /// Extents Overflow file: every data-fork (and the catalog's own) extent record, by file id.
    fn read_overflow(&self, r: &mut dyn BlockReader, file: &Record) -> HashMap<u32, Vec<Extent>> {
        let mut out: HashMap<u32, Vec<(u64, Vec<Extent>)>> = HashMap::new();
        let Some((size, mut leaf)) = self.btree_header(r, file) else { return HashMap::new() };
        let mut node = vec![0u8; size];
        let mut seen = HashSet::new();
        while leaf != 0 && seen.insert(leaf) && self.read(r, file, leaf * size as u64, &mut node) && node[8] == LEAF {
            for o in table(&node).unwrap_or_default() {
                // key: length 10, fork type, pad, file id, start block; then 8 extents
                if be(&node, o, 2) == Some(10) && node.get(o + 2) == Some(&0) {
                    if let (Some(id), Some(start)) = (be(&node, o + 4, 4), be(&node, o + 8, 4)) {
                        out.entry(id as u32).or_default().push((start, extents(&node, o + 12)));
                    }
                }
            }
            leaf = be(&node, 0, 4).unwrap_or(0);
        }
        out.into_iter()
            .map(|(id, mut v)| {
                v.sort_by_key(|e| e.0);
                (id, v.into_iter().flat_map(|e| e.1).collect())
            })
            .collect()
    }

    /// All data extents of a file: the 8 in its record, plus overflow when the file is live.
    fn file_extents(&self, f: &FileRec, live: bool) -> Vec<Extent> {
        let mut ext = f.extents.clone();
        if live && ext.iter().map(|e| e.1).sum::<u64>() < f.total_blocks {
            ext.extend(self.overflow.get(&f.id).cloned().unwrap_or_default());
        }
        ext
    }

    fn chance(&self, r: &mut dyn BlockReader, bitmap: &mut HashMap<u64, Vec<u8>>, f: &FileRec) -> &'static str {
        if f.size == 0 {
            return "good";
        }
        let ext = self.file_extents(f, false);
        if ext.is_empty() {
            return "poor";
        }
        // Allocation File: one bit per block, most significant bit first.
        let mut used = |b: u64| -> Option<bool> {
            let chunk = b / 8 / 4096;
            if !bitmap.contains_key(&chunk) {
                let mut buf = vec![0u8; (self.alloc.size().saturating_sub(chunk * 4096)).min(4096) as usize];
                self.read(r, &self.alloc, chunk * 4096, &mut buf);
                bitmap.insert(chunk, buf);
            }
            bitmap[&chunk].get((b / 8 % 4096) as usize).map(|byte| byte >> (7 - b % 8) & 1 == 1)
        };
        let Some(first) = used(ext[0].0) else { return "unknown" };
        if first {
            return "poor";
        }
        let blocks: Vec<u64> = ext.iter().flat_map(|&(s, n)| s..s + n).take(f.size.div_ceil(self.block) as usize).collect();
        let covered = blocks.len() as u64 * self.block >= f.size;
        match blocks.iter().map(|&b| used(b)).collect::<Option<Vec<bool>>>() {
            None => "unknown",
            Some(u) if u.contains(&true) || !covered => "partial",
            _ => "good",
        }
    }

    /// Quick Scan: every file in the catalog, plus deleted ones whose records survive in node slack
    /// or freed nodes. `include_existing` also lists live files.
    pub fn scan(&self, r: &mut dyn BlockReader, include_existing: bool, ctl: &Control, mut on_progress: impl FnMut(&Progress)) -> ScanOutcome {
        let size = self.node_size(r).unwrap_or(4096);
        let first_leaf = self.btree_header(r, &self.catalog).map_or(0, |h| h.1);
        let nodes = self.catalog.size() / size as u64;
        let mut p = Progress { total_bytes: self.catalog.size(), ..Default::default() };
        let mut next = vec![0u32; nodes as usize];
        // (node, offset) of records in a leaf node's offset table; live only if that node is in the leaf chain
        let mut in_table: HashSet<(u64, usize)> = HashSet::new();
        let mut files: Vec<(u64, usize, FileRec)> = vec![];
        let mut folders: HashMap<u32, (u32, String)> = HashMap::new();
        let mut remnant_folders: Vec<(u32, u32, String)> = vec![];
        let mut buf = vec![0u8; size * NODES_PER_READ];
        let mut cancelled = false;
        let mut n = 0u64;
        while n < nodes {
            if !ctl.proceed() {
                cancelled = true;
                break;
            }
            let count = (nodes - n).min(NODES_PER_READ as u64) as usize;
            let chunk = &mut buf[..count * size];
            self.read(r, &self.catalog, n * size as u64, chunk);
            for (i, node) in chunk.chunks_exact(size).enumerate() {
                let idx = n + i as u64;
                next[idx as usize] = be(node, 0, 4).unwrap_or(0) as u32;
                let offs = (node[8] == LEAF).then(|| table(node)).flatten().unwrap_or_default();
                in_table.extend(offs.iter().map(|&o| (idx, o)));
                for o in (14..size).step_by(2) {
                    match parse_at(node, o, self.next_id) {
                        Some(Ok(mut f)) => {
                            f.pos = idx * size as u64 + o as u64;
                            files.push((idx, o, f));
                        }
                        Some(Err((id, parent, name))) if offs.contains(&o) => {
                            folders.insert(id, (parent, name));
                        }
                        Some(Err(folder)) => remnant_folders.push(folder),
                        None => {}
                    }
                }
            }
            n += count as u64;
            p.done_bytes = n * size as u64;
            on_progress(&p);
        }
        // Live = reachable through the leaf chain; a folder record outside it is only a fallback name.
        let mut chain = HashSet::new();
        let mut leaf = first_leaf;
        while leaf != 0 && (leaf as usize) < next.len() && chain.insert(leaf) {
            leaf = next[leaf as usize] as u64;
        }
        for (id, parent, name) in remnant_folders {
            folders.entry(id).or_insert((parent, name));
        }
        let (live, dead): (Vec<_>, Vec<_>) = files.into_iter().partition(|(node, o, _)| chain.contains(node) && in_table.contains(&(*node, *o)));
        let live_ids: HashSet<u32> = live.iter().map(|x| x.2.id).collect();
        // One entry per deleted file id: the newest remnant.
        let mut deleted: HashMap<u32, FileRec> = HashMap::new();
        for (_, _, f) in dead.into_iter().filter(|x| !live_ids.contains(&x.2.id)) {
            match deleted.get(&f.id) {
                Some(old) if old.modified >= f.modified => {}
                _ => {
                    deleted.insert(f.id, f);
                }
            }
        }
        let mut bitmap = HashMap::new();
        let mut out = vec![];
        let shown_live = live.into_iter().map(|x| (x.2, false)).filter(|_| include_existing);
        for (f, is_deleted) in shown_live.chain(deleted.into_values().map(|f| (f, true))) {
            let chance = if is_deleted { self.chance(r, &mut bitmap, &f) } else { "good" };
            out.push(FoundFile { id: f.pos, dir: path(&folders, f.parent), name: f.name, size: f.size, modified: f.modified, deleted: is_deleted, chance });
        }
        p.found = out.len();
        on_progress(&p);
        ScanOutcome { files: out, bad_sectors: p.bad_sectors, cancelled }
    }

    /// The file whose catalog record starts at catalog byte `pos` (from `scan`), as a Record on the raw disk.
    pub fn record(&self, r: &mut dyn BlockReader, pos: u64) -> Option<Record> {
        let mut b = vec![0u8; 2 + 516 + FILE_RECORD_LEN];
        let len = (self.catalog.size().checked_sub(pos)?).min(b.len() as u64) as usize;
        self.read(r, &self.catalog, pos, &mut b[..len]).then_some(())?;
        let f = parse_at(&b[..len], 0, self.next_id)?.ok()?;
        let data = if f.compressed {
            Data::Unsupported(crate::i18n::ts(
                "File ini dikompres oleh macOS (HFS+ compression); belum didukung.",
                "This file is compressed by macOS (HFS+ compression); not supported yet.",
            ))
        } else if f.hard_link {
            // shortcut: hard links point at an iNode file in a hidden folder; resolve them if users hit it.
            Data::Unsupported(crate::i18n::ts("File ini hard link HFS+; belum didukung.", "This file is an HFS+ hard link; not supported yet."))
        } else if f.size == 0 {
            Data::Resident(vec![])
        } else {
            // A deleted file's overflow records are deleted with it, so this only adds them for live files.
            let ext = self.file_extents(&f, true);
            if ext.is_empty() {
                Data::Unsupported(crate::i18n::ts("Lokasi data file ini sudah hilang.", "This file's data location is gone."))
            } else {
                self.record_of(f.size, &ext).data
            }
        };
        Some(Record { in_use: true, is_dir: false, name: None, parent: 0, modified: f.modified, data })
    }

    pub fn into_disk(self) -> ntfs::Volume {
        self.disk
    }

    /// Copy files out by catalog position into `dest`. The source is only read.
    pub fn recover(&self, r: &mut dyn BlockReader, wanted: &[Wanted], dest: &Path, ctl: &Control, on_progress: impl FnMut(&Progress)) -> RecoverOutcome {
        let items = wanted.iter().map(|w| (w.path.clone(), self.record(r, w.id))).collect();
        ntfs::write_out(r, &self.disk, items, dest, ctl, on_progress)
    }
}

/// "a/b" from the root folder; "?" where a parent folder is unknown (like NTFS orphans).
fn path(folders: &HashMap<u32, (u32, String)>, mut id: u32) -> String {
    let mut parts = vec![];
    while id != ROOT_FOLDER {
        match folders.get(&id).filter(|_| parts.len() < 256) {
            Some((parent, name)) => {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::reader::MemReader;

    const BS: usize = 4096;

    fn put(d: &mut [u8], at: usize, v: u64, n: usize) {
        d[at..at + n].copy_from_slice(&v.to_be_bytes()[8 - n..]);
    }
    fn key(parent: u32, name: &str) -> Vec<u8> {
        let u: Vec<u16> = name.encode_utf16().collect();
        let mut k = vec![0u8; 8 + 2 * u.len()];
        put(&mut k, 0, (6 + 2 * u.len()) as u64, 2);
        put(&mut k, 2, parent as u64, 4);
        put(&mut k, 6, u.len() as u64, 2);
        for (i, c) in u.iter().enumerate() {
            put(&mut k, 8 + 2 * i, *c as u64, 2);
        }
        k
    }
    fn file(parent: u32, name: &str, id: u32, size: u64, ext: &[(u64, u64)], total: u64) -> Vec<u8> {
        let mut r = key(parent, name);
        let d = r.len();
        r.resize(d + FILE_RECORD_LEN, 0);
        put(&mut r, d, 2, 2);
        put(&mut r, d + 8, id as u64, 4);
        put(&mut r, d + 16, (MAC_EPOCH + 1_700_000_000) as u64, 4);
        put(&mut r, d + 88, size, 8);
        put(&mut r, d + 100, total, 4);
        for (i, (s, n)) in ext.iter().enumerate() {
            put(&mut r, d + 104 + 8 * i, *s, 4);
            put(&mut r, d + 108 + 8 * i, *n, 4);
        }
        r
    }
    fn folder(parent: u32, name: &str, id: u32) -> Vec<u8> {
        let mut r = key(parent, name);
        let d = r.len();
        r.resize(d + FOLDER_RECORD_LEN, 0);
        put(&mut r, d, 1, 2);
        put(&mut r, d + 8, id as u64, 4);
        r
    }
    /// A B-tree node: `table` records are listed in the offset table, `slack` bytes follow unlisted.
    fn node(kind: u8, flink: u32, table: &[Vec<u8>], slack: &[u8]) -> Vec<u8> {
        let mut n = vec![0u8; BS];
        put(&mut n, 0, flink as u64, 4);
        n[8] = kind;
        put(&mut n, 10, table.len() as u64, 2);
        let mut o = 14;
        for (i, rec) in table.iter().enumerate() {
            n[o..o + rec.len()].copy_from_slice(rec);
            put(&mut n, BS - 2 * (i + 1), o as u64, 2);
            o += rec.len();
        }
        n[o..o + slack.len()].copy_from_slice(slack);
        n
    }
    fn header(first_leaf: u32, total: u32) -> Vec<u8> {
        let mut h = vec![0u8; 106];
        put(&mut h, 10, first_leaf as u64, 4);
        put(&mut h, 18, BS as u64, 2);
        put(&mut h, 22, total as u64, 4);
        node(1, 0, &[h], &[])
    }

    /// Blocks: 0 volume header, 1 allocation bitmap, 2-3 extents tree, 4-7 catalog, data from 20.
    fn volume() -> MemReader {
        let mut d = vec![0u8; 128 * BS];
        let h = 1024;
        d[h..h + 2].copy_from_slice(b"H+");
        put(&mut d, h + 2, 4, 2);
        put(&mut d, h + 40, BS as u64, 4);
        put(&mut d, h + 44, 128, 4);
        put(&mut d, h + 64, 100, 4);
        let fork = |d: &mut Vec<u8>, o: usize, start: u64, blocks: u64| {
            put(d, h + o, blocks * BS as u64, 8);
            put(d, h + o + 12, blocks, 4);
            put(d, h + o + 16, start, 4);
            put(d, h + o + 20, blocks, 4);
        };
        fork(&mut d, 112, 1, 1);
        fork(&mut d, 192, 2, 2);
        fork(&mut d, 272, 4, 4);
        // extents tree: big.bin (id 23) has a 9th extent at block 60
        let mut ext = vec![0u8; 12 + 64];
        put(&mut ext, 0, 10, 2);
        put(&mut ext, 4, 23, 4);
        put(&mut ext, 8, 8, 4);
        put(&mut ext, 12, 60, 4);
        put(&mut ext, 16, 1, 4);
        d[2 * BS..3 * BS].copy_from_slice(&header(1, 2));
        d[3 * BS..4 * BS].copy_from_slice(&node(LEAF, 0, &[ext], &[]));
        // catalog: node 1 → node 2 is the leaf chain; node 3 is a freed node with old records
        let big: Vec<(u64, u64)> = (0..8).map(|i| (40 + 2 * i, 1)).collect();
        let old = file(99, "old.txt", 22, 50, &[(20, 1)], 1);
        d[4 * BS..5 * BS].copy_from_slice(&header(1, 4));
        d[5 * BS..6 * BS].copy_from_slice(&node(LEAF, 2, &[folder(2, "Docs", 17), file(2, "keep.txt", 20, 100, &[(20, 1)], 1)], &old));
        d[6 * BS..7 * BS].copy_from_slice(&node(LEAF, 0, &[file(17, "big.bin", 23, 9 * BS as u64, &big, 9)], &[]));
        let photo = file(17, "photo.jpg", 21, 6000, &[(30, 2)], 2);
        let stale = file(2, "keep.txt", 20, 100, &[(20, 1)], 1);
        d[7 * BS..8 * BS].copy_from_slice(&node(0, 0, &[], &[photo, stale].concat()));
        // allocation bitmap: blocks 0-7, 20, 40..54 even, 60
        for b in (0..8).chain([20, 60]).chain((40..56).step_by(2)) {
            d[BS + b / 8] |= 0x80 >> (b % 8);
        }
        d[20 * BS..20 * BS + 100].fill(b'k');
        d[30 * BS..30 * BS + 6000].fill(b'p');
        for i in 0..8 {
            d[(40 + 2 * i) * BS..(41 + 2 * i) * BS].fill(i as u8);
        }
        d[60 * BS..61 * BS].fill(8);
        let mut r = MemReader::new(d.len());
        r.data = d;
        r
    }

    fn files(v: &Volume, r: &mut MemReader, all: bool) -> Vec<(String, String, bool, &'static str)> {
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

    #[test]
    fn finds_deleted_remnants_but_not_stale_copies_of_live_files() {
        let mut r = volume();
        let v = Volume::open(&mut r, 0).unwrap().unwrap();
        let s = |d: &str, n: &str, del: bool, c: &'static str| (d.to_string(), n.to_string(), del, c);
        assert_eq!(files(&v, &mut r, false), [s("?", "old.txt", true, "poor"), s("Docs", "photo.jpg", true, "good")]);
        assert_eq!(files(&v, &mut r, true), [
            s("", "keep.txt", false, "good"),
            s("?", "old.txt", true, "poor"),
            s("Docs", "big.bin", false, "good"),
            s("Docs", "photo.jpg", true, "good"),
        ]);
    }

    #[test]
    fn reads_data_including_overflow_extents() {
        let mut r = volume();
        let v = Volume::open(&mut r, 0).unwrap().unwrap();
        assert_eq!(content(&v, &mut r, "photo.jpg"), vec![b'p'; 6000]);
        assert_eq!(content(&v, &mut r, "keep.txt"), vec![b'k'; 100]);
        let big = content(&v, &mut r, "big.bin");
        assert_eq!(big.len(), 9 * BS);
        assert!((0..9).all(|i| big[i * BS..(i + 1) * BS].iter().all(|&b| b == i as u8)));
        let f = v.scan(&mut r, false, &Control::default(), |_| {}).files.into_iter().find(|f| f.name == "photo.jpg").unwrap();
        assert_eq!(f.modified, Some(1_700_000_000_000));
    }

    #[test]
    fn not_hfs() {
        let mut r = MemReader::new(1 << 16);
        assert!(Volume::open(&mut r, 0).is_none());
    }
}
