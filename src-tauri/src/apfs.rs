//! Read-only APFS: find the newest container superblock (checkpoint), resolve virtual objects
//! through object maps, list the volumes (name, role, encryption), and walk each volume's
//! file-system B-tree for folders, files and their extents. File data is described as an
//! `ntfs::Record` on the raw disk, so NTFS's copy-out and preview code is reused.
//! Every block is checksummed and every offset bounds-checked: the disk is untrusted.

use std::collections::HashMap;
use std::path::Path;

use crate::disk::reader::BlockReader;
use crate::job::Control;
use crate::ntfs::{self, read_bytes, Data, FoundFile, Record, RecoverOutcome, Run, ScanOutcome, Wanted};
use crate::partition::scanner::Progress;

/// Checkpoint descriptor blocks looked at; real containers have a few hundred at most.
const MAX_DESC: u64 = 4096;
/// B-tree depth bound, so a corrupt tree cannot loop.
const MAX_DEPTH: usize = 8;
const BTNODE_ROOT: u64 = 1;
const BTNODE_FIXED_KV: u64 = 4;
/// btree_info_t at the end of a root node
const BTREE_INFO: usize = 40;
const OMAP_VAL_DELETED: u64 = 1;
const APFS_FS_UNENCRYPTED: u64 = 1;
/// btree_info_t.bt_flags: child pointers are physical block numbers, not virtual oids
const BTREE_PHYSICAL: u64 = 0x10;
/// apfs_incompatible_features: directory record keys carry a name hash
const INCOMPAT_HASHED: u64 = 0x1 | 0x8;
const OID_MASK: u64 = (1 << 60) - 1;
const J_INODE: u64 = 3;
const J_FILE_EXTENT: u64 = 8;
const J_DIR_REC: u64 = 9;
const DT_DIR: u64 = 4;
const DT_REG: u64 = 8;
const INO_EXT_TYPE_DSTREAM: u8 = 8;
const ROOT_DIR: u64 = 2;
const UF_COMPRESSED: u64 = 0x20;
/// File ids handed to the UI pack the volume index above this many bits (keeps them < 2^53 for JS).
const ID_BITS: u32 = 48;

/// Volumes a person stores files on; Preboot, Recovery, VM, Update etc. are macOS housekeeping.
pub fn user_facing(role: u64) -> bool {
    matches!(role, 0 | 1 | 2 | 0x40)
}

/// (level, [(key offset, key length, value offset, value length)]) of a B-tree node.
fn node_entries(node: &[u8]) -> Option<(u64, Vec<(usize, usize, usize, usize)>)> {
    let bs = node.len();
    let (flags, level, n) = (le(node, 32, 2)?, le(node, 34, 2)?, le(node, 36, 4)? as usize);
    let toc = 56 + le(node, 40, 2)? as usize;
    let keys = toc + le(node, 42, 2)? as usize;
    let vals_end = bs.checked_sub(if flags & BTNODE_ROOT != 0 { BTREE_INFO } else { 0 })?;
    let fixed = flags & BTNODE_FIXED_KV != 0;
    let mut out = Vec::with_capacity(n.min(bs / 4));
    for i in 0..n.min(bs / 4) {
        let (k, kl, v, vl) = if fixed {
            // object maps: 16-byte keys; 16-byte values in leaves, 8-byte child oids above
            (le(node, toc + 4 * i, 2)?, 16, le(node, toc + 4 * i + 2, 2)?, if level == 0 { 16 } else { 8 })
        } else {
            let e = toc + 8 * i;
            (le(node, e, 2)?, le(node, e + 2, 2)?, le(node, e + 4, 2)?, le(node, e + 6, 2)?)
        };
        let (ko, vo) = (keys + k as usize, vals_end.checked_sub(v as usize)?);
        if ko + kl as usize > bs || vo + vl as usize > bs {
            return None;
        }
        out.push((ko, kl as usize, vo, vl as usize));
    }
    Some((level, out))
}

/// Little-endian integer of `n` bytes at `o`; None when out of bounds.
fn le(b: &[u8], o: usize, n: usize) -> Option<u64> {
    Some(b.get(o..o.checked_add(n)?)?.iter().rev().fold(0, |a, &x| a << 8 | x as u64))
}

