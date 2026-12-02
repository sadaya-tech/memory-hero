//! GPT: primary header at LBA 1, falling back to the backup header in the last sector.

use crate::disk::reader::{read_resilient, BlockReader};

#[derive(Debug, Clone, PartialEq)]
pub struct GptEntry {
    /// lowercase, no braces (same form layout::type_name accepts)
    pub type_guid: String,
    pub name: String,
    pub offset_bytes: u64,
    pub size_bytes: u64,
}

#[derive(Debug, PartialEq)]
pub struct Gpt {
    pub entries: Vec<GptEntry>,
    /// primary header or its entry array was damaged; this table came from the backup copy
    pub from_backup: bool,
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for b in data {
        crc ^= *b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

pub fn guid(b: &[u8]) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{}",
        u32::from_le_bytes(b[0..4].try_into().unwrap()),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        b[8],
        b[9],
        b[10..16].iter().map(|x| format!("{x:02x}")).collect::<String>()
    )
}

struct Header {
    entries_lba: u64,
    count: usize,
    entry_size: usize,
    entries_crc: u32,
}

fn header(s: &[u8]) -> Option<Header> {
    if &s[0..8] != b"EFI PART" {
        return None;
    }
    let size = u32::from_le_bytes(s[12..16].try_into().unwrap()) as usize;
    if !(92..=s.len()).contains(&size) {
        return None;
    }
    let mut h = s[..size].to_vec();
    h[16..20].fill(0);
    if crc32(&h) != u32::from_le_bytes(s[16..20].try_into().unwrap()) {
        return None;
    }
    let count = u32::from_le_bytes(s[80..84].try_into().unwrap()) as usize;
    let entry_size = u32::from_le_bytes(s[84..88].try_into().unwrap()) as usize;
    (entry_size >= 128 && count * entry_size <= 1 << 20).then(|| Header {
        entries_lba: u64::from_le_bytes(s[72..80].try_into().unwrap()),
        count,
        entry_size,
        entries_crc: u32::from_le_bytes(s[88..92].try_into().unwrap()),
    })
}

/// A valid header sector and its entry array (exactly count × entry_size bytes).
pub(crate) struct Raw {
    pub header: Vec<u8>,
    pub array: Vec<u8>,
    pub entry_size: usize,
    pub from_backup: bool,
}

fn raw_at(r: &mut dyn BlockReader, header_lba: u64) -> Option<(Vec<u8>, Vec<u8>, usize)> {
    let ss = r.sector_size() as u64;
    let mut sector = vec![0u8; ss as usize];
    if !read_resilient(r, header_lba * ss, &mut sector, 2).is_empty() {
        return None;
    }
    let h = header(&sector)?;
    let bytes = h.count * h.entry_size;
    let mut array = vec![0u8; bytes.div_ceil(ss as usize) * ss as usize];
    if (h.entries_lba * ss + array.len() as u64) > r.size() || !read_resilient(r, h.entries_lba * ss, &mut array, 2).is_empty() {
        return None;
    }
    if crc32(&array[..bytes]) != h.entries_crc {
        return None;
    }
    array.truncate(bytes);
    Some((sector, array, h.entry_size))
}

pub(crate) fn read_raw(r: &mut dyn BlockReader) -> Option<Raw> {
    if let Some((header, array, entry_size)) = raw_at(r, 1) {
        return Some(Raw { header, array, entry_size, from_backup: false });
    }
    let last = r.size() / r.sector_size() as u64 - 1;
    raw_at(r, last).map(|(header, array, entry_size)| Raw { header, array, entry_size, from_backup: true })
}

pub(crate) fn entries(array: &[u8], entry_size: usize, ss: u64) -> Vec<GptEntry> {
    array
        .chunks_exact(entry_size)
        .filter(|e| e[..16].iter().any(|b| *b != 0))
        .map(|e| {
            let first = u64::from_le_bytes(e[32..40].try_into().unwrap());
            let last = u64::from_le_bytes(e[40..48].try_into().unwrap());
            let name: Vec<u16> = e[56..128].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            GptEntry {
                type_guid: guid(&e[..16]),
                name: String::from_utf16_lossy(&name),
                offset_bytes: first * ss,
                size_bytes: (last.saturating_sub(first) + 1) * ss,
            }
        })
        .collect()
}

