#[macro_use]
mod i18n;
mod apfs;
mod carve;
mod disk;
mod fat;
mod fix;
mod hfsplus;
mod imaging;
mod job;
mod ntfs;
mod partition;
mod stream;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager, State};

use disk::reader::{BlockReader, ImageFile};
use job::Control;
use partition::restore;
use partition::scanner::{self, Progress};

// WMI, CM_* and disk reads block, so they run off the main (UI) thread.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn list_disks() -> Result<disk::DiskList, String> {
    blocking(disk::list).await
}

#[tauri::command]
async fn rescan_devices() -> Result<(), String> {
    blocking(disk::rescan).await
}

#[tauri::command]
fn set_language(english: bool) {
    i18n::set_english(english);
}

#[tauri::command]
fn is_admin() -> bool {
    disk::is_admin()
}

/// What to read from: a physical disk or an image file. Both are opened read-only.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Source {
    Disk { number: u32 },
    Image { path: String },
}

fn open(source: &Source) -> Result<Box<dyn BlockReader>, String> {
    match source {
        Source::Image { path } => ImageFile::open(Path::new(path))
            .map(|r| Box::new(r) as Box<dyn BlockReader>)
            .map_err(|e| t!("Gagal membuka file image: {e}", "Could not open the image file: {e}")),
        #[cfg(windows)]
        Source::Disk { number } => disk::reader::PhysicalDrive::open(*number)
            .map(|r| Box::new(r) as Box<dyn BlockReader>)
            .map_err(|e| t!("Gagal membuka Disk {number} untuk dibaca: {e}", "Could not open Disk {number} for reading: {e}")),
        #[cfg(not(windows))]
        Source::Disk { .. } => Err(t!("Membaca disk langsung hanya bisa di Windows.", "Reading disks directly only works on Windows.")),
    }
}

/// The running scan, so pause/cancel commands can reach it. One scan at a time.
#[derive(Default)]
struct ScanJob(Mutex<Option<Arc<Control>>>);

/// Runs `work` on a blocking thread as the one active job (scans, copies and writes never overlap).
/// Keeps Windows from sleeping while a disk job runs: sleeping mid-scan can reset a USB disk and
/// end a scan that took hours. Per-thread, so it is undone on the same worker thread when dropped.
#[cfg(windows)]
struct Awake;

#[cfg(windows)]
impl Awake {
    fn new() -> Self {
        use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
        // Display too: on Modern Standby laptops the screen turning off is what puts the PC to sleep.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) };
        Awake
    }
}

#[cfg(windows)]
impl Drop for Awake {
    fn drop(&mut self) {
        use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS};
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

async fn exclusive<T: Send + 'static>(job: State<'_, ScanJob>, work: impl FnOnce(&Control) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let ctl = Arc::new(Control::default());
    {
        let mut running = job.0.lock().unwrap();
        if running.is_some() {
            return Err(t!("Pemindaian lain masih berjalan.", "Another operation is still running."));
        }
        *running = Some(ctl.clone());
    }
    let result = blocking(move || {
        #[cfg(windows)]
        let _awake = Awake::new();
        work(&ctl)
    })
    .await;
    *job.0.lock().unwrap() = None;
    result
}

/// `exclusive` over a read-only `source`, emitting throttled "scan-progress".
async fn run_job<T: Send + 'static>(
    app: AppHandle,
    job: State<'_, ScanJob>,
    source: Source,
    work: impl FnOnce(&mut dyn BlockReader, &Control, &mut dyn FnMut(&Progress)) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    exclusive(job, move |ctl| {
        let mut reader = open(&source)?;
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut emit = |p: &Progress| {
            if last.elapsed() >= Duration::from_millis(250) {
                last = Instant::now();
                let _ = app.emit("scan-progress", p);
            }
        };
        work(reader.as_mut(), ctl, &mut emit)
    })
    .await
}

