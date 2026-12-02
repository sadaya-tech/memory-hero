//! Disk inventory. Structs serialize to the shapes in `src/lib/types.ts`.

pub mod diagnose;
pub mod reader;
pub mod layout;
pub mod pnp;
pub mod smart;

#[cfg(windows)]
mod enumerate;
#[cfg(windows)]
pub use enumerate::{is_admin, list, rescan};

use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskList {
    pub disks: Vec<Disk>,
    pub problem_devices: Vec<ProblemDevice>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disk {
    pub number: u32,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub bus_type: &'static str,
    pub media_type: &'static str,
    pub size_bytes: u64,
    pub logical_sector_size: u32,
    pub physical_sector_size: u32,
    pub partition_style: &'static str,
    pub is_offline: bool,
    pub is_read_only: bool,
    pub is_system: bool,
    pub health_score: Option<u8>,
    pub partitions: Vec<Partition>,
    /// empty when SMART is unavailable (USB bridges, NVMe for now)
    pub smart: Vec<smart::SmartAttribute>,
    pub diagnosis: Diagnosis,
    /// Windows TRIMs this drive: deleted files are erased by the SSD soon after deletion.
    /// None = the drive did not say.
    pub trim: Option<bool>,
    // Inputs to the rules engine that the UI does not need.
    #[serde(skip)]
    pub offline_reason: Option<u16>,
    #[serde(skip)]
    pub predict_failure: bool,
    /// MSFT_PhysicalDisk.HealthStatus: 0 healthy, 1 warning, 2 unhealthy
    #[serde(skip)]
    pub storage_health: Option<u16>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Partition {
    /// 0 for an unallocated gap
    pub number: u32,
    pub offset_bytes: u64,
    pub size_bytes: u64,
    /// None = unallocated gap
    pub file_system: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_letter: Option<String>,
    pub type_name: String,
    pub is_hidden: bool,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Diagnosis {
    pub status: &'static str,
    pub title: String,
    pub what_happened: String,
    pub recommendation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_action: Option<Action>,
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    /// matched by the UI: writeImpact / READ_ACTION_ROUTE in DiskDetail.tsx
    pub id: &'static str,
    pub label: &'static str,
    pub writes_to_disk: bool,
    /// the partition the action is for (assign-letter)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partition: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProblemDevice {
    pub name: String,
    pub pnp_device_id: String,
    pub config_manager_error_code: u32,
    pub explanation: String,
}

#[cfg(not(windows))]
pub fn list() -> Result<DiskList, String> {
    Err(t!("DiskRescue hanya bisa membaca disk di Windows.", "DiskRescue can only read disks on Windows."))
}
#[cfg(not(windows))]
pub fn is_admin() -> bool {
    false
}
#[cfg(not(windows))]
pub fn rescan() -> Result<(), String> {
    list().map(|_| ())
}