pub fn read(r: &mut dyn BlockReader) -> Option<Gpt> {
    let ss = r.sector_size() as u64;
    read_raw(r).map(|x| Gpt { entries: entries(&x.array, x.entry_size, ss), from_backup: x.from_backup })
}

#[cfg(test)]
pub mod fixture {
    use super::crc32;

    /// Writes a valid GPT (primary + backup) with the given (type guid bytes, first, last) entries.
    pub fn write(disk: &mut [u8], entries: &[([u8; 16], u64, u64)]) {
        let ss = 512usize;
        let last_lba = (disk.len() / ss - 1) as u64;
        let mut array = vec![0u8; 128 * 128];
        for (i, (t, first, last)) in entries.iter().enumerate() {
            let e = &mut array[i * 128..(i + 1) * 128];
            e[..16].copy_from_slice(t);
            e[16] = i as u8 + 1; // unique guid
            e[32..40].copy_from_slice(&first.to_le_bytes());
            e[40..48].copy_from_slice(&last.to_le_bytes());
            for (j, c) in "Data".encode_utf16().enumerate() {
                e[56 + j * 2..58 + j * 2].copy_from_slice(&c.to_le_bytes());
            }
        }
        let array_crc = crc32(&array);
        let backup_array_lba = last_lba - 32;
        for (my, alt, arr) in [(1u64, last_lba, 2u64), (last_lba, 1, backup_array_lba)] {
            let mut h = vec![0u8; 92];
            h[..8].copy_from_slice(b"EFI PART");
            h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
            h[12..16].copy_from_slice(&92u32.to_le_bytes());
            h[24..32].copy_from_slice(&my.to_le_bytes());
            h[32..40].copy_from_slice(&alt.to_le_bytes());
            h[40..48].copy_from_slice(&34u64.to_le_bytes());
            h[48..56].copy_from_slice(&(last_lba - 33).to_le_bytes());
            h[72..80].copy_from_slice(&arr.to_le_bytes());
            h[80..84].copy_from_slice(&128u32.to_le_bytes());
            h[84..88].copy_from_slice(&128u32.to_le_bytes());
            h[88..92].copy_from_slice(&array_crc.to_le_bytes());
            let c = crc32(&h);
            h[16..20].copy_from_slice(&c.to_le_bytes());
            let o = my as usize * ss;
            disk[o..o + 92].copy_from_slice(&h);
            disk[arr as usize * ss..arr as usize * ss + array.len()].copy_from_slice(&array);
        }
        super::super::mbr::fixture::put(disk, 0, 0, 0xEE, 1, (last_lba) as u32);
    }

    /// GUID bytes for Basic data (ebd0a0a2-b9e5-4433-87c0-68b6b72699c7), on-disk order.
    pub const BASIC_DATA: [u8; 16] = [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7];
}

#[cfg(test)]
mod tests {
    use super::fixture::*;
    use super::*;
    use crate::disk::reader::MemReader;

    #[test]
    fn crc32_known_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn reads_primary() {
        let mut r = MemReader::new(4096 * 512);
        write(&mut r.data, &[(BASIC_DATA, 2048, 4000)]);
        let g = read(&mut r).unwrap();
        assert!(!g.from_backup);
        assert_eq!(g.entries[0].type_guid, "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7");
        assert_eq!((g.entries[0].offset_bytes, g.entries[0].size_bytes, g.entries[0].name.as_str()), (2048 * 512, 1953 * 512, "Data"));
    }

    #[test]
    fn falls_back_to_backup_when_primary_destroyed_or_unreadable() {
        let mut r = MemReader::new(4096 * 512);
        write(&mut r.data, &[(BASIC_DATA, 2048, 4000)]);
        r.data[512..1024].fill(0); // wiped primary header
        let g = read(&mut r).unwrap();
        assert!(g.from_backup);
        assert_eq!(g.entries.len(), 1);

        let mut r = MemReader::new(4096 * 512);
        write(&mut r.data, &[(BASIC_DATA, 2048, 4000)]);
        r.bad.insert(2 * 512); // primary entry array unreadable
        assert!(read(&mut r).unwrap().from_backup);
    }

    #[test]
    fn corrupt_entries_fail_crc() {
        let mut r = MemReader::new(4096 * 512);
        write(&mut r.data, &[(BASIC_DATA, 2048, 4000)]);
        r.data[2 * 512 + 40] ^= 1; // primary array
        let last = 4095 * 512;
        r.data[last] = 0; // backup header
        assert_eq!(read(&mut r), None);
    }
}