#[cfg(windows)]
fn open_writable(number: u32) -> Result<disk::reader::WritableDrive, String> {
    disk::reader::WritableDrive::open(number).map_err(|e| t!("Gagal membuka Disk {number} untuk ditulis (perlu Administrator): {e}", "Could not open Disk {number} for writing (needs Administrator): {e}"))
}

/// Lists a found partition in Disk `number`'s table. Returns the path of the backup of the old sectors.
#[tauri::command]
async fn restore_partition(app: AppHandle, job: State<'_, ScanJob>, number: u32, want: restore::Want) -> Result<String, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?.join("backup");
    exclusive(job, move |_| {
        #[cfg(windows)]
        {
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let path = dir.join(format!("disk{number}-partisi-{secs}.bin"));
            let mut d = open_writable(number)?;
            let writes = restore::plan(&mut d, &want)?;
            restore::apply(&mut d, &writes, &path)?;
            Ok(path.display().to_string())
        }
        #[cfg(not(windows))]
        {
            let _ = (dir, number, want);
            Err(t!("Menulis ke disk hanya bisa di Windows.", "Writing to disks only works on Windows."))
        }
    })
    .await
}

/// Puts back the sectors saved by `restore_partition`.
#[tauri::command]
async fn undo_restore(job: State<'_, ScanJob>, number: u32, backup: String) -> Result<(), String> {
    exclusive(job, move |_| {
        #[cfg(windows)]
        {
            let mut d = open_writable(number)?;
            let writes = restore::load_backup(Path::new(&backup), d.sector_size())?;
            restore::apply(&mut d, &writes, Path::new(&format!("{backup}.sebelum-batal.bin")))
        }
        #[cfg(not(windows))]
        {
            let _ = (number, backup);
            Err(t!("Menulis ke disk hanya bisa di Windows.", "Writing to disks only works on Windows."))
        }
    })
    .await
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ImageLayout {
    size_bytes: u64,
    partitions: Vec<disk::Partition>,
}

/// Size and partitions of an image file, so Recovery can scan it like a disk.
#[tauri::command]
async fn image_layout(path: String) -> Result<ImageLayout, String> {
    blocking(move || {
        let mut r = open(&Source::Image { path })?;
        Ok(ImageLayout { size_bytes: r.size(), partitions: scanner::image_partitions(r.as_mut()) })
    })
    .await
}

#[tauri::command]
async fn scan_partitions(
    app: AppHandle,
    job: State<'_, ScanJob>,
    source: Source,
    ranges: Vec<(u64, u64)>,
) -> Result<scanner::Outcome, String> {
    run_job(app, job, source, move |r, ctl, emit| Ok(scanner::scan(r, &ranges, ctl, emit))).await
}

/// A partition Quick Scan can read: NTFS through its $MFT, FAT32/exFAT through their folders.
enum QuickVolume {
    Ntfs(ntfs::Volume),
    Fat(fat::Volume),
    Hfs(hfsplus::Volume),
    Apfs(apfs::Fs),
}

fn open_quick(r: &mut dyn BlockReader, offset: u64, size: u64) -> Result<QuickVolume, String> {
    if let Some(v) = hfsplus::Volume::open(r, offset) {
        return v.map(QuickVolume::Hfs);
    }
    if let Some(fs) = apfs::Fs::open(r, offset) {
        return fs.map(QuickVolume::Apfs);
    }
    // APFS and HFS+ were handled above; CoreStorage (Fusion Drive / FileVault 2) cannot be read yet.
    if partition::apple::probe(r, offset).is_some_and(|p| p.fs == "CoreStorage") {
        return Err(t!(
            "Partisi ini CoreStorage (Fusion Drive atau FileVault 2 di Mac lama) dan belum bisa dibaca di versi ini. Jika terenkripsi FileVault, isinya hanya bisa dibuka dengan password login macOS atau Recovery Key.",
            "This partition is CoreStorage (Fusion Drive or FileVault 2 on older Macs) and cannot be read in this version yet. If it is FileVault-encrypted, it can only be opened with the macOS login password or the Recovery Key."
        ));
    }
    match fat::Volume::open(r, offset) {
        Some(v) => v.map(QuickVolume::Fat),
        None => ntfs::Volume::open(r, offset, size).map(QuickVolume::Ntfs),
    }
}

/// `offset`/`size`: the NTFS/FAT32/exFAT partition, in bytes.
#[tauri::command]
async fn quick_scan(
    app: AppHandle,
    job: State<'_, ScanJob>,
    source: Source,
    offset: u64,
    size: u64,
    include_existing: bool,
) -> Result<ntfs::ScanOutcome, String> {
    run_job(app, job, source, move |r, ctl, emit| {
        Ok(match open_quick(r, offset, size)? {
            QuickVolume::Ntfs(vol) => ntfs::scan(r, &vol, include_existing, ctl, emit),
            QuickVolume::Fat(vol) => vol.scan(r, include_existing, ctl, emit),
            QuickVolume::Hfs(vol) => vol.scan(r, include_existing, ctl, emit),
            // Deleted APFS files are not found yet, so the live files are always returned.
            QuickVolume::Apfs(fs) => fs.scan(r, ctl, emit),
        })
    })
    .await
}

/// Copies files out of the partition into `dest`. The UI keeps `dest` off the source disk.
#[tauri::command]
async fn recover_files(
    app: AppHandle,
    job: State<'_, ScanJob>,
    source: Source,
    offset: u64,
    size: u64,
    files: Vec<ntfs::Wanted>,
    dest: String,
) -> Result<ntfs::RecoverOutcome, String> {
    run_job(app, job, source, move |r, ctl, emit| {
        Ok(match open_quick(r, offset, size)? {
            QuickVolume::Ntfs(vol) => ntfs::recover(r, &vol, &files, Path::new(&dest), ctl, emit),
            QuickVolume::Fat(vol) => vol.recover(r, &files, Path::new(&dest), ctl, emit),
            QuickVolume::Hfs(vol) => vol.recover(r, &files, Path::new(&dest), ctl, emit),
            QuickVolume::Apfs(fs) => fs.recover(r, &files, Path::new(&dest), ctl, emit),
        })
    })
    .await
}

/// Deep Scan: `ranges` as for scan_partitions (empty = whole disk); `types` extensions to keep (empty = all).
#[tauri::command]
async fn deep_scan(app: AppHandle, job: State<'_, ScanJob>, source: Source, ranges: Vec<(u64, u64)>, types: Vec<String>) -> Result<carve::Outcome, String> {
    run_job(app, job, source, move |r, ctl, emit| Ok(carve::scan(r, &types, &ranges, ctl, emit))).await
}

#[tauri::command]
async fn recover_carved(
    app: AppHandle,
    job: State<'_, ScanJob>,
    source: Source,
    files: Vec<carve::Piece>,
    dest: String,
) -> Result<ntfs::RecoverOutcome, String> {
    run_job(app, job, source, move |r, ctl, emit| Ok(carve::recover(r, &files, Path::new(&dest), ctl, emit))).await
}

/// Which found file to preview.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum PreviewOf {
    /// Quick Scan hit: MFT record `id` (NTFS) or directory-entry byte `id` (FAT32/exFAT) on the partition at `offset`/`size`
    Ntfs { offset: u64, size: u64, id: u64 },
    /// Deep Scan hit: raw byte range
    Carved { offset: u64, size: u64 },
}

