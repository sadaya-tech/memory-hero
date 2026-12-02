//! Windows-only inventory through WMI (Storage Management API + Win32_PnPEntity). Read-only.

use std::collections::HashMap;

use serde::Deserialize;
use wmi::WMIConnection;

use super::{diagnose, layout, pnp, smart, Diagnosis, Disk, DiskList, Partition, ProblemDevice};

#[derive(Deserialize)]
#[serde(rename = "MSFT_Disk", rename_all = "PascalCase")]
struct MsftDisk {
    number: Option<u32>,
    friendly_name: Option<String>,
    model: Option<String>,
    serial_number: Option<String>,
    firmware_version: Option<String>,
    bus_type: u16,
    size: u64,
    logical_sector_size: u32,
    physical_sector_size: u32,
    partition_style: u16,
    is_offline: bool,
    is_read_only: bool,
    is_system: bool,
    offline_reason: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename = "MSFT_PhysicalDisk", rename_all = "PascalCase")]
struct MsftPhysicalDisk {
    device_id: Option<String>,
    media_type: Option<u16>,
    health_status: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename = "MSFT_Partition", rename_all = "PascalCase")]
struct MsftPartition {
    disk_number: u32,
    partition_number: u32,
    offset: u64,
    size: u64,
    gpt_type: Option<String>,
    mbr_type: Option<u16>,
    is_hidden: Option<bool>,
    access_paths: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename = "MSFT_Volume", rename_all = "PascalCase")]
struct MsftVolume {
    path: Option<String>,
    file_system: Option<String>,
    file_system_label: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename = "Win32_PnPEntity")]
struct PnpEntity {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "PNPDeviceID")]
    pnp_device_id: Option<String>,
    #[serde(rename = "ConfigManagerErrorCode")]
    config_manager_error_code: Option<u32>,
    #[serde(rename = "PNPClass")]
    pnp_class: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename = "Win32_DiskDrive")]
struct DiskDrive {
    #[serde(rename = "Index")]
    index: u32,
    #[serde(rename = "PNPDeviceID")]
    pnp_device_id: Option<String>,
}

// root\WMI SMART classes: VendorSpecific is the raw 512-byte page from the drive.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SmartPage {
    instance_name: String,
    vendor_specific: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(rename = "MSStorageDriver_FailurePredictStatus", rename_all = "PascalCase")]
struct PredictStatus {
    instance_name: String,
    predict_failure: bool,
}

pub fn list() -> Result<DiskList, String> {
    query().map_err(|e| t!("Gagal membaca daftar disk dari Windows (WMI): {e}", "Could not read the disk list from Windows (WMI): {e}"))
}

