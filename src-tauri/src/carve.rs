//! Deep Scan: find files by their content signatures, ignoring the filesystem (PhotoRec-style).
//! Each file's length comes from its own structure (JPEG segments, PNG chunks, MP4 boxes, …), so
//! this assumes the file is stored in one piece — true for most files on a not-too-fragmented disk.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::disk::reader::{read_resilient, BlockReader};
use crate::job::Control;
use crate::ntfs::{self, Allocation, Data, Record, RecoverOutcome, Run, Volume};
use crate::partition::scanner::{read_table, Progress};

const CHUNK: u64 = 1 << 20;
const WINDOW: usize = 1 << 20;
const MB: u64 = 1 << 20;

/// Forward reader over the disk with a 1 MiB cache, for walking file structures.
struct Cursor<'a> {
    r: &'a mut dyn BlockReader,
    start: u64,
    buf: Vec<u8>,
    end: u64,
    bad: BTreeSet<u64>,
}

impl<'a> Cursor<'a> {
    fn new(r: &'a mut dyn BlockReader) -> Self {
        let ss = r.sector_size() as u64;
        let end = r.size() / ss * ss;
        Cursor { r, start: 0, buf: vec![], end, bad: BTreeSet::new() }
    }

    /// Bytes from `pos` to the end of the cached window: at least `need` unless the disk ends first.
    fn get(&mut self, pos: u64, need: usize) -> &[u8] {
        if pos >= self.end {
            return &[];
        }
        if pos < self.start || pos + need as u64 > self.start + self.buf.len() as u64 {
            let ss = self.r.sector_size() as u64;
            // A jump to a new candidate reads 64 KiB (most false starts fail within it); reading
            // on doubles the window up to 1 MiB, so over-reading stays below what was needed.
            let onward = pos >= self.start && pos <= self.start + self.buf.len() as u64;
            let size = if onward { (self.buf.len() * 2).clamp(WINDOW / 16, WINDOW) } else { WINDOW / 16 };
            self.start = pos / ss * ss;
            let e = ((pos + need.max(size) as u64).div_ceil(ss) * ss).min(self.end);
            self.buf.resize((e - self.start) as usize, 0);
            self.bad.extend(read_resilient(self.r, self.start, &mut self.buf, 1));
        }
        &self.buf[(pos - self.start) as usize..]
    }

    fn be(&mut self, pos: u64, n: usize) -> Option<u64> {
        let b = self.get(pos, n);
        (b.len() >= n).then(|| b[..n].iter().fold(0, |a, &x| a << 8 | x as u64))
    }

    fn le(&mut self, pos: u64, n: usize) -> Option<u64> {
        let b = self.get(pos, n);
        (b.len() >= n).then(|| b[..n].iter().rev().fold(0, |a, &x| a << 8 | x as u64))
    }

    fn tag(&mut self, pos: u64) -> Option<[u8; 4]> {
        self.get(pos, 4).get(..4).map(|t| t.try_into().unwrap())
    }

    /// First `pat` starting in [from, to). Gives up at a sector boundary that holds another
    /// file's header or only zeros: the file being measured was cut off there (fragmented or
    /// overwritten), and reading on to the size limit would only waste time.
    /// `stops`: which headers end the file being measured (a PDF may embed whole JPEGs, a ZIP anything).
    fn find(&mut self, from: u64, to: u64, pat: &[u8], stops: fn(&[u8]) -> bool) -> Option<u64> {
        let ss = self.r.sector_size() as u64;
        let mut p = from;
        while p < to {
            let w = self.get(p, pat.len());
            let w = &w[..w.len().min((to - p) as usize + pat.len() - 1)];
            if w.len() < pat.len() {
                return None;
            }
            let hit = w.iter().enumerate().filter(|(_, b)| **b == pat[0]).map(|(i, _)| i).find(|&i| w[i..].starts_with(pat));
            // sector starts strictly after `from` and before the hit (or the end of this window)
            let limit = hit.unwrap_or(w.len());
            let first = (p / ss + 1) * ss;
            let mut s = first;
            while s < p + limit as u64 {
                let sec = &w[(s - p) as usize..];
                if sec.len() >= ss as usize && (stops(&sec[..16]) || sec[..ss as usize].iter().all(|b| *b == 0)) {
                    return None;
                }
                s += ss;
            }
            if let Some(i) = hit {
                return Some(p + i as u64);
            }
            p += (w.len() - pat.len() + 1) as u64;
        }
        None
    }