/// A found file opened for reading: the disk, the volume it is on, and its record.
struct OpenFile {
    reader: Box<dyn BlockReader>,
    vol: ntfs::Volume,
    rec: ntfs::Record,
}

fn open_file(source: &Source, file: PreviewOf) -> Result<OpenFile, String> {
    let mut reader = open(source)?;
    let r = reader.as_mut();
    let (vol, rec) = match file {
        PreviewOf::Ntfs { offset, size, id } => {
            let unreadable = || t!("Catatan file tidak terbaca.", "The file record could not be read.");
            match open_quick(r, offset, size)? {
                QuickVolume::Ntfs(vol) => {
                    let rec = vol.read_record(r, id).ok_or_else(unreadable)?;
                    (vol, rec)
                }
                QuickVolume::Fat(vol) => {
                    let rec = vol.record(r, id).ok_or_else(unreadable)?;
                    (vol.into_disk(), rec)
                }
                QuickVolume::Hfs(vol) => {
                    let rec = vol.record(r, id).ok_or_else(unreadable)?;
                    (vol.into_disk(), rec)
                }
                QuickVolume::Apfs(fs) => {
                    let rec = fs.record(r, id).ok_or_else(unreadable)?;
                    (fs.into_disk(), rec)
                }
            }
        }
        PreviewOf::Carved { offset, size } => {
            let ss = r.sector_size() as u64;
            let rec = carve::record(offset, size, ss).ok_or_else(|| t!("Lokasi file tidak valid.", "Invalid file location."))?;
            (ntfs::Volume::raw(ss, r.size() / ss), rec)
        }
    };
    Ok(OpenFile { reader, vol, rec })
}

