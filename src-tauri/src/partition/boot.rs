//! Recognise NTFS / FAT32 / exFAT boot sectors. Every field is sanity-checked so random data
//! that happens to contain "NTFS    " is not mistaken for a volume.

#[derive(Debug, Clone, PartialEq)]
pub struct Boot {
    pub fs: &'static str,
    /// whole volume, including the NTFS backup boot sector
    pub size_bytes: u64,
    /// distance from this boot sector to its backup copy
    pub backup_rel_bytes: u64,
    pub serial: u64,
}

fn u16_at(s: &[u8], o: usize) -> u64 {
    u16::from_le_bytes([s[o], s[o + 1]]) as u64
}
fn u32_at(s: &[u8], o: usize) -> u64 {
    u32::from_le_bytes(s[o..o + 4].try_into().unwrap()) as u64
}
fn u64_at(s: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(s[o..o + 8].try_into().unwrap())
}

fn valid_bps(bps: u64) -> bool {
    matches!(bps, 512 | 1024 | 2048 | 4096)
}

pub fn parse(s: &[u8]) -> Option<Boot> {
    if s.len() < 512 || s[510..512] != [0x55, 0xAA] {
        return None;
    }
    if &s[3..11] == b"NTFS    " {
        let bps = u16_at(s, 0x0B);
        let spc = s[0x0D];
        let total = u64_at(s, 0x28);
        let clusters_ok = spc.is_power_of_two() || spc >= 0xF4; // ≥0xF4 encodes 2^(256-x) for big clusters
        let mft_ok = u64_at(s, 0x30) > 0;
        return (valid_bps(bps) && clusters_ok && total > 0 && mft_ok && total < (1 << 48)).then(|| Boot {
            fs: "NTFS",
            size_bytes: (total + 1) * bps,
            backup_rel_bytes: total * bps,
            serial: u64_at(s, 0x48),
        });
    }
    if &s[3..11] == b"EXFAT   " {
        let (bps_shift, spc_shift) = (s[108] as u32, s[109] as u32);
        let length = u64_at(s, 72);
        let zero_ok = s[11..64].iter().all(|b| *b == 0);
        return (zero_ok && (9..=12).contains(&bps_shift) && bps_shift + spc_shift <= 25 && length > 0 && length < (1 << 48))
            .then(|| Boot {
                fs: "exFAT",
                size_bytes: length << bps_shift,
                backup_rel_bytes: 12 << bps_shift,
                serial: u32_at(s, 100),
            });
    }
    if &s[0x52..0x5A] == b"FAT32   " {
        let bps = u16_at(s, 0x0B);
        let spc = s[0x0D];
        let reserved = u16_at(s, 0x0E);
        let fats = s[0x10];
        let total = u32_at(s, 0x20);
        let fat_size = u32_at(s, 0x24);
        let backup = u16_at(s, 0x32);
        return (valid_bps(bps) && spc.is_power_of_two() && reserved > 0 && (1..=2).contains(&fats) && total > 0 && fat_size > 0 && backup < reserved)
            .then(|| Boot {
                fs: "FAT32",
                size_bytes: total * bps,
                // 0 = no backup boot sector
                backup_rel_bytes: backup * bps,
                serial: u32_at(s, 0x43),
            });
    }
    None
}

/// Builders for test fixtures (also used by scanner tests).
#[cfg(test)]
pub mod fixture {
    pub fn ntfs(total_sectors: u64, serial: u64) -> Vec<u8> {
        let mut s = vec![0u8; 512];
        s[0..3].copy_from_slice(&[0xEB, 0x52, 0x90]);
        s[3..11].copy_from_slice(b"NTFS    ");
        s[0x0B..0x0D].copy_from_slice(&512u16.to_le_bytes());
        s[0x0D] = 8;
        s[0x28..0x30].copy_from_slice(&total_sectors.to_le_bytes());
        s[0x30..0x38].copy_from_slice(&4u64.to_le_bytes());
        s[0x48..0x50].copy_from_slice(&serial.to_le_bytes());
        s[510] = 0x55;
        s[511] = 0xAA;
        s
    }

    pub fn fat32(total_sectors: u32, serial: u32) -> Vec<u8> {
        let mut s = vec![0u8; 512];
        s[0x0B..0x0D].copy_from_slice(&512u16.to_le_bytes());
        s[0x0D] = 8;
        s[0x0E..0x10].copy_from_slice(&32u16.to_le_bytes());
        s[0x10] = 2;
        s[0x20..0x24].copy_from_slice(&total_sectors.to_le_bytes());
        s[0x24..0x28].copy_from_slice(&1000u32.to_le_bytes());
        s[0x32..0x34].copy_from_slice(&6u16.to_le_bytes());
        s[0x43..0x47].copy_from_slice(&serial.to_le_bytes());
        s[0x52..0x5A].copy_from_slice(b"FAT32   ");
        s[510] = 0x55;
        s[511] = 0xAA;
        s
    }

    pub fn exfat(length_sectors: u64, serial: u32) -> Vec<u8> {
        let mut s = vec![0u8; 512];
        s[3..11].copy_from_slice(b"EXFAT   ");
        s[72..80].copy_from_slice(&length_sectors.to_le_bytes());
        s[100..104].copy_from_slice(&serial.to_le_bytes());
        s[108] = 9;
        s[109] = 3;
        s[510] = 0x55;
        s[511] = 0xAA;
        s
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::*;
    use super::*;

    #[test]
    fn recognises_each_filesystem() {
        let n = parse(&ntfs(2047, 7)).unwrap();
        assert_eq!((n.fs, n.size_bytes, n.backup_rel_bytes, n.serial), ("NTFS", 2048 * 512, 2047 * 512, 7));
        let f = parse(&fat32(4096, 9)).unwrap();
        assert_eq!((f.fs, f.size_bytes, f.backup_rel_bytes), ("FAT32", 4096 * 512, 6 * 512));
        let e = parse(&exfat(8192, 3)).unwrap();
        assert_eq!((e.fs, e.size_bytes, e.backup_rel_bytes), ("exFAT", 8192 * 512, 12 * 512));
    }

    #[test]
    fn rejects_lookalikes() {
        let mut s = ntfs(2047, 7);
        s[511] = 0;
        assert!(parse(&s).is_none(), "no 55AA");
        let mut s = ntfs(2047, 7);
        s[0x0B..0x0D].copy_from_slice(&500u16.to_le_bytes());
        assert!(parse(&s).is_none(), "odd sector size");
        let mut s = exfat(8192, 3);
        s[20] = 1;
        assert!(parse(&s).is_none(), "exFAT must-be-zero area");
        assert!(parse(&[0u8; 512]).is_none());
        assert!(parse(&[0u8; 100]).is_none());
    }
}