/// APFS object checksum (Fletcher-64 over 32-bit words, of everything after the checksum field).
pub fn fletcher64(data: &[u8]) -> u64 {
    const M: u64 = 0xFFFF_FFFF;
    let (mut s1, mut s2) = (0u64, 0u64);
    for w in data.chunks_exact(4) {
        s1 = (s1 + u32::from_le_bytes(w.try_into().unwrap()) as u64) % M;
        s2 = (s2 + s1) % M;
    }
    let c1 = M - (s1 + s2) % M;
    let c2 = M - (s1 + c1) % M;
    c2 << 32 | c1
}

fn checksum_ok(b: &[u8]) -> bool {
    b.len() > 32 && le(b, 0, 8) == Some(fletcher64(&b[8..]))
}

#[derive(Debug, PartialEq)]
pub struct VolumeInfo {
    pub name: String,
    /// APFS_VOL_ROLE_*: 0 none, 1 system, 2 user, 4 recovery, 8 vm, 0x10 preboot, 0x40 data, …
    pub role: u64,
    pub encrypted: bool,
    /// physical block of the volume's object map
    omap: u64,
    /// virtual oid of the file-system tree root
    root_tree: u64,
    incompat: u64,
}

pub struct Container {
    offset: u64,
    pub block: u64,
    blocks: u64,
    xid: u64,
    omap: u64,
    fs_oids: Vec<u64>,
}

impl Container {
    /// The container whose superblock is at disk byte `offset`; None = not APFS (or unreadable).
    pub fn open(r: &mut dyn BlockReader, offset: u64) -> Option<Container> {
        let mut head = vec![0u8; 4096];
        read_bytes(r, offset, &mut head);
        if &head[32..36] != b"NXSB" {
            return None;
        }
        let block = le(&head, 36, 4)?;
        if !(4096..=65536).contains(&block) || !block.is_power_of_two() {
            return None;
        }
        let blocks = le(&head, 40, 8)?;
        let mut c = Container { offset, block, blocks, xid: 0, omap: 0, fs_oids: vec![] };
        // Block 0 is only rewritten now and then; the newest valid superblock in the checkpoint
        // descriptor area is the current state.
        let b0 = c.read(r, 0)?;
        let mut best = Some(b0).filter(|b| checksum_ok(b));
        let (desc_blocks, desc_base) = (le(&head, 104, 4)?, le(&head, 112, 8)?);
        if desc_blocks & 0x8000_0000 == 0 {
            for i in 0..desc_blocks.min(MAX_DESC) {
                let Some(b) = c.read(r, desc_base + i) else { continue };
                if &b[32..36] == b"NXSB" && checksum_ok(&b) && best.as_ref().map_or(true, |x| le(&b, 16, 8) > le(x, 16, 8)) {
                    best = Some(b);
                }
            }
        }
        let sb = best?;
        c.xid = le(&sb, 16, 8)?;
        c.omap = le(&sb, 160, 8)?;
        let max = le(&sb, 180, 4)?.min(100) as usize;
        c.fs_oids = (0..max).filter_map(|i| le(&sb, 184 + 8 * i, 8)).filter(|&o| o != 0).collect();
        Some(c)
    }

    fn read(&self, r: &mut dyn BlockReader, n: u64) -> Option<Vec<u8>> {
        if n >= self.blocks {
            return None;
        }
        let mut b = vec![0u8; self.block as usize];
        read_bytes(r, self.offset.checked_add(n.checked_mul(self.block)?)?, &mut b);
        Some(b)
    }

    fn read_checked(&self, r: &mut dyn BlockReader, n: u64) -> Option<Vec<u8>> {
        self.read(r, n).filter(|b| checksum_ok(b))
    }