fn query() -> wmi::WMIResult<DiskList> {
    let storage = WMIConnection::with_namespace_path("ROOT\\Microsoft\\Windows\\Storage")?;

    // MSFT_PhysicalDisk.DeviceId is the disk number as a string.
    let physical: HashMap<String, MsftPhysicalDisk> = storage
        .query::<MsftPhysicalDisk>()?
        .into_iter()
        .filter_map(|p| Some((p.device_id.clone()?, p)))
        .collect();
    let cimv2 = WMIConnection::new()?;
    let smart_by_disk = read_smart(&cimv2);
    let volumes: HashMap<String, MsftVolume> = storage
        .query::<MsftVolume>()?
        .into_iter()
        .filter_map(|v| Some((v.path.clone()?, v)))
        .collect();
    let partitions: Vec<MsftPartition> = storage.query()?;
    let trim_allowed = os_trim_allowed();

    let mut disks: Vec<Disk> = storage
        .query::<MsftDisk>()?
        .into_iter()
        .filter_map(|d| {
            let number = d.number?; // pooled disks have no number and no \\.\PhysicalDriveN
            let mut parts: Vec<Partition> = partitions
                .iter()
                .filter(|p| p.disk_number == number && !layout::is_container(p.mbr_type))
                .map(|p| to_partition(p, &volumes))
                .collect();
            probe_apple(number, &mut parts);
            let phys = physical.get(&number.to_string());
            let (attrs, predict_failure) = smart_by_disk.get(&number).cloned().unwrap_or_default();
            let seek_penalty = query_flag(number, STORAGE_DEVICE_SEEK_PENALTY);
            let mut disk = Disk {
                number,
                model: d.friendly_name.or(d.model).unwrap_or_default().trim().to_string(),
                serial: d.serial_number.unwrap_or_default().trim().to_string(),
                firmware: d.firmware_version.unwrap_or_default().trim().to_string(),
                bus_type: layout::bus_type(d.bus_type),
                // USB bridges often leave MediaType unspecified; the seek-penalty answer still tells SSD from HDD.
                media_type: match (layout::media_type(phys.and_then(|p| p.media_type)), seek_penalty) {
                    ("Unknown", Some(false)) => "SSD",
                    ("Unknown", Some(true)) => "HDD",
                    (m, _) => m,
                },
                size_bytes: d.size,
                logical_sector_size: d.logical_sector_size,
                physical_sector_size: d.physical_sector_size,
                partition_style: layout::partition_style(d.partition_style),
                is_offline: d.is_offline,
                is_read_only: d.is_read_only,
                is_system: d.is_system,
                health_score: (!attrs.is_empty()).then(|| smart::health_score(&attrs, predict_failure)),
                partitions: layout::with_gaps(parts, d.size),
                smart: attrs,
                diagnosis: Diagnosis::default(),
                offline_reason: d.offline_reason.filter(|r| *r != 0),
                predict_failure,
                storage_health: phys.and_then(|p| p.health_status),
                trim: query_flag(number, STORAGE_DEVICE_TRIM).map(|t| t && trim_allowed),
            };
            disk.diagnosis = diagnose::diagnose(&disk);
            Some(disk)
        })
        .collect();
    disks.sort_by_key(|d| d.number);

    let problem_devices = cimv2
        .raw_query::<PnpEntity>(
            "SELECT Name, PNPDeviceID, ConfigManagerErrorCode, PNPClass FROM Win32_PnPEntity WHERE ConfigManagerErrorCode <> 0",
        )?
        .into_iter()
        .filter_map(|e| {
            let code = e.config_manager_error_code?;
            pnp::is_storage_related(e.pnp_class.as_deref(), code).then(|| ProblemDevice {
                name: e.name.unwrap_or_else(|| t!("Perangkat tidak dikenal", "Unknown device")),
                pnp_device_id: e.pnp_device_id.unwrap_or_default(),
                config_manager_error_code: code,
                explanation: pnp::explain(code),
            })
        })
        .collect();

    Ok(DiskList { disks, problem_devices })
}

const STORAGE_DEVICE_SEEK_PENALTY: i32 = 7; // StorageDeviceSeekPenaltyProperty
const STORAGE_DEVICE_TRIM: i32 = 8; // StorageDeviceTrimProperty

/// The one flag in DEVICE_SEEK_PENALTY_DESCRIPTOR / DEVICE_TRIM_DESCRIPTOR (after Version and Size).
/// None when the drive or its USB bridge does not answer.
fn query_flag(number: u32, property: i32) -> Option<bool> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Ioctl::{PropertyStandardQuery, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY};
    use windows::Win32::System::IO::DeviceIoControl;

    // No read access needed for property queries, so this works even where reads are refused.
    let file = std::fs::OpenOptions::new().access_mode(0).open(format!(r"\\.\PhysicalDrive{number}")).ok()?;
    let query = STORAGE_PROPERTY_QUERY { PropertyId: STORAGE_PROPERTY_ID(property), QueryType: PropertyStandardQuery, ..Default::default() };
    let mut out = [0u8; 12];
    let mut returned = 0u32;
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&query as *const STORAGE_PROPERTY_QUERY).cast()),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(out.as_mut_ptr().cast()),
            out.len() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    (returned >= 9).then(|| out[8] != 0)
}

/// `fsutil behavior query DisableDeleteNotify` for NTFS: Windows sends TRIM unless this is 1.
fn os_trim_allowed() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};

    let mut value = 0u32;
    let mut size = 4u32;
    let found = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\CurrentControlSet\Control\FileSystem"),
            w!("DisableDeleteNotification"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    }
    .is_ok();
    !(found && value == 1)
}

