//! Pure helpers that turn WMI partition values into what the UI shows.

use super::Partition;

/// Gaps smaller than this are alignment slack (1 MiB head, GPT backup tail), not lost space.
const MIN_GAP: u64 = 8 * 1024 * 1024;

pub fn bus_type(code: u16) -> &'static str {
    match code {
        3 | 11 => "SATA",
        7 => "USB",
        10 => "SAS",
        17 => "NVMe",
        _ => "Unknown",
    }
}

pub fn media_type(code: Option<u16>) -> &'static str {
    match code {
        Some(3) => "HDD",
        Some(4) => "SSD",
        _ => "Unknown",
    }
}

pub fn partition_style(code: u16) -> &'static str {
    match code {
        1 => "MBR",
        2 => "GPT",
        _ => "RAW",
    }
}

/// Extended/logical containers overlap the logical partitions inside them, so they are not drawn.
pub fn is_container(mbr_type: Option<u16>) -> bool {
    matches!(mbr_type, Some(0x05 | 0x0F | 0x85))
}

/// Human name for a GPT type GUID (with or without braces) or an MBR type byte.
pub fn type_name(gpt_type: Option<&str>, mbr_type: Option<u16>) -> String {
    if let Some(g) = gpt_type.map(|g| g.trim_matches(['{', '}']).to_ascii_lowercase()).filter(|g| !g.is_empty()) {
        return match g.as_str() {
            "c12a7328-f81f-11d2-ba4b-00a0c93ec93b" => "EFI System",
            "e3c9e316-0b5c-4db8-817d-f92df00215ae" => "Microsoft Reserved",
            "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7" => "Basic data",
            "de94bba4-06d1-4d40-a16a-bfd50179d6ac" => "Recovery",
            "5808c8aa-7e8f-42e0-85d2-e1e90434cfb3" => "LDM metadata",
            "af9b60a0-1431-4f62-bc68-3311714a69ad" => "LDM data",
            "e75caf8f-f680-4cee-afa3-b001e56efc2d" => "Storage Spaces",
            "0fc63daf-8483-4772-8e79-3d69d8477de4" => "Linux",
            "7c3457ef-0000-11aa-aa11-00306543ecac" => "Apple APFS",
            "48465300-0000-11aa-aa11-00306543ecac" => "Apple HFS+",
            "426f6f74-0000-11aa-aa11-00306543ecac" => "Apple Boot (Recovery)",
            "53746f72-6167-11aa-aa11-00306543ecac" => "Apple CoreStorage",
            "52414944-0000-11aa-aa11-00306543ecac" => "Apple RAID",
            "4c616265-6c00-11aa-aa11-00306543ecac" => "Apple Label",
            _ => return format!("Unknown ({g})"),
        }
        .into();
    }
    match mbr_type {
        Some(0x07 | 0x0B | 0x0C) => "Basic data",
        Some(0x01 | 0x04 | 0x06 | 0x0E) => "FAT",
        Some(0x11 | 0x14 | 0x16 | 0x17 | 0x1B | 0x1C | 0x1E) => "Hidden data",
        Some(0x27) => "Recovery",
        Some(0x42) => "LDM (dynamic disk)",
        Some(0x82) => "Linux swap",
        Some(0x83) => "Linux",
        Some(0xAF) => "Apple HFS+",
        Some(0xEE) => "GPT protective",
        Some(0xEF) => "EFI System",
        Some(t) => return format!("Type 0x{t:02X}"),
        None => "Unknown",
    }
    .into()
}

/// `volume_fs`: None when Windows made no volume for the partition (MSR, unknown types),
/// Some("") or Some("RAW") when it did but could not recognise the filesystem.
pub fn file_system(volume_fs: Option<&str>) -> &'static str {
    match volume_fs.map(str::to_ascii_uppercase).as_deref() {
        None => "Unknown",
        Some("" | "RAW") => "RAW",
        Some("NTFS") => "NTFS",
        Some("EXFAT") => "exFAT",
        Some("FAT32") => "FAT32",
        Some(_) => "Unknown",
    }
}