    fn limit(&self, off: u64, max: u64) -> u64 {
        off.saturating_add(max).min(self.end)
    }
}

fn jpeg(c: &mut Cursor, off: u64) -> Option<u64> {
    let to = c.limit(off, 100 * MB);
    let mut p = off + 2;
    while p < to {
        let h = c.be(p, 2)?;
        if h >> 8 != 0xFF {
            return None;
        }
        match (h & 0xFF) as u8 {
            0xFF => p += 1,
            0xD9 => return Some(p + 2 - off),
            0x01 | 0xD0..=0xD8 => p += 2,
            // SOFn, DHT, DAC, DQT, DRI, SOS, APPn, COM…; anything else is not JPEG (data was cut off here)
            m @ (0xC0..=0xCF | 0xDA..=0xDF | 0xE0..=0xEF | 0xFE) => {
                let len = c.be(p + 2, 2).filter(|l| *l >= 2)?;
                p += 2 + len;
                if m == 0xDA {
                    // entropy-coded data runs until a marker other than FF00 stuffing or a restart
                    loop {
                        let at = c.find(p, to, &[0xFF], is_header)?;
                        let n = c.be(at + 1, 1)?;
                        if n == 0 || (0xD0..=0xD7).contains(&n) {
                            p = at + 2;
                        } else {
                            p = at;
                            break;
                        }
                    }
                }
            }
            _ => return None,
        }
    }
    None
}

fn png(c: &mut Cursor, off: u64) -> Option<u64> {
    let to = c.limit(off, 256 * MB);
    let mut p = off + 8;
    while p < to {
        let len = c.be(p, 4)?;
        let ty = c.tag(p + 4).filter(|t| t.iter().all(u8::is_ascii_alphabetic))?;
        p += 12 + len;
        if &ty == b"IEND" {
            return Some(p - off);
        }
    }
    None
}

fn pdf(c: &mut Cursor, off: u64) -> Option<u64> {
    let to = c.limit(off, 256 * MB);
    let mut p = off + 5;
    loop {
        let mut q = c.find(p, to, b"%%EOF", |h| is_header(h) && !h.starts_with(&[0xFF, 0xD8, 0xFF]))? + 5;
        let tail = c.get(q, 16);
        let eol = tail.iter().take(2).take_while(|b| matches!(b, b'\r' | b'\n')).count();
        let next = &tail[eol..tail.len().min(16)];
        // An incremental update appends more objects after the first %%EOF.
        let more = next.first().is_some_and(u8::is_ascii_digit) || next.starts_with(b"xref") || (next.starts_with(b"%") && !next.starts_with(b"%PDF"));
        q += eol as u64;
        if !more {
            return Some(q - off);
        }
        p = q;
    }
}

fn zip(c: &mut Cursor, off: u64) -> Option<(u64, &'static str)> {
    let to = c.limit(off, 2048 * MB);
    // Walk the local entries: each states its own size, so a cut-off archive fails within one entry
    // instead of searching up to the size limit. Entries with a trailing data descriptor (flag bit 3)
    // do not state it, so for those fall back to searching for the end record.
    let mut p = off;
    while c.tag(p)? == *b"PK\x03\x04" {
        if c.le(p + 6, 2)? & 8 != 0 {
            break;
        }
        p += 30 + c.le(p + 18, 4)? + c.le(p + 26, 2)? + c.le(p + 28, 2)?;
        if p >= to {
            return None;
        }
    }
    // stopped at the central directory, or at a descriptor entry; anything else = cut off
    if !matches!(&c.tag(p)?, b"PK\x01\x02" | b"PK\x03\x04") {
        return None;
    }
    loop {
        // members may be stored JPEG/PNG, or nested ZIPs, so only other kinds of header end the search
        let at = c.find(p, to, b"PK\x05\x06", |h| is_header(h) && !h.starts_with(b"PK") && !h.starts_with(&[0xFF, 0xD8, 0xFF]) && !h.starts_with(b"\x89PNG"))?;
        let (cd_size, cd_off, comment) = (c.le(at + 12, 4)?, c.le(at + 16, 4)?, c.le(at + 20, 2)?);
        // the end record of *this* archive points back at a central directory ending right before it
        if cd_off + cd_size == at - off {
            let dir = c.get(off + cd_off, (cd_size as usize).min(WINDOW));
            let dir = &dir[..dir.len().min(cd_size as usize)];
            let has = |s: &[u8]| dir.windows(s.len()).any(|w| w == s);
            let ext = if has(b"word/") { "docx" } else if has(b"xl/") { "xlsx" } else if has(b"ppt/") { "pptx" } else { "zip" };
            return Some((at + 22 + comment - off, ext));
        }
        p = at + 4;
    }
}

