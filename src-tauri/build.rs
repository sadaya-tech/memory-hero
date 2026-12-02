fn main() {
    // Raw disk access (\\.\PhysicalDriveN) needs admin, so the exe always asks for elevation.
    let windows = tauri_build::WindowsAttributes::new()
        .app_manifest(include_str!("windows-app-manifest.xml"));
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
        .expect("failed to run tauri-build");
}