/// First `max` bytes (capped at 32 MB) of a found file, as raw bytes (an ArrayBuffer in JS).
#[tauri::command]
async fn preview_file(job: State<'_, ScanJob>, source: Source, file: PreviewOf, max: u64) -> Result<tauri::ipc::Response, String> {
    let max = max.min(32 << 20);
    exclusive(job, move |_| {
        let mut f = open_file(&source, file)?;
        let bytes = ntfs::head(f.reader.as_mut(), &f.vol, &f.rec, max)?;
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
}

/// The video being previewed, streamed by the `preview://` protocol. One at a time.
#[derive(Default)]
struct VideoPreview(Mutex<Option<(OpenFile, String)>>);

/// Opens a found video for `preview://` streaming; `mime` becomes its Content-Type.
/// Not an exclusive job: playback reads only small ranges and may overlap a scan.
#[tauri::command]
async fn open_video_preview(state: State<'_, VideoPreview>, source: Source, file: PreviewOf, mime: String) -> Result<(), String> {
    let f = blocking(move || open_file(&source, file)).await?;
    *state.0.lock().unwrap() = Some((f, mime));
    Ok(())
}

/// Answers one Range request for the open video; the disk is only read.
fn serve_video(app: &AppHandle, range_header: Option<&str>) -> tauri::http::Response<Vec<u8>> {
    use tauri::http::{header, Response, StatusCode};
    let state = app.state::<VideoPreview>();
    let mut guard = state.0.lock().unwrap();
    let Some((f, mime)) = guard.as_mut() else {
        return Response::builder().status(StatusCode::NOT_FOUND).body(vec![]).unwrap();
    };
    let total = f.rec.size();
    let Some((start, end)) = stream::range(range_header, total) else {
        return Response::builder().status(StatusCode::RANGE_NOT_SATISFIABLE).header(header::CONTENT_RANGE, format!("bytes */{total}")).body(vec![]).unwrap();
    };
    let mut buf = vec![0u8; (end - start + 1) as usize];
    if let Err(e) = ntfs::read_range(f.reader.as_mut(), &f.vol, &f.rec, start, &mut buf) {
        return Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).body(e.into_bytes()).unwrap();
    }
    Response::builder()
        .status(StatusCode::PARTIAL_CONTENT)
        .header(header::CONTENT_TYPE, mime.as_str())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}"))
        .header(header::CONTENT_LENGTH, buf.len())
        .body(buf)
        .unwrap()
}