fn mp4(c: &mut Cursor, off: u64) -> Option<(u64, &'static str)> {
    let to = c.limit(off, 64 << 30);
    let ext = if c.tag(off + 8)? == *b"qt  " { "mov" } else { "mp4" };
    let (mut p, mut moov, mut mdat) = (off, false, false);
    while p < to {
        let (Some(mut size), Some(ty)) = (c.be(p, 4), c.tag(p + 4)) else { break };
        if !ty.iter().all(|b| b.is_ascii_alphanumeric() || *b == b' ') {
            break;
        }
        if size == 1 {
            size = c.be(p + 8, 8)?;
        }
        if size < 8 || p.saturating_add(size) > to {
            break; // slack after the file, not a real box
        }
        moov |= &ty == b"moov";
        mdat |= &ty == b"mdat";
        p = p.checked_add(size)?;
    }
    (moov && mdat).then(|| (p - off, ext))
}

fn riff(c: &mut Cursor, off: u64) -> Option<(u64, &'static str)> {
    let ext = match &c.tag(off + 8)? {
        b"WAVE" => "wav",
        b"AVI " => "avi",
        b"WEBP" => "webp",
        _ => return None,
    };
    let len = c.le(off + 4, 4)? + 8;
    let len = len + (len & 1);
    (off + len <= c.end).then_some((len, ext))
}

/// Cheap check that a sector starts like a file `measure` knows.
fn is_header(h: &[u8]) -> bool {
    h.starts_with(&[0xFF, 0xD8, 0xFF])
        || h.starts_with(b"\x89PNG\r\n\x1a\n")
        || h.starts_with(b"%PDF-")
        || h.starts_with(b"PK\x03\x04")
        || &h[4..8] == b"ftyp"
        || h.starts_with(b"RIFF")
}

/// Length and extension of a file starting at `off` whose first bytes are `h`.
fn measure(c: &mut Cursor, off: u64, h: &[u8; 16]) -> Option<(u64, &'static str)> {
    if h.starts_with(&[0xFF, 0xD8, 0xFF]) {
        jpeg(c, off).map(|l| (l, "jpg"))
    } else if h.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(c, off).map(|l| (l, "png"))
    } else if h.starts_with(b"%PDF-") {
        pdf(c, off).map(|l| (l, "pdf"))
    } else if h.starts_with(b"PK\x03\x04") {
        zip(c, off)
    } else if &h[4..8] == b"ftyp" && (16..=512).contains(&u32::from_be_bytes(h[..4].try_into().unwrap())) {
        mp4(c, off)
    } else if h.starts_with(b"RIFF") {
        riff(c, off)
    } else {
        None
    }
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Carved {
    pub offset: u64,
    pub size: u64,
    pub ext: &'static str,
    /// lies in clusters a live file uses on a readable NTFS volume, i.e. the file was not deleted
    pub exists: bool,
    /// fingerprint of the first 4 KiB: same ext + size + hash = the same file found twice.
    /// 53 bits so it survives a JS number.
    pub hash: u64,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub files: Vec<Carved>,
    pub bad_sectors: u64,
    pub cancelled: bool,
}

/// `ranges`: (offset, length) in bytes; empty = whole disk.
/// $Bitmaps of the readable NTFS volumes among the partition table entries and the scanned ranges.
fn allocations(r: &mut dyn BlockReader, ranges: &[(u64, u64)]) -> Vec<Allocation> {
    let mut vols: Vec<(u64, u64)> = read_table(r).entries.iter().map(|e| (e.offset_bytes, e.size_bytes)).chain(ranges.iter().copied()).collect();
    vols.sort();
    vols.dedup_by_key(|v| v.0);
    vols.into_iter().filter_map(|(o, s)| Volume::open(r, o, s).ok()?.allocation(r)).collect()
}