    /// Physical block of virtual object `oid` as of transaction `xid`, via the object map at block `omap`.
    pub fn resolve(&self, r: &mut dyn BlockReader, omap: u64, oid: u64, xid: u64) -> Option<u64> {
        let om = self.read_checked(r, omap)?;
        let mut node = self.read_checked(r, le(&om, 48, 8)?)?;
        for _ in 0..MAX_DEPTH {
            if le(&node, 32, 2)? & BTNODE_FIXED_KV == 0 {
                return None; // object maps always use fixed-size keys and values
            }
            let (level, entries) = node_entries(&node)?;
            // Keys are sorted by (oid, xid): take the last one not after (oid, xid).
            let mut hit = None;
            for (k, _, v, _) in entries {
                let key = (le(&node, k, 8)?, le(&node, k + 8, 8)?);
                if key > (oid, xid) {
                    break;
                }
                hit = Some((key.0, v));
            }
            let (found, val) = hit?;
            if level == 0 {
                let flags = le(&node, val, 4)?;
                return (found == oid && flags & OMAP_VAL_DELETED == 0).then_some(le(&node, val + 8, 8)?);
            }
            node = self.read_checked(r, le(&node, val, 8)?)?;
        }
        None
    }

    /// Every volume in the container whose superblock can be read.
    pub fn volumes(&self, r: &mut dyn BlockReader) -> Vec<VolumeInfo> {
        self.fs_oids
            .iter()
            .filter_map(|&oid| {
                let at = self.resolve(r, self.omap, oid, self.xid)?;
                let b = self.read_checked(r, at)?;
                if &b[32..36] != b"APSB" {
                    return None;
                }
                let name = b.get(704..960)?;
                let name = String::from_utf8_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(256)]).into_owned();
                Some(VolumeInfo {
                    name,
                    role: le(&b, 964, 2)?,
                    encrypted: le(&b, 264, 8)? & APFS_FS_UNENCRYPTED == 0,
                    omap: le(&b, 128, 8)?,
                    root_tree: le(&b, 136, 8)?,
                    incompat: le(&b, 56, 8)?,
                })
            })
            .collect()
    }
}

/// A volume's file-system tree, ready to walk.
struct FsVolume {
    name: String,
    omap: u64,
    /// physical block of the tree's root node
    root: u64,
    physical: bool,
    hashed: bool,
}

/// The readable (unencrypted, user-facing) volumes of one container, for Quick Scan and copy-out.
pub struct Fs {
    c: Container,
    vols: Vec<FsVolume>,
    disk: ntfs::Volume,
    ss: u64,
}

fn drec_name(key: &[u8], hashed: bool) -> Option<String> {
    // j_drec_hashed_key_t: name_len_and_hash (low 10 bits = length incl. NUL); j_drec_key_t: u16 length
    let (len, start) = if hashed { (le(key, 8, 4)? & 0x3FF, 12) } else { (le(key, 8, 2)?, 10) };
    let b = key.get(start..start + len as usize)?;
    String::from_utf8(b.strip_suffix(&[0]).unwrap_or(b).to_vec()).ok().filter(|n| !n.is_empty() && !n.contains('/'))
}

/// (size, modified ms, compressed) from a j_inode_val_t.
fn inode_info(val: &[u8]) -> Option<(u64, Option<i64>, bool)> {
    let ns = le(val, 24, 8)?;
    let compressed = le(val, 68, 4)? & UF_COMPRESSED != 0;
    // xf_blob_t: count, used bytes, then `count` x_field_t headers, then each value padded to 8 bytes
    let n = le(val, 92, 2).unwrap_or(0) as usize;
    let mut data = 96 + 4 * n;
    let mut size = 0;
    for i in 0..n {
        let (ty, len) = (*val.get(96 + 4 * i)?, le(val, 96 + 4 * i + 2, 2)? as usize);
        if ty == INO_EXT_TYPE_DSTREAM {
            size = le(val, data, 8)?;
        }
        data += (len + 7) & !7;
    }
    Some((size, (ns > 0).then(|| (ns / 1_000_000) as i64), compressed))
}