/// Sorts partitions by offset and inserts unallocated gaps (number 0) where space is missing.
pub fn with_gaps(mut parts: Vec<Partition>, disk_size: u64) -> Vec<Partition> {
    parts.sort_by_key(|p| p.offset_bytes);
    let mut out = Vec::with_capacity(parts.len() * 2 + 1);
    let mut cursor = 0u64;
    for p in parts {
        push_gap(&mut out, cursor, p.offset_bytes);
        cursor = cursor.max(p.offset_bytes + p.size_bytes);
        out.push(p);
    }
    push_gap(&mut out, cursor, disk_size);
    out
}

fn push_gap(out: &mut Vec<Partition>, start: u64, end: u64) {
    if end.saturating_sub(start) >= MIN_GAP {
        out.push(Partition {
            number: 0,
            offset_bytes: start,
            size_bytes: end - start,
            file_system: None,
            label: None,
            drive_letter: None,
            type_name: "Unallocated".into(),
            is_hidden: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn part(number: u32, offset: u64, size: u64) -> Partition {
        Partition {
            number,
            offset_bytes: offset,
            size_bytes: size,
            file_system: Some("NTFS"),
            label: None,
            drive_letter: None,
            type_name: "Basic data".into(),
            is_hidden: false,
        }
    }

    fn shape(v: &[Partition]) -> Vec<(u32, u64, u64)> {
        v.iter().map(|p| (p.number, p.offset_bytes / MIB, p.size_bytes / MIB)).collect()
    }

    #[test]
    fn empty_disk_is_one_gap() {
        assert_eq!(shape(&with_gaps(vec![], 1000 * MIB)), [(0, 0, 1000)]);
    }

    #[test]
    fn alignment_slack_is_not_a_gap() {
        // 1 MiB head + < 8 MiB tail, partitions given out of order
        let v = with_gaps(vec![part(2, 101 * MIB, 890 * MIB), part(1, MIB, 100 * MIB)], 995 * MIB);
        assert_eq!(shape(&v), [(1, 1, 100), (2, 101, 890)]);
    }

    #[test]
    fn deleted_partition_leaves_gaps_in_middle_and_tail() {
        let v = with_gaps(vec![part(1, MIB, 100 * MIB), part(3, 300 * MIB, 100 * MIB)], 1000 * MIB);
        assert_eq!(shape(&v), [(1, 1, 100), (0, 101, 199), (3, 300, 100), (0, 400, 600)]);
    }

    #[test]
    fn overlapping_partitions_do_not_underflow() {
        let v = with_gaps(vec![part(1, MIB, 500 * MIB), part(2, 10 * MIB, 50 * MIB)], 501 * MIB);
        assert_eq!(shape(&v), [(1, 1, 500), (2, 10, 50)]);
    }

    #[test]
    fn type_names() {
        assert_eq!(type_name(Some("{EBD0A0A2-B9E5-4433-87C0-68B6B72699C7}"), None), "Basic data");
        assert_eq!(type_name(Some("c12a7328-f81f-11d2-ba4b-00a0c93ec93b"), None), "EFI System");
        assert_eq!(type_name(Some("{00000000-0000-0000-0000-000000000001}"), None), "Unknown (00000000-0000-0000-0000-000000000001)");
        assert_eq!(type_name(Some(""), Some(0x07)), "Basic data");
        assert_eq!(type_name(None, Some(0x17)), "Hidden data");
        assert_eq!(type_name(None, Some(0xA5)), "Type 0xA5");
        assert_eq!(type_name(None, None), "Unknown");
        assert!(is_container(Some(0x0F)) && !is_container(Some(0x07)) && !is_container(None));
    }

    #[test]
    fn file_systems() {
        assert_eq!(file_system(None), "Unknown");
        assert_eq!(file_system(Some("")), "RAW");
        assert_eq!(file_system(Some("RAW")), "RAW");
        assert_eq!(file_system(Some("NTFS")), "NTFS");
        assert_eq!(file_system(Some("exFAT")), "exFAT");
        assert_eq!(file_system(Some("ReFS")), "Unknown");
    }

    #[test]
    fn enum_codes() {
        assert_eq!((bus_type(11), bus_type(17), bus_type(7), bus_type(15)), ("SATA", "NVMe", "USB", "Unknown"));
        assert_eq!((media_type(Some(4)), media_type(None)), ("SSD", "Unknown"));
        assert_eq!((partition_style(0), partition_style(2)), ("RAW", "GPT"));
    }
}