/// SMART per disk number. Best effort: USB bridges and NVMe drives are simply absent,
/// and the classes do not exist at all on machines without any ATA disk.
fn read_smart(cimv2: &WMIConnection) -> HashMap<u32, (Vec<smart::SmartAttribute>, bool)> {
    let Ok(wmi) = WMIConnection::with_namespace_path("ROOT\\WMI") else { return HashMap::new() };
    let page = |class: &str| -> HashMap<String, Vec<u8>> {
        wmi.raw_query::<SmartPage>(format!("SELECT InstanceName, VendorSpecific FROM {class}"))
            .unwrap_or_default()
            .into_iter()
            .map(|p| (smart::instance_to_pnp_id(&p.instance_name), p.vendor_specific))
            .collect()
    };
    let data = page("MSStorageDriver_ATAPISmartData");
    let thresholds = page("MSStorageDriver_FailurePredictThresholds");
    let predict: HashMap<String, bool> = wmi
        .query::<PredictStatus>()
        .unwrap_or_default()
        .into_iter()
        .map(|p| (smart::instance_to_pnp_id(&p.instance_name), p.predict_failure))
        .collect();

    cimv2
        .query::<DiskDrive>()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|d| {
            let id = d.pnp_device_id?.to_ascii_uppercase();
            let attrs = data.get(&id).map(|p| smart::parse(p, thresholds.get(&id).map_or(&[], Vec::as_slice)));
            let failing = predict.get(&id).copied().unwrap_or(false);
            (attrs.is_some() || failing).then(|| (d.index, (attrs.unwrap_or_default(), failing)))
        })
        .collect()
}

/// Windows has no driver for Mac filesystems and reports them as Unknown; read their headers ourselves.
/// Only partitions typed as Apple are touched, so a failing non-Mac disk is not read during listing.
fn probe_apple(number: u32, parts: &mut [Partition]) {
    let mut mac = parts.iter_mut().filter(|p| p.type_name.starts_with("Apple") && p.file_system == Some("Unknown")).peekable();
    if mac.peek().is_none() {
        return;
    }
    let Ok(mut r) = super::reader::PhysicalDrive::open(number) else { return };
    for p in mac {
        if let Some(found) = crate::partition::apple::probe(&mut r, p.offset_bytes) {
            p.file_system = Some(found.fs);
            p.label = p.label.take().or(found.label);
        }
    }
}

fn to_partition(p: &MsftPartition, volumes: &HashMap<String, MsftVolume>) -> Partition {
    let paths = p.access_paths.as_deref().unwrap_or_default();
    let volume = paths.iter().find_map(|a| volumes.get(a));
    Partition {
        number: p.partition_number,
        offset_bytes: p.offset,
        size_bytes: p.size,
        file_system: Some(layout::file_system(volume.map(|v| v.file_system.as_deref().unwrap_or("")))),
        label: volume.and_then(|v| v.file_system_label.clone()).filter(|l| !l.is_empty()),
        // Access paths look like "D:\" and "\\?\Volume{guid}\"
        drive_letter: paths.iter().find(|a| a.len() == 3 && a.ends_with(":\\")).map(|a| a[..1].to_string()),
        type_name: layout::type_name(p.gpt_type.as_deref(), p.mbr_type),
        is_hidden: p.is_hidden.unwrap_or(false),
    }
}

pub fn is_admin() -> bool {
    unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
}

/// Same as Device Manager's "Scan for hardware changes". Touches no disk contents.
pub fn rescan() -> Result<(), String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Locate_DevNodeW, CM_Reenumerate_DevNode, CM_LOCATE_DEVNODE_NORMAL, CM_REENUMERATE_SYNCHRONOUS, CR_SUCCESS,
    };
    let mut root = 0u32;
    unsafe {
        let r = CM_Locate_DevNodeW(&mut root, windows::core::PCWSTR::null(), CM_LOCATE_DEVNODE_NORMAL);
        if r != CR_SUCCESS {
            let code = r.0;
            return Err(t!("Gagal menemukan root device tree (CONFIGRET {code}).", "Could not find the root of the device tree (CONFIGRET {code})."));
        }
        let r = CM_Reenumerate_DevNode(root, CM_REENUMERATE_SYNCHRONOUS);
        if r != CR_SUCCESS {
            let code = r.0;
            return Err(t!("Scan ulang perangkat gagal (CONFIGRET {code}).", "Device rescan failed (CONFIGRET {code})."));
        }
    }
    Ok(())
}