impl Fs {
    /// None = not APFS; Err = APFS, but no volume can be read (encrypted or damaged).
    pub fn open(r: &mut dyn BlockReader, offset: u64) -> Option<Result<Fs, String>> {
        let c = Container::open(r, offset)?;
        let all: Vec<VolumeInfo> = c.volumes(r).into_iter().filter(|v| user_facing(v.role)).collect();
        // With a separate Data volume (macOS 10.15+), the System volume only holds macOS itself.
        let has_data = all.iter().any(|v| v.role == 0x40);
        let wanted: Vec<&VolumeInfo> = all.iter().filter(|v| !(has_data && v.role == 1)).collect();
        let mut vols = vec![];
        for v in wanted.iter().filter(|v| !v.encrypted) {
            let Some(root) = c.resolve(r, v.omap, v.root_tree, c.xid) else { continue };
            let Some(node) = c.read_checked(r, root) else { continue };
            let info = node.len() - BTREE_INFO;
            vols.push(FsVolume {
                name: v.name.clone(),
                omap: v.omap,
                root,
                physical: le(&node, info, 4).unwrap_or(0) & BTREE_PHYSICAL != 0,
                hashed: v.incompat & INCOMPAT_HASHED != 0,
            });
        }
        if vols.is_empty() {
            return Some(Err(if wanted.iter().any(|v| v.encrypted) {
                t!(
                    "Volume APFS ini terenkripsi (FileVault). Tanpa password login macOS atau Recovery Key tidak ada file yang bisa dibaca, dan Deep Scan hanya akan menemukan data acak.",
                    "This APFS volume is encrypted (FileVault). Without the macOS login password or the Recovery Key no file can be read, and Deep Scan would only find random data."
                )
            } else {
                t!("Struktur APFS di partisi ini rusak. Coba Deep Scan.", "The APFS structure on this partition is damaged. Try Deep Scan.")
            }));
        }
        let ss = r.sector_size() as u64;
        if c.block % ss != 0 || offset % ss != 0 {
            return Some(Err(t!("Struktur APFS di partisi ini rusak. Coba Deep Scan.", "The APFS structure on this partition is damaged. Try Deep Scan.")));
        }
        let disk = ntfs::Volume::raw(ss, r.size() / ss);
        Some(Ok(Fs { c, vols, disk, ss }))
    }

    /// Calls `leaf(oid, type, key, value)` for every leaf record with (oid, type) in `lo..=hi`, skipping
    /// subtrees that cannot hold such keys. `on_node(pending)` runs per node read; returning false stops.
    fn walk(
        &self,
        r: &mut dyn BlockReader,
        v: &FsVolume,
        lo: (u64, u64),
        hi: (u64, u64),
        on_node: &mut dyn FnMut(usize) -> bool,
        leaf: &mut dyn FnMut(u64, u64, &[u8], &[u8]),
    ) -> bool {
        let mut stack = vec![(v.root, 0usize)];
        let mut budget = self.c.blocks; // a corrupt tree cannot make us read more nodes than exist
        while let Some((block, depth)) = stack.pop() {
            if !on_node(stack.len()) {
                return false;
            }
            budget = budget.saturating_sub(1);
            if budget == 0 {
                break;
            }
            let Some(node) = self.c.read_checked(r, block) else { continue };
            let Some((level, entries)) = node_entries(&node) else { continue };
            let kt = |e: &(usize, usize, usize, usize)| le(&node, e.0, 8).map(|x| (x & OID_MASK, x >> 60));
            if level == 0 {
                for e in &entries {
                    if let Some(k) = kt(e).filter(|k| (lo..=hi).contains(k)) {
                        leaf(k.0, k.1, &node[e.0..e.0 + e.1], &node[e.2..e.2 + e.3]);
                    }
                }
            } else if depth < MAX_DEPTH {
                for (i, e) in entries.iter().enumerate() {
                    let Some(k) = kt(e) else { continue };
                    if k > hi {
                        break;
                    }
                    // child i holds keys from its own key up to the next child's key
                    if entries.get(i + 1).and_then(kt).is_some_and(|next| next < lo) {
                        continue;
                    }
                    let child = le(&node, e.2, 8).and_then(|o| if v.physical { Some(o) } else { self.c.resolve(r, v.omap, o, self.c.xid) });
                    if let Some(c) = child {
                        stack.push((c, depth + 1));
                    }
                }
            }
        }
        true
    }