/// Copies the whole disk to `dest` (a .img on another disk), resuming from `dest`.map if present.
/// `disk_id` (model + serial) keeps a resume from mixing in a different disk.
#[tauri::command]
async fn image_disk(app: AppHandle, job: State<'_, ScanJob>, number: u32, dest: String, disk_id: String) -> Result<imaging::Outcome, String> {
    run_job(app, job, Source::Disk { number }, move |r, ctl, emit| imaging::image(r, Path::new(&dest), &disk_id, ctl, emit)).await
}

/// Runs a Quick Fix (`action` = Action.id from the diagnosis) on Disk `number`.
#[tauri::command]
async fn quick_fix(job: State<'_, ScanJob>, number: u32, action: String, partition: Option<u32>) -> Result<(), String> {
    let script = fix::script(&action, number, partition)?;
    exclusive(job, move |_| fix::run(&script)).await
}

/// Documents\DiskRescue: exports and saved sessions.
fn user_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app.path().document_dir().map_err(|e| e.to_string())?.join("DiskRescue"))
}

/// A bare file name; the UI never gets to pick other folders through these commands.
fn checked_name(name: &str) -> Result<&str, String> {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':']) {
        return Err(t!("Nama file tidak valid.", "Invalid file name."));
    }
    Ok(name)
}

/// Writes `contents` to Documents\DiskRescue\`name` (never overwriting) and returns the full path.
#[tauri::command]
fn save_export(app: AppHandle, name: String, contents: String) -> Result<String, String> {
    let dir = user_dir(&app)?;
    let path = dir.join(checked_name(&name)?);
    std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::File::create_new(&path))
        .and_then(|mut f| std::io::Write::write_all(&mut f, contents.as_bytes()))
        .map_err(|e| {
            let p = path.display();
            t!("Gagal menyimpan {p}: {e}", "Could not save {p}: {e}")
        })?;
    Ok(path.display().to_string())
}

/// Saved .drsession files, newest first.
#[tauri::command]
fn list_sessions(app: AppHandle) -> Result<Vec<String>, String> {
    let Ok(rd) = std::fs::read_dir(user_dir(&app)?) else { return Ok(vec![]) };
    let mut found: Vec<(std::time::SystemTime, String)> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok().filter(|n| n.ends_with(".drsession"))?;
            Some((e.metadata().and_then(|m| m.modified()).ok()?, name))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(found.into_iter().map(|(_, n)| n).collect())
}

#[tauri::command]
fn load_session(app: AppHandle, name: String) -> Result<String, String> {
    let path = user_dir(&app)?.join(checked_name(&name)?);
    std::fs::read_to_string(&path).map_err(|e| {
        let p = path.display();
        t!("Gagal membuka {p}: {e}", "Could not open {p}: {e}")
    })
}

#[tauri::command]
fn pause_scan(job: State<'_, ScanJob>, paused: bool) {
    if let Some(c) = job.0.lock().unwrap().as_ref() {
        c.set_paused(paused);
    }
}

#[tauri::command]
fn cancel_scan(job: State<'_, ScanJob>) {
    if let Some(c) = job.0.lock().unwrap().as_ref() {
        c.cancel();
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(ScanJob::default())
        .manage(VideoPreview::default())
        .register_asynchronous_uri_scheme_protocol("preview", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let range = request.headers().get("range").and_then(|v| v.to_str().ok()).map(str::to_owned);
            // Disk reads block; keep them off the webview's thread.
            std::thread::spawn(move || responder.respond(serve_video(&app, range.as_deref())));
        })
        .invoke_handler(tauri::generate_handler![
            list_disks,
            rescan_devices,
            is_admin,
            set_language,
            scan_partitions,
            image_layout,
            quick_scan,
            recover_files,
            deep_scan,
            recover_carved,
            preview_file,
            open_video_preview,
            image_disk,
            restore_partition,
            undo_restore,
            save_export,
            quick_fix,
            list_sessions,
            load_session,
            pause_scan,
            cancel_scan
        ])
        .run(tauri::generate_context!())
        .expect("error while running DiskRescue");
}
