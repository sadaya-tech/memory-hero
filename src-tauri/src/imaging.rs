//! Disk → raw .img copy that survives bad sectors and resumes after an interruption.
//!
//! Pass 1 copies big chunks and skips any area that fails, jumping further after each consecutive
//! failure so a damaged region costs a few timeouts instead of thousands. Pass 2 goes back over the
//! skipped areas sector by sector. Unreadable sectors stay zero in the image and are listed in
//! `<image>.map`, which also holds the progress so a stopped or crashed run continues where it was.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::disk::reader::{read_resilient, write_all_at, BlockReader};
use crate::job::Control;
use crate::partition::scanner::Progress;

const CHUNK: u64 = 1 << 20;
const MAX_SKIP: u64 = 64 << 20;
const RETRIES: u32 = 1;
const SAVE_EVERY: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize, Default, Debug)]
struct Map {
    /// guards against resuming with a different disk plugged into the same number
    disk_id: String,
    size: u64,
    /// pass 1 has copied or skipped everything below this
    next: u64,
    /// (offset, len) left for pass 2
    skipped: Vec<(u64, u64)>,
    /// (offset, len) of sectors that stayed unreadable
    bad: Vec<(u64, u64)>,
    done: bool,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub bad_sectors: u64,
    /// bytes still waiting for pass 2 when stopped early
    pub pending_bytes: u64,
    pub resumed: bool,
    pub cancelled: bool,
    pub map_path: String,
}

pub fn map_path(dest: &Path) -> PathBuf {
    let mut p = dest.as_os_str().to_owned();
    p.push(".map");
    p.into()
}

fn add_bad(bad: &mut Vec<(u64, u64)>, off: u64, len: u64) {
    match bad.last_mut() {
        Some((o, l)) if *o + *l == off => *l += len,
        _ => bad.push((off, len)),
    }
}

/// Image data is flushed before the map is, so the map never claims bytes the image lacks.
fn save(map: &Map, file: &File, path: &Path) -> Result<(), String> {
    file.sync_data().map_err(|e| t!("Gagal menulis ke file image: {e}", "Could not write to the image file: {e}"))?;
    let tmp = path.with_extension("map.tmp");
    fs::write(&tmp, serde_json::to_vec(map).unwrap())
        .and_then(|_| fs::rename(&tmp, path))
        .map_err(|e| t!("Gagal menyimpan file .map: {e}", "Could not save the .map file: {e}"))
}

