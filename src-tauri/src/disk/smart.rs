//! ATA SMART: parse the 512-byte attribute and threshold pages, score health 0–100.

use serde::Serialize;

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SmartAttribute {
    pub id: u8,
    pub name: &'static str,
    pub current: u8,
    pub worst: u8,
    pub threshold: u8,
    pub raw: u64,
    pub bad: bool,
}

/// Attributes whose raw value counts physical damage; anything above 0 is a red flag.
const DAMAGE: [u8; 7] = [5, 10, 184, 187, 196, 197, 198];

pub const REALLOCATED: u8 = 5;
pub const PENDING: u8 = 197;
pub const UNCORRECTABLE: u8 = 198;

fn name(id: u8) -> &'static str {
    match id {
        1 => "Raw Read Error Rate",
        3 => "Spin-Up Time",
        4 => "Start/Stop Count",
        5 => "Reallocated Sectors Count",
        7 => "Seek Error Rate",
        9 => "Power-On Hours",
        10 => "Spin Retry Count",
        12 => "Power Cycle Count",
        177 => "Wear Leveling Count",
        184 => "End-to-End Error",
        187 => "Reported Uncorrectable Errors",
        188 => "Command Timeout",
        190 => "Airflow Temperature (°C)",
        191 => "G-Sense Error Rate",
        192 => "Power-off Retract Count",
        193 => "Load Cycle Count",
        194 => "Temperature (°C)",
        195 => "Hardware ECC Recovered",
        196 => "Reallocation Event Count",
        197 => "Current Pending Sector Count",
        198 => "Offline Uncorrectable",
        199 => "UDMA CRC Error Count",
        231 => "SSD Life Left",
        241 => "Total LBAs Written",
        242 => "Total LBAs Read",
        _ => "Vendor specific",
    }
}

/// `data`/`thresholds`: 2-byte revision, then 30 slots of 12 bytes
/// (data: id, flags×2, current, worst, raw×6, reserved; thresholds: id, threshold, reserved×10).
pub fn parse(data: &[u8], thresholds: &[u8]) -> Vec<SmartAttribute> {
    let slots = |page: &[u8]| -> Vec<[u8; 12]> {
        page.get(2..).unwrap_or_default().chunks_exact(12).take(30).map(|c| c.try_into().unwrap()).collect()
    };
    let thr = slots(thresholds);
    slots(data)
        .into_iter()
        .filter(|s| s[0] != 0)
        .map(|s| {
            let id = s[0];
            let mut raw = s[5..11].iter().rev().fold(0u64, |acc, b| acc << 8 | *b as u64);
            // These pack extra data (min/max temp, minutes) into the upper bytes.
            match id {
                190 | 194 => raw &= 0xFF,
                9 => raw &= 0xFFFF_FFFF,
                _ => {}
            }
            let threshold = thr.iter().find(|t| t[0] == id).map_or(0, |t| t[1]);
            let (current, worst) = (s[3], s[4]);
            SmartAttribute {
                id,
                name: name(id),
                current,
                worst,
                threshold,
                raw,
                bad: (threshold > 0 && current <= threshold) || (DAMAGE.contains(&id) && raw > 0),
            }
        })
        .collect()
}

pub fn raw(attrs: &[SmartAttribute], id: u8) -> u64 {
    attrs.iter().find(|a| a.id == id).map_or(0, |a| a.raw)
}

/// 0–100. Bands match the UI's HealthRing: ≥70 ok, ≥40 needs action, <40 critical.
/// Pending/uncorrectable sectors alone push a disk into critical; reallocations alone cannot.
pub fn health_score(attrs: &[SmartAttribute], predict_failure: bool) -> u8 {
    let realloc = raw(attrs, REALLOCATED) + raw(attrs, 196);
    let unreadable = raw(attrs, PENDING) + raw(attrs, UNCORRECTABLE) + raw(attrs, 187);
    let mut penalty = 0u64;
    if realloc > 0 {
        penalty += (10 + realloc / 10).min(50);
    }
    if unreadable > 0 {
        penalty += (61 + unreadable).min(80);
    }
    if raw(attrs, 10) > 0 || raw(attrs, 184) > 0 {
        penalty += 30;
    }
    let mut score = 100u64.saturating_sub(penalty) as u8;
    if predict_failure || attrs.iter().any(|a| a.threshold > 0 && a.current <= a.threshold) {
        score = score.min(10);
    }
    score
}

