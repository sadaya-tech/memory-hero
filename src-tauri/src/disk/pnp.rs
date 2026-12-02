//! Which Device Manager errors are worth a banner, and what they mean in plain Indonesian.

/// PnP classes a broken disk, enclosure or controller can show up under.
/// None = "Unknown device", which is often a USB disk whose descriptor could not be read.
pub fn is_storage_related(class: Option<&str>, code: u32) -> bool {
    // 45 = device is not plugged in right now; listing every disconnected stick would be noise.
    code != 0
        && code != 45
        && matches!(class, None | Some("DiskDrive" | "USB" | "USBDevice" | "SCSIAdapter" | "HDC" | "Volume" | "WPD" | "SDHost"))
}

pub fn explain(code: u32) -> String {
    match code {
        1 => t!(
            "Perangkat belum dikonfigurasi dengan benar (Code 1). Coba uninstall perangkat di Device Manager lalu cabut-pasang lagi.",
            "The device is not configured correctly (Code 1). Uninstall it in Device Manager, then unplug and replug it."
        ),
        3 => t!(
            "Driver perangkat rusak atau sistem kehabisan memori (Code 3). Coba restart komputer.",
            "The device driver is damaged or the system is out of memory (Code 3). Try restarting the computer."
        ),
        10 => t!(
            "Perangkat tidak bisa dijalankan (Code 10). Biasanya karena driver, kabel, atau port USB yang bermasalah.",
            "The device cannot start (Code 10). Usually a driver, cable or USB port problem."
        ),
        19 => t!(
            "Data konfigurasi perangkat di registry rusak (Code 19). Uninstall perangkat di Device Manager lalu cabut-pasang lagi.",
            "The device's configuration in the registry is damaged (Code 19). Uninstall it in Device Manager, then unplug and replug it."
        ),
        22 => t!(
            "Perangkat dinonaktifkan (Code 22). Aktifkan lagi di Device Manager: klik kanan → Enable device.",
            "The device is disabled (Code 22). Enable it in Device Manager: right-click → Enable device."
        ),
        28 => t!("Driver perangkat belum terpasang (Code 28).", "The device driver is not installed (Code 28)."),
        31 | 39 => t!(
            "Windows tidak bisa memuat driver perangkat ini (Code {code}). Coba uninstall perangkat lalu cabut-pasang lagi.",
            "Windows cannot load the driver for this device (Code {code}). Uninstall the device, then unplug and replug it."
        ),
        43 => t!(
            "Windows menghentikan perangkat ini karena melaporkan masalah (Code 43). Coba port USB lain, kabel lain, atau enclosure lain.",
            "Windows stopped this device because it reported a problem (Code 43). Try another USB port, cable or enclosure."
        ),
        _ => t!("Device Manager melaporkan error pada perangkat ini (Code {code}).", "Device Manager reports an error on this device (Code {code})."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_noise() {
        assert!(is_storage_related(Some("USB"), 43));
        assert!(is_storage_related(None, 28));
        assert!(!is_storage_related(Some("DiskDrive"), 45));
        assert!(!is_storage_related(Some("Bluetooth"), 10));
        assert!(!is_storage_related(Some("DiskDrive"), 0));
    }

    #[test]
    fn explains_known_and_unknown_codes() {
        assert!(explain(43).contains("Code 43"));
        assert!(explain(39).contains("Code 39"));
        assert!(explain(52).contains("Code 52"));
    }
}
