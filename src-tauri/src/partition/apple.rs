//! Recognise Mac partitions Windows has no driver for: APFS (with encryption), HFS+/HFSX and
//! CoreStorage (Fusion Drive / FileVault 2 on older Macs). Read-only, a few blocks per partition.

use crate::apfs;
use crate::disk::reader::BlockReader;
use crate::ntfs::read_bytes;

#[derive(Debug, PartialEq)]
pub struct Probe {
    /// "APFS", "APFS Encrypted", "HFS+", "HFSX" or "CoreStorage"
    pub fs: &'static str,
    /// APFS volume names, e.g. "Macintosh HD, Macintosh HD - Data"
    pub label: Option<String>,
}

pub fn probe(r: &mut dyn BlockReader, offset: u64) -> Option<Probe> {
    let mut s = [0u8; 2048];
    read_bytes(r, offset, &mut s);
    // CoreStorage physical volume header: "CS" + version 1 at byte 88
    if &s[88..90] == b"CS" && s[90..92] == [1, 0] {
        return Some(Probe { fs: "CoreStorage", label: None });
    }
    // HFS+ volume header at byte 1024, big-endian: "H+" version 4 or "HX" version 5
    match (&s[1024..1026], u16::from_be_bytes([s[1026], s[1027]])) {
        (b"H+", 4) => return Some(Probe { fs: "HFS+", label: None }),
        (b"HX", 5) => return Some(Probe { fs: "HFSX", label: None }),
        _ => {}
    }
    let c = apfs::Container::open(r, offset)?;
    let vols: Vec<_> = c.volumes(r).into_iter().filter(|v| apfs::user_facing(v.role)).collect();
    let label = vols.iter().map(|v| v.name.as_str()).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", ");
    Some(Probe {
        fs: if vols.iter().any(|v| v.encrypted) { "APFS Encrypted" } else { "APFS" },
        label: Some(label).filter(|l| !l.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::reader::MemReader;

    fn at(off: usize, data: &[u8]) -> MemReader {
        let mut r = MemReader::new(off + data.len().max(1 << 16));
        r.data[off..off + data.len()].copy_from_slice(data);
        r
    }

    #[test]
    fn apfs_names_user_volumes_and_flags_encryption() {
        let c = apfs::fixture::container(&[("Macintosh HD", 1, false), ("Preboot", 0x10, false), ("Macintosh HD - Data", 0x40, true)]);
        let mut r = at(1 << 20, &c);
        assert_eq!(probe(&mut r, 1 << 20), Some(Probe { fs: "APFS Encrypted", label: Some("Macintosh HD, Macintosh HD - Data".into()) }));
        let mut r = at(0, &apfs::fixture::container(&[("Backup", 0, false)]));
        assert_eq!(probe(&mut r, 0), Some(Probe { fs: "APFS", label: Some("Backup".into()) }));
    }

    #[test]
    fn hfs_plus_and_corestorage() {
        let mut h = vec![0u8; 2048];
        h[1024..1028].copy_from_slice(b"H+\x00\x04");
        assert_eq!(probe(&mut at(0, &h), 0).unwrap().fs, "HFS+");
        h[1024..1028].copy_from_slice(b"HX\x00\x05");
        assert_eq!(probe(&mut at(0, &h), 0).unwrap().fs, "HFSX");
        let mut cs = vec![0u8; 512];
        cs[88..92].copy_from_slice(b"CS\x01\x00");
        assert_eq!(probe(&mut at(0, &cs), 0).unwrap().fs, "CoreStorage");
        assert_eq!(probe(&mut MemReader::new(1 << 16), 0), None);
    }
}