/// `found` in progress counts only deleted files (not `exists`).
/// `types`: extensions to keep (empty = all). Other types are still measured and skipped, so
/// their insides (a JPEG in a PDF or DOCX) never turn up as separate files.
pub fn scan(r: &mut dyn BlockReader, types: &[String], ranges: &[(u64, u64)], ctl: &Control, mut on_progress: impl FnMut(&Progress)) -> Outcome {
    let ss = r.sector_size() as u64;
    let allocs = allocations(r, ranges);
    let mut c = Cursor::new(r);
    // The sweep's own buffer, so measuring a candidate (which moves the cursor) never forces a re-read.
    let mut chunk = vec![0u8; CHUNK as usize];
    let whole = [(0, c.end)];
    let ranges: Vec<(u64, u64)> = (if ranges.is_empty() { &whole[..] } else { ranges })
        .iter()
        .map(|&(o, l)| (o / ss * ss, o.saturating_add(l).min(c.end).div_ceil(ss) * ss))
        .filter(|(s, e)| e > s)
        .collect();
    let mut p = Progress { total_bytes: ranges.iter().map(|(s, e)| e - s).sum(), ..Default::default() };
    let mut files = vec![];
    let mut cancelled = false;
    let mut next_free = 0u64; // sectors before this belong to a file already found
    'ranges: for (start, end) in ranges {
        let mut off = start;
        while off < end {
            if !ctl.proceed() {
                cancelled = true;
                break 'ranges;
            }
            let n = (end - off).min(CHUNK);
            let mut pos = off.max(next_free.div_ceil(ss) * ss);
            if pos < off + n {
                c.bad.extend(read_resilient(c.r, off, &mut chunk[..n as usize], 1));
            }
            while pos < off + n {
                let i = (pos - off) as usize;
                let h: [u8; 16] = chunk[i..i + 16].try_into().unwrap();
                if let Some((size, ext)) = measure(&mut c, pos, &h) {
                    if types.is_empty() || types.iter().any(|t| t == ext) {
                        let exists = allocs.iter().find_map(|a| a.in_use(pos)).unwrap_or(false);
                        p.found += !exists as usize;
                        let k = size.min(4096) as usize;
                        let mut h = DefaultHasher::new();
                        if i + k <= n as usize {
                            chunk[i..i + k].hash(&mut h);
                        } else {
                            let b = c.get(pos, k);
                            b[..b.len().min(k)].hash(&mut h);
                        }
                        files.push(Carved { offset: pos, size, ext, exists, hash: h.finish() >> 11 });
                    }
                    next_free = pos + size;
                    pos = next_free.div_ceil(ss) * ss;
                } else {
                    pos += ss;
                }
            }
            // a found file may run past this chunk: skip reading it again
            let next = (off + n).max(pos.min(end));
            p.done_bytes += next - off;
            off = next;
            p.bad_sectors = c.bad.len() as u64;
            on_progress(&p);
        }
    }
    Outcome { files, bad_sectors: c.bad.len() as u64, cancelled }
}

#[derive(Deserialize)]
pub struct Piece {
    pub offset: u64,
    pub size: u64,
    /// relative output path; sanitised before use
    pub path: String,
}

/// A carved byte range as a one-run file on a volume whose "clusters" are sectors (`Volume::raw`).
pub fn record(offset: u64, size: u64, ss: u64) -> Option<Record> {
    (offset % ss == 0 && size > 0).then(|| Record {
        in_use: false,
        is_dir: false,
        name: None,
        parent: 0,
        modified: None,
        data: Data::Runs { runs: vec![Run { lcn: Some(offset / ss), len: size.div_ceil(ss) }], size, alloc: size.div_ceil(ss) * ss },
    })
}