    /// Quick Scan: every file in every readable volume, folder paths starting with the volume name.
    /// Finding deleted APFS files is not done yet, so every file is live.
    pub fn scan(&self, r: &mut dyn BlockReader, ctl: &Control, mut on_progress: impl FnMut(&Progress)) -> ScanOutcome {
        let mut p = Progress::default();
        let mut out = vec![];
        let mut cancelled = false;
        for (vi, v) in self.vols.iter().enumerate() {
            let mut dirs: HashMap<u64, (u64, String)> = HashMap::new();
            let mut files: Vec<(u64, String, u64)> = vec![];
            let mut inodes: HashMap<u64, (u64, Option<i64>)> = HashMap::new();
            let bs = self.c.block;
            let mut on_node = |pending: usize| {
                p.done_bytes += bs;
                p.total_bytes = p.done_bytes + pending as u64 * bs;
                if p.done_bytes % (256 * bs) == 0 {
                    on_progress(&p);
                }
                ctl.proceed()
            };
            let mut leaf = |oid: u64, ty: u64, key: &[u8], val: &[u8]| match ty {
                J_DIR_REC => {
                    let (Some(name), Some(id), Some(flags)) = (drec_name(key, v.hashed), le(val, 0, 8), le(val, 16, 2)) else { return };
                    match flags & 0xF {
                        DT_DIR => {
                            dirs.insert(id, (oid, name));
                        }
                        DT_REG if id < 1 << ID_BITS => files.push((oid, name, id)),
                        _ => {}
                    }
                }
                J_INODE => {
                    if let Some((size, modified, _)) = inode_info(val) {
                        inodes.insert(oid, (size, modified));
                    }
                }
                _ => {}
            };
            if !self.walk(r, v, (0, 0), (OID_MASK, 15), &mut on_node, &mut leaf) {
                cancelled = true;
            }
            for (parent, name, id) in files {
                let (size, modified) = inodes.get(&id).copied().unwrap_or((0, None));
                let dir = path(&dirs, parent);
                let dir = if dir.is_empty() { v.name.clone() } else { format!("{}/{dir}", v.name) };
                out.push(FoundFile { id: (vi as u64) << ID_BITS | id, name, dir, size, modified, deleted: false, chance: "good" });
            }
            if cancelled {
                break;
            }
        }
        p.found = out.len();
        on_progress(&p);
        ScanOutcome { files: out, bad_sectors: 0, cancelled }
    }

    /// The file with id `id` (from `scan`) as a Record on the raw disk.
    pub fn record(&self, r: &mut dyn BlockReader, id: u64) -> Option<Record> {
        let v = self.vols.get((id >> ID_BITS) as usize)?;
        let ino = id & ((1 << ID_BITS) - 1);
        let mut go = |_: usize| true;
        let mut inode = None;
        self.walk(r, v, (ino, J_INODE), (ino, J_INODE), &mut go, &mut |_, _, _, val| inode = inode_info(val).zip(le(val, 8, 8)));
        let ((size, modified, compressed), stream) = inode?;
        let mut ext: Vec<(u64, u64, u64)> = vec![];
        self.walk(r, v, (stream, J_FILE_EXTENT), (stream, J_FILE_EXTENT), &mut go, &mut |_, _, key, val| {
            if let (Some(logical), Some(len), Some(phys)) = (le(key, 8, 8), le(val, 0, 8), le(val, 8, 8)) {
                ext.push((logical, len & ((1 << 56) - 1), phys));
            }
        });
        ext.sort();
        let data = if compressed {
            Data::Unsupported(crate::i18n::ts(
                "File ini dikompres oleh macOS (APFS compression); belum didukung.",
                "This file is compressed by macOS (APFS compression); not supported yet.",
            ))
        } else if size == 0 {
            Data::Resident(vec![])
        } else {
            let mut runs = vec![];
            let mut pos = 0;
            for (logical, len, phys) in ext.into_iter().filter(|e| e.1 > 0) {
                if logical < pos {
                    continue; // overlapping extent: corrupt, keep the first
                }
                if logical > pos {
                    runs.push(Run { lcn: None, len: (logical - pos).div_ceil(self.ss) });
                }
                let lcn = (phys != 0).then(|| (self.c.offset + phys * self.c.block) / self.ss);
                runs.push(Run { lcn, len: len.div_ceil(self.ss) });
                pos = logical + len;
            }
            Data::Runs { runs, size, alloc: pos }
        };
        Some(Record { in_use: true, is_dir: false, name: None, parent: 0, modified, data })
    }

    pub fn into_disk(self) -> ntfs::Volume {
        self.disk
    }