/// WMI's InstanceName is the PnP device id plus an "_N" suffix, in mixed case
/// ("SCSI\Disk&Ven_WDC\4&2b3a&0&000000_0"); Win32_DiskDrive.PNPDeviceID has no suffix.
pub fn instance_to_pnp_id(instance: &str) -> String {
    let base = match instance.rsplit_once('_') {
        Some((b, n)) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => b,
        _ => instance,
    };
    base.to_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a page from (id, current, worst, raw) / (id, threshold) slots.
    fn page(slots: &[[u8; 12]]) -> Vec<u8> {
        let mut p = vec![0u8; 512];
        for (i, s) in slots.iter().enumerate() {
            p[2 + i * 12..14 + i * 12].copy_from_slice(s);
        }
        p
    }
    fn attr(id: u8, current: u8, raw: u64) -> [u8; 12] {
        let r = raw.to_le_bytes();
        [id, 0, 0, current, current, r[0], r[1], r[2], r[3], r[4], r[5], 0]
    }
    fn thr(id: u8, t: u8) -> [u8; 12] {
        [id, t, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    }

    #[test]
    fn parses_slots_and_masks_packed_raw() {
        let data = page(&[attr(5, 100, 0), attr(194, 64, 0x0028_0014_0024), attr(9, 97, 0x1234_0000_0C30)]);
        let a = parse(&data, &page(&[thr(5, 10)]));
        assert_eq!(a.len(), 3);
        assert_eq!((a[0].id, a[0].threshold, a[0].bad, a[0].name), (5, 10, false, "Reallocated Sectors Count"));
        assert_eq!(a[1].raw, 0x24); // 36 °C
        assert_eq!(a[2].raw, 0x0C30);
    }

    #[test]
    fn short_or_empty_pages_do_not_panic() {
        assert!(parse(&[], &[]).is_empty());
        assert_eq!(parse(&page(&[attr(1, 100, 0)])[..20], &[1]).len(), 1);
    }

    #[test]
    fn flags_damage_and_threshold_breach() {
        let a = parse(&page(&[attr(197, 100, 3), attr(1, 5, 0)]), &page(&[thr(1, 16)]));
        assert!(a[0].bad && a[1].bad);
    }

    #[test]
    fn scores() {
        let healthy = parse(&page(&[attr(5, 100, 0), attr(9, 97, 3000)]), &[]);
        assert_eq!(health_score(&healthy, false), 100);
        assert_eq!(health_score(&healthy, true), 10);

        let some_realloc = parse(&page(&[attr(5, 100, 8)]), &[]);
        assert_eq!(health_score(&some_realloc, false), 90); // still ok, diagnosis warns separately

        let pending = parse(&page(&[attr(197, 100, 1)]), &[]);
        assert!(health_score(&pending, false) < 40);

        let dying = parse(&page(&[attr(5, 3, 1240), attr(197, 1, 88), attr(198, 1, 61)]), &[]);
        assert_eq!(health_score(&dying, false), 0);
    }

    #[test]
    fn instance_names() {
        assert_eq!(instance_to_pnp_id("SCSI\\Disk&Ven_WDC\\4&2b3a&0&000000_0"), "SCSI\\DISK&VEN_WDC\\4&2B3A&0&000000");
        assert_eq!(instance_to_pnp_id("IDE\\Disk_X\\5&1"), "IDE\\DISK_X\\5&1");
    }
}
