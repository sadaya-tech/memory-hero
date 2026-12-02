//! MBR partition table, including logical partitions in the extended-partition (EBR) chain.

use crate::disk::reader::{read_resilient, BlockReader};

#[derive(Debug, Clone, PartialEq)]
pub struct MbrEntry {
    pub type_id: u8,
    pub offset_bytes: u64,
    pub size_bytes: u64,
}

pub const PROTECTIVE_GPT: u8 = 0xEE;

fn is_extended(t: u8) -> bool {
    matches!(t, 0x05 | 0x0F | 0x85)
}

/// The four slots of an MBR/EBR sector, LBAs relative to `base_lba`. None without 0x55AA.
fn slots(sector: &[u8], base_lba: u64, ss: u64) -> Option<Vec<MbrEntry>> {
    if sector.len() < 512 || sector[510..512] != [0x55, 0xAA] {
        return None;
    }
    Some(
        (0..4)
            .map(|i| &sector[0x1BE + i * 16..0x1BE + (i + 1) * 16])
            .filter(|e| e[4] != 0)
            .map(|e| MbrEntry {
                type_id: e[4],
                offset_bytes: (base_lba + u32::from_le_bytes(e[8..12].try_into().unwrap()) as u64) * ss,
                size_bytes: u32::from_le_bytes(e[12..16].try_into().unwrap()) as u64 * ss,
            })
            .filter(|e| e.size_bytes > 0)
            .collect(),
    )
}

/// Primary entries plus logical partitions. Extended containers are left out: they only hold
/// the logical ones. None when sector 0 has no MBR signature.
pub fn read(r: &mut dyn BlockReader) -> Option<Vec<MbrEntry>> {
    let ss = r.sector_size() as u64;
    let mut sector = vec![0u8; ss as usize];
    read_resilient(r, 0, &mut sector, 2);
    let primary = slots(&sector, 0, ss)?;

    let mut out = vec![];
    for e in primary {
        if !is_extended(e.type_id) {
            out.push(e);
            continue;
        }
        let ext_lba = e.offset_bytes / ss;
        let mut ebr_lba = ext_lba;
        // Bounded walk: a corrupt chain may loop or point anywhere.
        for _ in 0..128 {
            if (ebr_lba + 1) * ss > r.size() {
                break;
            }
            read_resilient(r, ebr_lba * ss, &mut sector, 2);
            let Some(ebr) = slots(&sector, 0, ss) else { break };
            let mut next = None;
            for (i, x) in ebr.into_iter().enumerate().take(2) {
                let rel = x.offset_bytes / ss;
                if i == 0 && !is_extended(x.type_id) {
                    out.push(MbrEntry { offset_bytes: (ebr_lba + rel) * ss, ..x });
                } else if is_extended(x.type_id) {
                    next = Some(ext_lba + rel); // next EBR is relative to the extended partition
                }
            }
            match next {
                Some(n) if n > ebr_lba => ebr_lba = n,
                _ => break,
            }
        }
    }
    Some(out)
}

#[cfg(test)]
pub mod fixture {
    /// Writes one slot of an MBR/EBR sector at `sector_off` in `disk`.
    pub fn put(disk: &mut [u8], sector_off: usize, slot: usize, type_id: u8, lba: u32, sectors: u32) {
        let e = sector_off + 0x1BE + slot * 16;
        disk[e + 4] = type_id;
        disk[e + 8..e + 12].copy_from_slice(&lba.to_le_bytes());
        disk[e + 12..e + 16].copy_from_slice(&sectors.to_le_bytes());
        disk[sector_off + 510] = 0x55;
        disk[sector_off + 511] = 0xAA;
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::put;
    use super::*;
    use crate::disk::reader::MemReader;

    #[test]
    fn no_signature_means_no_table() {
        let mut r = MemReader::new(4096);
        assert_eq!(read(&mut r), None);
    }

    #[test]
    fn primary_and_logical_partitions() {
        let mut r = MemReader::new(4000 * 512);
        put(&mut r.data, 0, 0, 0x07, 2048, 100);
        put(&mut r.data, 0, 1, 0x0F, 3000, 900); // extended
        // EBR 1 at LBA 3000: logical at +1 (sectors 3001..3100), next EBR at ext+200
        put(&mut r.data, 3000 * 512, 0, 0x0B, 1, 100);
        put(&mut r.data, 3000 * 512, 1, 0x05, 200, 300);
        // EBR 2 at LBA 3200: logical at +1, end of chain
        put(&mut r.data, 3200 * 512, 0, 0x07, 1, 50);
        let t = read(&mut r).unwrap();
        let got: Vec<_> = t.iter().map(|e| (e.type_id, e.offset_bytes / 512, e.size_bytes / 512)).collect();
        assert_eq!(got, [(0x07, 2048, 100), (0x0B, 3001, 100), (0x07, 3201, 50)]);
    }

    #[test]
    fn looping_ebr_chain_terminates() {
        let mut r = MemReader::new(4000 * 512);
        put(&mut r.data, 0, 0, 0x05, 3000, 900);
        put(&mut r.data, 3000 * 512, 0, 0x07, 1, 10);
        put(&mut r.data, 3000 * 512, 1, 0x05, 0, 10); // points back to itself
        assert_eq!(read(&mut r).unwrap().len(), 1);
    }
}