/// Copy found byte ranges into `dest`. The disk is only read.
pub fn recover(r: &mut dyn BlockReader, pieces: &[Piece], dest: &Path, ctl: &Control, on_progress: impl FnMut(&Progress)) -> RecoverOutcome {
    let ss = r.sector_size() as u64;
    let vol = Volume::raw(ss, r.size() / ss);
    let items = pieces.iter().map(|p| (p.path.clone(), record(p.offset, p.size, ss))).collect();
    ntfs::write_out(r, &vol, items, dest, ctl, on_progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::reader::MemReader;
    use std::fs;

    fn jpg() -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        v.extend(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        v.extend([0xFF, 0xDB, 0x00, 0x04, 0x01, 0x02]);
        v.extend([0xFF, 0xDA, 0x00, 0x04, 0x00, 0x00]);
        v.extend([0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56].repeat(200)); // stuffing + restarts
        v.extend([0xFF, 0xD9]);
        v
    }

    fn png() -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        for (ty, len) in [(b"IHDR", 13u32), (b"IDAT", 3000), (b"IEND", 0)] {
            v.extend(len.to_be_bytes());
            v.extend(ty);
            v.extend(vec![0x7A; len as usize]);
            v.extend([0; 4]);
        }
        v
    }

    /// One-entry DOCX-like archive; `flags` 8 = sizes in a trailing data descriptor (sizes left 0).
    fn docx_with(flags: u16) -> Vec<u8> {
        let name = b"word/document.xml";
        let data = vec![0x11; 700];
        let size = if flags & 8 != 0 { 0 } else { data.len() as u32 };
        let mut v = b"PK\x03\x04".to_vec();
        v.extend([20, 0]);
        v.extend(flags.to_le_bytes());
        v.extend([0; 10]); // method, time, date, crc
        v.extend(size.to_le_bytes());
        v.extend(size.to_le_bytes());
        v.extend((name.len() as u16).to_le_bytes());
        v.extend([0, 0]);
        v.extend(name);
        v.extend(&data);
        let cd_off = v.len() as u32;
        let mut cd = b"PK\x01\x02".to_vec();
        cd.extend([0; 42]);
        cd.extend(name);
        v.extend(&cd);
        v.extend(b"PK\x05\x06");
        v.extend([0; 8]);
        v.extend((cd.len() as u32).to_le_bytes());
        v.extend(cd_off.to_le_bytes());
        v.extend(3u16.to_le_bytes());
        v.extend(b"hey");
        v
    }

    fn docx() -> Vec<u8> {
        docx_with(0)
    }

    fn mp4() -> Vec<u8> {
        let mut v = vec![];
        for (ty, len) in [(b"ftyp", 24u32), (b"moov", 600), (b"mdat", 5000)] {
            v.extend(len.to_be_bytes());
            v.extend(ty);
            v.extend(if ty == b"ftyp" { b"isom\0\0\0\0isomiso2".to_vec() } else { vec![0x5C; len as usize - 8] });
        }
        v
    }

    fn pdf() -> Vec<u8> {
        b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n%%EOF\n2 0 obj\n<<>>\nendobj\nxref\n%%EOF\n".to_vec()
    }

    fn wav() -> Vec<u8> {
        let mut v = b"RIFF".to_vec();
        v.extend(1001u32.to_le_bytes());
        v.extend(b"WAVE");
        v.extend(vec![0x33; 997]);
        v.push(0); // pad byte
        v
    }

    fn disk(files: &[(usize, Vec<u8>)]) -> MemReader {
        let mut r = MemReader::new(4 << 20);
        for (i, b) in r.data.iter_mut().enumerate() {
            *b = b'A' + (i * 7 % 12) as u8; // letters A–L: match no signature, digit or line break
        }
        for (at, f) in files {
            r.data[*at..at + f.len()].copy_from_slice(f);
        }
        r
    }

    #[test]
    fn finds_each_type_with_exact_length() {
        let files = [(4096, jpg()), (65536, png()), (100 * 512, docx()), (300 * 512, mp4()), (400 * 512, pdf()), ((1 << 20) - 512, wav())];
        let mut r = disk(&files);
        let o = scan(&mut r, &[], &[], &Control::default(), |_| {});
        let got: Vec<_> = o.files.iter().map(|f| (f.offset as usize, f.size as usize, f.ext)).collect();
        let mut want: Vec<_> = files.iter().zip(["jpg", "png", "docx", "mp4", "pdf", "wav"]).map(|((at, f), e)| (*at, f.len(), e)).collect();
        want.sort();
        assert_eq!(got, want);
        assert_eq!((o.bad_sectors, o.cancelled), (0, false));
    }

    #[test]
    fn copies_of_one_file_share_a_hash() {
        // second copy straddles the 1 MiB sweep chunk, so its head comes from the cursor
        let mut r = disk(&[(4096, jpg()), ((1 << 20) - 512, jpg()), (2 << 20, png())]);
        let o = scan(&mut r, &[], &[], &Control::default(), |_| {});
        let h: Vec<_> = o.files.iter().map(|f| f.hash).collect();
        assert_eq!(h.len(), 3);
        assert_eq!(h[0], h[1]);
        assert_ne!(h[0], h[2]);
        assert!(h.iter().all(|h| *h < 1 << 53));
    }

    #[test]
    fn only_chosen_types_are_kept_and_skipped_files_hide_their_insides() {
        let mut pdf_with_jpg = b"%PDF-1.4\n".to_vec();
        pdf_with_jpg.resize(512, b' ');
        pdf_with_jpg.extend(jpg()); // on a sector boundary, so the sweep would see it if the PDF were not skipped
        pdf_with_jpg.extend(b"\nendstream\n%%EOF\n");
        let mut r = disk(&[(4096, jpg()), (16384, pdf_with_jpg), (65536, png())]);
        let mut last = Progress::default();
        let o = scan(&mut r, &["jpg".into()], &[], &Control::default(), |p| last = p.clone());
        let got: Vec<_> = o.files.iter().map(|f| (f.offset, f.ext)).collect();
        assert_eq!(got, [(4096, "jpg")]);
        assert_eq!(last.found, 1);
    }

    #[test]
    fn cut_off_file_gives_up_at_next_header_but_containers_keep_inner_headers() {
        // JPEG whose end was overwritten: entropy data, then a PNG two sectors later, no FFD9 anywhere.
        let mut cut = jpg();
        cut.truncate(40);
        let mut pdf_with_jpg = b"%PDF-1.4\n".to_vec();
        pdf_with_jpg.resize(512, b' ');
        pdf_with_jpg.extend(jpg()); // embedded image right on a sector boundary
        pdf_with_jpg.extend(b"\nendstream\n%%EOF\n");
        let mut zip_inner = docx_with(8); // descriptor entry: found by searching for the end record
        zip_inner[512..516].copy_from_slice(b"PK\x03\x04"); // next entry's local header on a boundary
        let mut r = disk(&[(4096, cut), (4096 + 1024, png()), (16384, pdf_with_jpg.clone()), (32768, zip_inner.clone())]);
        let o = scan(&mut r, &[], &[], &Control::default(), |_| {});
        let got: Vec<_> = o.files.iter().map(|f| (f.offset as usize, f.size as usize, f.ext)).collect();
        assert_eq!(got, [(4096 + 1024, png().len(), "png"), (16384, pdf_with_jpg.len(), "pdf"), (32768, zip_inner.len(), "docx")]);
    }

    #[test]
    fn files_in_live_ntfs_clusters_are_marked_existing() {
        use crate::ntfs::fixture::{volume, CLUSTER};
        let vol = volume(32, &[], &[10]); // cluster 10 belongs to a live file, 20 is free
        let base = 1 << 20;
        let mut r = MemReader::new(base + vol.len());
        r.data[base..].copy_from_slice(&vol);
        r.data[base + 10 * CLUSTER..][..jpg().len()].copy_from_slice(&jpg());
        r.data[base + 20 * CLUSTER..][..png().len()].copy_from_slice(&png());
        let mut last = Progress::default();
        let o = scan(&mut r, &[], &[(base as u64, vol.len() as u64)], &Control::default(), |p| last = p.clone());
        let got: Vec<_> = o.files.iter().map(|f| ((f.offset as usize - base) / CLUSTER, f.ext, f.exists)).collect();
        assert_eq!(got, [(10, "jpg", true), (20, "png", false)]);
        assert_eq!(last.found, 1, "progress counts deleted files only");
    }

    #[test]
    fn truncated_and_lookalike_headers_are_ignored() {
        let mut broken = png();
        broken.truncate(500); // IEND never comes: noise follows
        let mut r = disk(&[(4096, broken), (8192, b"RIFF\x10\0\0\0JUNK".to_vec()), (12288, vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x01])]);
        assert!(scan(&mut r, &[], &[], &Control::default(), |_| {}).files.is_empty());
    }

    #[test]
    fn range_progress_and_recover_copy() {
        let mut r = disk(&[(2 << 20, jpg()), (3 << 20, png())]);
        let mut last = Progress::default();
        let o = scan(&mut r, &[], &[(2 << 20, 1 << 20)], &Control::default(), |p| last = p.clone());
        assert_eq!(o.files.len(), 1, "png lies outside the range");
        assert_eq!((last.done_bytes, last.total_bytes, last.found), (1 << 20, 1 << 20, 1));

        let dest = std::env::temp_dir().join(format!("diskrescue-carve-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dest);
        let pieces = [Piece { offset: o.files[0].offset, size: o.files[0].size, path: "jpg/f4096.jpg".into() }, Piece { offset: 3, size: 9, path: "bad".into() }];
        let out = recover(&mut r, &pieces, &dest, &Control::default(), |_| {});
        assert_eq!((out.saved, out.failed.len()), (1, 1));
        assert_eq!(fs::read(dest.join("jpg/f4096.jpg")).unwrap(), jpg());
        fs::remove_dir_all(&dest).unwrap();
    }
}