    pub fn recover(&self, r: &mut dyn BlockReader, wanted: &[Wanted], dest: &Path, ctl: &Control, on_progress: impl FnMut(&Progress)) -> RecoverOutcome {
        let items = wanted.iter().map(|w| (w.path.clone(), self.record(r, w.id))).collect();
        ntfs::write_out(r, &self.disk, items, dest, ctl, on_progress)
    }
}

/// "a/b" below the volume root; "?" where a parent folder is unknown.
fn path(dirs: &HashMap<u64, (u64, String)>, mut id: u64) -> String {
    let mut parts = vec![];
    while id != ROOT_DIR {
        match dirs.get(&id).filter(|_| parts.len() < 256) {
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

/// Builder for a tiny APFS container in memory (also used by partition::apple tests).
#[cfg(test)]
pub mod fixture {
    use super::fletcher64;

    pub const BS: usize = 4096;

    fn put(d: &mut [u8], at: usize, v: u64, n: usize) {
        d[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]);
    }
    fn seal(d: &mut [u8], block: usize, oid: u64, xid: u64, ty: u64) {
        let b = &mut d[block * BS..(block + 1) * BS];
        put(b, 8, oid, 8);
        put(b, 16, xid, 8);
        put(b, 24, ty, 4);
        let c = fletcher64(&b[8..]);
        put(b, 0, c, 8);
    }
    fn nxsb(d: &mut [u8], block: usize, xid: u64, omap: u64, fs: &[u64]) {
        let b = &mut d[block * BS..(block + 1) * BS];
        b[32..36].copy_from_slice(b"NXSB");
        put(b, 36, BS as u64, 4);
        put(b, 40, 64, 8);
        put(b, 104, 2, 4); // checkpoint descriptor area: blocks 1..3
        put(b, 112, 1, 8);
        put(b, 160, omap, 8);
        put(b, 180, 100, 4);
        for (i, o) in fs.iter().enumerate() {
            put(b, 184 + 8 * i, *o, 8);
        }
        seal(d, block, 1, xid, 1);
    }

    /// 64 blocks: superblock in block 0 (xid 3, stale omap) and block 1 (xid 5); omap at 10,
    /// its tree at 11; one APSB per (name, role, encrypted) from block 20 on.
    pub fn container(vols: &[(&str, u64, bool)]) -> Vec<u8> {
        let mut d = vec![0u8; 64 * BS];
        let oids: Vec<u64> = (0..vols.len() as u64).map(|i| 1026 + i).collect();
        nxsb(&mut d, 0, 3, 99, &oids);
        nxsb(&mut d, 1, 5, 10, &oids);
        put(&mut d, 10 * BS + 48, 11, 8);
        seal(&mut d, 10, 10, 5, 0x0B);
        {
            let b = &mut d[11 * BS..12 * BS];
            put(b, 32, 1 | 2 | 4, 2); // root, leaf, fixed kv
            put(b, 36, vols.len() as u64, 4);
            put(b, 40, 0, 2);
            put(b, 42, 64, 2); // toc length
            let keys = 56 + 64;
            for i in 0..vols.len() {
                put(b, 56 + 4 * i, (16 * i) as u64, 2);
                put(b, 56 + 4 * i + 2, (16 * (i + 1)) as u64, 2);
                put(b, keys + 16 * i, oids[i], 8);
                put(b, keys + 16 * i + 8, 4, 8);
                let v = BS - 40 - 16 * (i + 1);
                put(b, v + 4, BS as u64, 4);
                put(b, v + 8, 20 + i as u64, 8);
            }
        }
        seal(&mut d, 11, 11, 5, 0x02);
        for (i, (name, role, enc)) in vols.iter().enumerate() {
            let blk = 20 + i;
            let b = &mut d[blk * BS..(blk + 1) * BS];
            b[32..36].copy_from_slice(b"APSB");
            put(b, 264, if *enc { 0 } else { 1 }, 8);
            b[704..704 + name.len()].copy_from_slice(name.as_bytes());
            put(b, 964, *role, 2);
            seal(&mut d, blk, oids[i], 4, 0x0D);
        }
        d
    }

    fn jkey(oid: u64, ty: u64) -> Vec<u8> {
        (ty << 60 | oid).to_le_bytes().to_vec()
    }
    fn drec(parent: u64, name: &str) -> Vec<u8> {
        let mut k = jkey(parent, 9);
        k.extend((name.len() as u32 + 1).to_le_bytes());
        k.extend(name.as_bytes());
        k.push(0);
        k
    }
    fn drec_val(id: u64, dir: bool) -> Vec<u8> {
        let mut v = vec![0u8; 18];
        put(&mut v, 0, id, 8);
        put(&mut v, 16, if dir { 4 } else { 8 }, 2);
        v
    }
    fn inode(id: u64, size: Option<u64>) -> Vec<u8> {
        let mut v = vec![0u8; 92];
        put(&mut v, 8, id, 8);
        put(&mut v, 24, 1_700_000_000_000_000_000, 8);
        if let Some(size) = size {
            v.extend([1, 0, 40, 0, 8, 0, 40, 0]); // one x_field: DSTREAM, 40 bytes
            v.extend(size.to_le_bytes());
            v.extend([0u8; 32]);
        }
        v
    }
    fn extent(id: u64, logical: u64, len: u64, phys: u64) -> (Vec<u8>, Vec<u8>) {
        let mut k = jkey(id, 8);
        k.extend(logical.to_le_bytes());
        let mut v = vec![0u8; 24];
        put(&mut v, 0, len, 8);
        put(&mut v, 8, phys, 8);
        (k, v)
    }
    /// A variable-size key/value B-tree node.
    fn node(d: &mut [u8], block: usize, oid: u64, level: u64, root: bool, entries: &[(Vec<u8>, Vec<u8>)]) {
        let b = &mut d[block * BS..(block + 1) * BS];
        put(b, 32, if root { 1 } else { 0 } | if level == 0 { 2 } else { 0 }, 2);
        put(b, 34, level, 2);
        put(b, 36, entries.len() as u64, 4);
        put(b, 42, 8 * entries.len() as u64, 2);
        let keys = 56 + 8 * entries.len();
        let vals_end = BS - if root { 40 } else { 0 };
        let (mut ko, mut vo) = (0, 0);
        for (i, (k, v)) in entries.iter().enumerate() {
            vo += v.len();
            put(b, 56 + 8 * i, ko as u64, 2);
            put(b, 58 + 8 * i, k.len() as u64, 2);
            put(b, 60 + 8 * i, vo as u64, 2);
            put(b, 62 + 8 * i, v.len() as u64, 2);
            b[keys + ko..keys + ko + k.len()].copy_from_slice(k);
            b[vals_end - vo..vals_end - vo + v.len()].copy_from_slice(v);
            ko += k.len();
        }
        seal(d, block, oid, 4, 2);
    }

    /// One "Data" volume: /a.txt (5000 bytes at blocks 40-41), /Docs/b.bin (3 bytes at block 42).
    /// The FS tree is a root index (block 30) over two leaves (31, 32), all virtual via the volume omap.
    pub fn with_files() -> Vec<u8> {
        let mut d = container(&[("Data", 0x40, false)]);
        {
            let b = &mut d[20 * BS..21 * BS];
            put(b, 56, 0x8, 8); // hashed directory keys
            put(b, 128, 12, 8);
            put(b, 136, 1030, 8);
        }
        seal(&mut d, 20, 1026, 4, 0x0D);
        put(&mut d, 12 * BS + 48, 13, 8);
        seal(&mut d, 12, 12, 5, 0x0B);
        {
            let b = &mut d[13 * BS..14 * BS];
            put(b, 32, 1 | 2 | 4, 2);
            put(b, 36, 3, 4);
            put(b, 42, 12, 2);
            for (i, (oid, block)) in [(1030u64, 30u64), (1031, 31), (1032, 32)].iter().enumerate() {
                put(b, 56 + 4 * i, 16 * i as u64, 2);
                put(b, 58 + 4 * i, 16 * (i as u64 + 1), 2);
                put(b, 68 + 16 * i, *oid, 8);
                put(b, 68 + 16 * i + 8, 4, 8);
                put(b, BS - 40 - 16 * (i + 1) + 8, *block, 8);
            }
        }
        seal(&mut d, 13, 13, 5, 0x02);
        let leaf_a = vec![(drec(2, "Docs"), drec_val(16, true)), (drec(2, "a.txt"), drec_val(17, false)), (jkey(16, 3), inode(16, None))];
        let (e17, e18) = (extent(17, 0, 2 * BS as u64, 40), extent(18, 0, BS as u64, 42));
        let leaf_b = vec![(drec(16, "b.bin"), drec_val(18, false)), (jkey(17, 3), inode(17, Some(5000))), e17, (jkey(18, 3), inode(18, Some(3))), e18];
        let root = vec![(leaf_a[0].0.clone(), 1031u64.to_le_bytes().to_vec()), (leaf_b[0].0.clone(), 1032u64.to_le_bytes().to_vec())];
        node(&mut d, 31, 1031, 0, false, &leaf_a);
        node(&mut d, 32, 1032, 0, false, &leaf_b);
        node(&mut d, 30, 1030, 1, true, &root);
        d[40 * BS..40 * BS + 5000].fill(b'a');
        d[42 * BS..42 * BS + 3].fill(b'b');
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::reader::MemReader;

    fn reader(d: Vec<u8>) -> MemReader {
        let mut r = MemReader::new(d.len());
        r.data = d;
        r
    }

    #[test]
    fn lists_volumes_from_newest_checkpoint() {
        let mut r = reader(fixture::container(&[("Macintosh HD", 1, false), ("Macintosh HD - Data", 0x40, true)]));
        let c = Container::open(&mut r, 0).unwrap();
        assert_eq!(c.xid, 5); // block 1 beats block 0, whose omap (99) does not exist
        let v = c.volumes(&mut r);
        let v: Vec<_> = v.iter().map(|v| (v.name.as_str(), v.role, v.encrypted)).collect();
        assert_eq!(v, [("Macintosh HD", 1, false), ("Macintosh HD - Data", 0x40, true)]);
    }

    #[test]
    fn corrupt_blocks_are_ignored() {
        let mut d = fixture::container(&[("Data", 0x40, false)]);
        d[fixture::BS + 200] ^= 1; // newest superblock damaged → falls back to block 0 (stale omap)
        let mut r = reader(d);
        let c = Container::open(&mut r, 0).unwrap();
        assert_eq!((c.xid, c.volumes(&mut r).len()), (3, 0));
        let mut d = fixture::container(&[("Data", 0x40, false)]);
        d[20 * fixture::BS + 800] ^= 1; // volume superblock damaged
        let mut r = reader(d);
        assert!(Container::open(&mut r, 0).unwrap().volumes(&mut r).is_empty());
    }

    #[test]
    fn lists_files_and_reads_their_extents() {
        let mut r = reader(fixture::with_files());
        let fs = Fs::open(&mut r, 0).unwrap().unwrap();
        let mut f: Vec<_> = fs.scan(&mut r, &Control::default(), |_| {}).files.into_iter().map(|f| (f.dir, f.name, f.size, f.modified, f.id)).collect();
        f.sort();
        assert_eq!(f, [
            ("Data".into(), "a.txt".into(), 5000, Some(1_700_000_000_000), 17),
            ("Data/Docs".into(), "b.bin".into(), 3, Some(1_700_000_000_000), 18),
        ]);
        let disk = ntfs::Volume::raw(512, r.data.len() as u64 / 512);
        let rec = fs.record(&mut r, 17).unwrap();
        assert_eq!(ntfs::head(&mut r, &disk, &rec, 1 << 20).unwrap(), vec![b'a'; 5000]);
        let rec = fs.record(&mut r, 18).unwrap();
        assert_eq!(ntfs::head(&mut r, &disk, &rec, 1 << 20).unwrap(), b"bbb");
        assert!(fs.record(&mut r, 99).is_none());
    }

    #[test]
    fn encrypted_volume_is_refused_honestly() {
        let mut r = reader(fixture::container(&[("Data", 0x40, true)]));
        let err = Fs::open(&mut r, 0).unwrap().err().unwrap();
        assert!(err.contains("terenkripsi"), "{err}");
    }

    #[test]
    fn not_apfs() {
        let mut r = MemReader::new(1 << 20);
        assert!(Container::open(&mut r, 0).is_none());
    }
}
