//! Quick Fix: Windows' own Storage cmdlets for the non-destructive fixes the diagnosis suggests
//! (online, clear read-only, drive letter). Windows does the change; file contents are untouched.

/// The PowerShell for `action`. Only fixed templates and integers go in, so nothing can inject.
pub fn script(action: &str, disk: u32, partition: Option<u32>) -> Result<String, String> {
    let cmd = match (action, partition) {
        ("online-disk", _) => format!("Set-Disk -Number {disk} -IsOffline $false"),
        ("clear-readonly", _) => format!("Set-Disk -Number {disk} -IsReadOnly $false"),
        // Hidden partitions never get a letter, so unhide first (no-op when not hidden).
        ("assign-letter", Some(p)) => format!(
            "Set-Partition -DiskNumber {disk} -PartitionNumber {p} -IsHidden $false -ErrorAction SilentlyContinue; \
             Add-PartitionAccessPath -DiskNumber {disk} -PartitionNumber {p} -AssignDriveLetter"
        ),
        ("assign-letter", None) => return Err(t!("Partisi yang akan diberi huruf drive tidak diketahui.", "Unknown partition to assign a drive letter to.")),
        _ => return Err(t!("Aksi tidak dikenal: {action}", "Unknown action: {action}")),
    };
    Ok(format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; $ErrorActionPreference='Stop'; \
         try {{ {cmd} }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}"
    ))
}

#[cfg(windows)]
pub fn run(script: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| t!("Gagal menjalankan PowerShell: {e}", "Could not run PowerShell: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let msg = if msg.is_empty() { t!("tanpa pesan error.", "no error message.") } else { msg };
    Err(t!("Windows menolak perubahan ini: {msg}", "Windows refused this change: {msg}"))
}

#[cfg(not(windows))]
pub fn run(_script: &str) -> Result<(), String> {
    Err(t!("Quick Fix hanya bisa di Windows.", "Quick Fix only works on Windows."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_target_the_right_disk_and_partition() {
        assert!(script("online-disk", 3, None).unwrap().contains("Set-Disk -Number 3 -IsOffline $false"));
        assert!(script("clear-readonly", 2, None).unwrap().contains("Set-Disk -Number 2 -IsReadOnly $false"));
        let s = script("assign-letter", 4, Some(2)).unwrap();
        assert!(s.contains("Add-PartitionAccessPath -DiskNumber 4 -PartitionNumber 2 -AssignDriveLetter"));
        assert!(s.contains("exit 1"), "errors must surface as a failed exit code");
    }

    #[test]
    fn unknown_or_incomplete_actions_rejected() {
        assert!(script("format", 1, None).is_err());
        assert!(script("assign-letter", 1, None).is_err());
    }
}