/// Copies all of `r` into `dest`, resuming from `dest.map` when it exists.
pub fn image(r: &mut dyn BlockReader, dest: &Path, disk_id: &str, ctl: &Control, mut on_progress: impl FnMut(&Progress)) -> Result<Outcome, String> {
    let size = r.size();
    let ss = r.sector_size() as u64;
    let mpath = map_path(dest);
    let (mp, dp) = (mpath.display().to_string(), dest.display().to_string());
    let mut map = match fs::read(&mpath) {
        Ok(b) => {
            let m: Map = serde_json::from_slice(&b).map_err(|e| t!("File {mp} rusak: {e}", "File {mp} is damaged: {e}"))?;
            if m.disk_id != disk_id || m.size != size {
                let other = &m.disk_id;
                return Err(t!("{mp} milik disk lain ({other}). Pilih nama file lain.", "{mp} belongs to another disk ({other}). Choose another file name."));
            }
            if !dest.exists() {
                return Err(t!("{mp} ada tapi file image-nya hilang. Hapus file .map itu atau pilih nama lain.", "{mp} exists but its image file is missing. Delete that .map file or choose another name."));
            }
            m
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if dest.exists() {
                return Err(t!("{dp} sudah ada. Pilih nama lain supaya file itu tidak tertimpa.", "{dp} already exists. Choose another name so it is not overwritten."));
            }
            Map { disk_id: disk_id.into(), size, ..Default::default() }
        }
        Err(e) => return Err(t!("Gagal membaca {mp}: {e}", "Could not read {mp}: {e}")),
    };
    let resumed = map.next > 0;
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(|e| t!("Gagal membuat folder tujuan: {e}", "Could not create the destination folder: {e}"))?;
    }
    let file = OpenOptions::new().write(true).create(true).open(dest).map_err(|e| t!("Gagal membuat file image: {e}", "Could not create the image file: {e}"))?;
    // Unread areas read back as zeros; also fails fast when the target has too little free space.
    if file.metadata().map_err(|e| e.to_string())?.len() != size {
        let need = crate::disk::diagnose::bytes(size);
        file.set_len(size).map_err(|e| t!("Gagal menyiapkan file image ({need}): {e}. Pastikan ruang kosong cukup.", "Could not set up the image file ({need}): {e}. Make sure there is enough free space."))?;
    }
    let werr = |e: io::Error| t!("Gagal menulis ke file image: {e}", "Could not write to the image file: {e}");

    let pending = |m: &Map| m.skipped.iter().map(|s| s.1).sum::<u64>();
    let report = |m: &Map, on: &mut dyn FnMut(&Progress)| {
        on(&Progress {
            done_bytes: m.next - pending(m),
            total_bytes: size,
            bad_sectors: m.bad.iter().map(|b| b.1 / ss).sum(),
            found: m.skipped.len(),
        })
    };
    let mut buf = vec![0u8; CHUNK as usize];
    let mut saved = Instant::now();
    let mut cancelled = false;

    // Pass 1: big reads, skip what fails.
    let mut skip = CHUNK;
    while map.next < size {
        if !ctl.proceed() {
            cancelled = true;
            break;
        }
        let n = CHUNK.min(size - map.next);
        let b = &mut buf[..n as usize];
        if r.read_at(map.next, b).is_ok() {
            write_all_at(&file, map.next, b).map_err(werr)?;
            map.next += n;
            skip = CHUNK;
        } else {
            let len = skip.min(size - map.next);
            map.skipped.push((map.next, len));
            map.next += len;
            skip = (skip * 2).min(MAX_SKIP);
        }
        report(&map, &mut on_progress);
        if saved.elapsed() >= SAVE_EVERY {
            save(&map, &file, &mpath)?;
            saved = Instant::now();
        }
    }

    // Pass 2: sector by sector through what pass 1 skipped.
    while !cancelled && !map.skipped.is_empty() {
        if !ctl.proceed() {
            cancelled = true;
            break;
        }
        let (off, len) = map.skipped[0];
        let n = CHUNK.min(len);
        let b = &mut buf[..n as usize];
        for s in read_resilient(r, off, b, RETRIES) {
            add_bad(&mut map.bad, s, ss);
        }
        write_all_at(&file, off, b).map_err(werr)?;
        if n == len {
            map.skipped.remove(0);
        } else {
            map.skipped[0] = (off + n, len - n);
        }
        report(&map, &mut on_progress);
        if saved.elapsed() >= SAVE_EVERY {
            save(&map, &file, &mpath)?;
            saved = Instant::now();
        }
    }

    map.done = map.next >= size && map.skipped.is_empty();
    save(&map, &file, &mpath)?;
    report(&map, &mut on_progress);
    Ok(Outcome {
        bad_sectors: map.bad.iter().map(|b| b.1 / ss).sum(),
        pending_bytes: pending(&map) + (size - map.next),
        resumed,
        cancelled,
        map_path: mpath.display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::reader::MemReader;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("diskrescue-img-{}-{name}.img", std::process::id()));
        let _ = fs::remove_file(&p);
        let _ = fs::remove_file(map_path(&p));
        p
    }

    fn disk(size: u64) -> MemReader {
        let mut r = MemReader::new(size as usize);
        for (i, b) in r.data.iter_mut().enumerate() {
            *b = (i / 512 % 251) as u8 + 1;
        }
        r
    }

    #[test]
    fn copies_and_zeroes_only_bad_sectors() {
        let mut r = disk(3 * CHUNK + 4096);
        let bad = CHUNK + 7 * 512;
        r.bad.insert(bad);
        r.flaky.insert(2 * CHUNK, 1); // fails pass 1, reads in pass 2
        let dest = tmp("bad");
        let o = image(&mut r, &dest, "D1", &Control::default(), |_| {}).unwrap();
        assert_eq!((o.bad_sectors, o.pending_bytes, o.cancelled, o.resumed), (1, 0, false, false));
        let img = fs::read(&dest).unwrap();
        let mut want = r.data.clone();
        want[bad as usize..bad as usize + 512].fill(0);
        assert!(img == want);
        let m: Map = serde_json::from_slice(&fs::read(map_path(&dest)).unwrap()).unwrap();
        assert!(m.done);
        assert_eq!(m.bad, [(bad, 512)]);
    }

    #[test]
    fn consecutive_failures_skip_further() {
        let mut r = disk(8 * CHUNK);
        for s in (CHUNK..8 * CHUNK).step_by(512) {
            r.bad.insert(s);
        }
        let dest = tmp("skip");
        let ctl = Control::default();
        let mut first_pass_skips = 0;
        image(&mut r, &dest, "D1", &ctl, |p| {
            if p.found > first_pass_skips {
                first_pass_skips = p.found;
            }
        })
        .unwrap();
        // 7 bad MiB covered by skips of 1, 2, 4 MiB: 3 entries, not 7
        assert_eq!(first_pass_skips, 3);
    }

    #[test]
    fn resumes_after_cancel_and_refuses_other_disk() {
        let mut r = disk(4 * CHUNK);
        r.bad.insert(512);
        let dest = tmp("resume");
        let ctl = Control::default();
        let mut calls = 0;
        // cancel from inside progress after two chunks
        let o = image(&mut r, &dest, "D1", &ctl, |_| {
            calls += 1;
            if calls == 2 {
                ctl.cancel();
            }
        })
        .unwrap();
        assert!(o.cancelled && o.pending_bytes > 0);

        assert!(image(&mut r, &dest, "OTHER", &Control::default(), |_| {}).unwrap_err().contains("disk lain"));

        let o = image(&mut r, &dest, "D1", &Control::default(), |_| {}).unwrap();
        assert!(o.resumed && !o.cancelled);
        assert_eq!((o.bad_sectors, o.pending_bytes), (1, 0));
        let mut want = r.data.clone();
        want[512..1024].fill(0);
        assert!(fs::read(&dest).unwrap() == want);
    }

    #[test]
    fn never_overwrites_existing_file() {
        let dest = tmp("exists");
        fs::write(&dest, b"keep").unwrap();
        let err = image(&mut disk(CHUNK), &dest, "D1", &Control::default(), |_| {}).unwrap_err();
        assert!(err.contains("sudah ada"));
        assert_eq!(fs::read(&dest).unwrap(), b"keep");
    }
}
