//! Sector-level, read-only access to a disk or an image file.

use std::fs::File;
use std::io;
use std::path::Path;

pub trait BlockReader: Send {
    fn size(&self) -> u64;
    fn sector_size(&self) -> u32;
    /// `offset` and `buf.len()` must be multiples of `sector_size()`.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
}

/// Write access. Only `partition::restore` gets one.
pub trait BlockWriter: BlockReader {
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()>;
}

/// Reads `buf` at `offset`; on failure retries sector by sector (`retries` extra tries each).
/// Unreadable sectors are zero-filled and their byte offsets returned, so one bad sector
/// never costs the whole block.
pub fn read_resilient(r: &mut dyn BlockReader, offset: u64, buf: &mut [u8], retries: u32) -> Vec<u64> {
    if r.read_at(offset, buf).is_ok() {
        return vec![];
    }
    let ss = r.sector_size() as usize;
    let mut bad = vec![];
    for (i, sector) in buf.chunks_mut(ss).enumerate() {
        let off = offset + (i * ss) as u64;
        if !(0..=retries).any(|_| r.read_at(off, sector).is_ok()) {
            sector.fill(0);
            bad.push(off);
        }
    }
    bad
}

fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(file, buf, offset)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(file, buf, offset)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

pub fn write_all_at(f: &File, mut offset: u64, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::write_at(f, buf, offset)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_write(f, buf, offset)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        offset += n as u64;
        buf = &buf[n..];
    }
    Ok(())
}

/// A `.img` made by DiskRescue's imaging (or any raw dd image). Opened read-only.
pub struct ImageFile {
    file: File,
    size: u64,
}

impl ImageFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        Ok(ImageFile { file, size })
    }
}

impl BlockReader for ImageFile {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector_size(&self) -> u32 {
        512
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        read_exact_at(&self.file, offset, buf)
    }
}

/// (size in bytes, logical sector size)
#[cfg(windows)]
fn geometry(file: &File) -> io::Result<(u64, u32)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Ioctl::{DISK_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX};
    use windows::Win32::System::IO::DeviceIoControl;

    // DISK_GEOMETRY_EX ends in a variable-length tail, so give it room.
    let mut out = [0u64; 64];
    let mut returned = 0u32;
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
            None,
            0,
            Some(out.as_mut_ptr().cast()),
            std::mem::size_of_val(&out) as u32,
            Some(&mut returned),
            None,
        )
    }
    .map_err(io::Error::other)?;
    let g = unsafe { &*(out.as_ptr() as *const DISK_GEOMETRY_EX) };
    Ok((g.DiskSize as u64, g.Geometry.BytesPerSector))
}

/// `\\.\PhysicalDriveN` with write access (needs Administrator). Synchronous: partition-table
/// writes touch a few sectors, so the read timeout of `PhysicalDrive` is not needed.
#[cfg(windows)]
pub struct WritableDrive {
    file: File,
    size: u64,
    sector: u32,
}

#[cfg(windows)]
impl WritableDrive {
    pub fn open(number: u32) -> io::Result<Self> {
        let file = std::fs::OpenOptions::new().read(true).write(true).open(format!(r"\\.\PhysicalDrive{number}"))?;
        let (size, sector) = geometry(&file)?;
        Ok(WritableDrive { file, size, sector })
    }
}

#[cfg(windows)]
impl BlockReader for WritableDrive {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector_size(&self) -> u32 {
        self.sector
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        read_exact_at(&self.file, offset, buf)
    }
}

#[cfg(windows)]
impl BlockWriter for WritableDrive {
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()> {
        write_all_at(&self.file, offset, buf)
    }
}

/// Have Windows reread the partition table, so a restored partition shows up without a reboot.
#[cfg(windows)]
impl Drop for WritableDrive {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Ioctl::IOCTL_DISK_UPDATE_PROPERTIES;
        use windows::Win32::System::IO::DeviceIoControl;
        let _ = unsafe { DeviceIoControl(HANDLE(self.file.as_raw_handle()), IOCTL_DISK_UPDATE_PROPERTIES, None, 0, None, 0, None, None) };
    }
}

#[cfg(windows)]
const READ_TIMEOUT_MS: u32 = 10_000;

/// `\\.\PhysicalDriveN`, opened with read access only.
#[cfg(windows)]
pub struct PhysicalDrive {
    file: File,
    size: u64,
    sector: u32,
}

#[cfg(windows)]
impl PhysicalDrive {
    pub fn open(number: u32) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;

        // Read-only open = GENERIC_READ with read/write sharing: no write handle ever exists,
        // and Windows keeps using the disk normally while we read. Overlapped, so reads can time out.
        let path = format!(r"\\.\PhysicalDrive{number}");
        let file = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OVERLAPPED.0).open(&path)?;
        // Plain (synchronous) handle for the one ioctl; overlapped handles need an OVERLAPPED for it.
        let sync = File::open(&path)?;
        let (size, sector) = geometry(&sync)?;
        Ok(PhysicalDrive { file, size, sector })
    }
}

#[cfg(windows)]
impl BlockReader for PhysicalDrive {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector_size(&self) -> u32 {
        self.sector
    }
    /// A dying drive can hang a read for a minute or more; give up after READ_TIMEOUT_MS so the
    /// caller can skip the area and move on.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{ERROR_IO_PENDING, HANDLE, WAIT_TIMEOUT};
        use windows::Win32::Storage::FileSystem::ReadFile;
        use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED};

        let h = HANDLE(self.file.as_raw_handle());
        let mut ov = OVERLAPPED::default();
        ov.Anonymous.Anonymous.Offset = offset as u32;
        ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
        let mut n = 0u32;
        unsafe {
            if let Err(e) = ReadFile(h, Some(buf), None, Some(&mut ov)) {
                if e.code() != ERROR_IO_PENDING.to_hresult() {
                    return Err(io::Error::other(e));
                }
            }
            if let Err(e) = GetOverlappedResultEx(h, &ov, &mut n, READ_TIMEOUT_MS, false) {
                if e.code() != windows::core::HRESULT::from_win32(WAIT_TIMEOUT.0) {
                    return Err(io::Error::other(e));
                }
                // `buf` and `ov` must outlive the request, so wait for the cancel to land before returning.
                let _ = CancelIoEx(h, Some(&ov));
                let _ = GetOverlappedResult(h, &ov, &mut n, true);
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
        if n as usize != buf.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
}

/// In-memory disk for tests, with injectable bad and flaky sectors.
#[cfg(test)]
pub struct MemReader {
    pub data: Vec<u8>,
    pub sector: u32,
    /// byte offsets of sectors that always fail
    pub bad: std::collections::HashSet<u64>,
    /// byte offset → number of failures before the sector reads fine
    pub flaky: std::collections::HashMap<u64, u32>,
}

#[cfg(test)]
impl MemReader {
    pub fn new(size: usize) -> Self {
        MemReader { data: vec![0; size], sector: 512, bad: Default::default(), flaky: Default::default() }
    }
}

#[cfg(test)]
impl BlockReader for MemReader {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }
    fn sector_size(&self) -> u32 {
        self.sector
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let ss = self.sector as u64;
        assert!(offset % ss == 0 && buf.len() as u64 % ss == 0, "unaligned read");
        let end = offset + buf.len() as u64;
        if end > self.size() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        for s in (offset..end).step_by(ss as usize) {
            if self.bad.contains(&s) {
                return Err(io::Error::other("injected bad sector"));
            }
            if let Some(n) = self.flaky.get_mut(&s).filter(|n| **n > 0) {
                *n -= 1;
                return Err(io::Error::other("injected flaky sector"));
            }
        }
        buf.copy_from_slice(&self.data[offset as usize..end as usize]);
        Ok(())
    }
}

#[cfg(test)]
impl BlockWriter for MemReader {
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()> {
        let o = offset as usize;
        assert!(o % self.sector as usize == 0 && buf.len() % self.sector as usize == 0, "unaligned write");
        self.data.get_mut(o..o + buf.len()).ok_or(io::ErrorKind::UnexpectedEof)?.copy_from_slice(buf);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_sector_is_zeroed_and_reported_neighbours_survive() {
        let mut r = MemReader::new(8 * 512);
        r.data.fill(0xAB);
        r.bad.insert(3 * 512);
        r.flaky.insert(5 * 512, 1); // first try fails, retry succeeds
        let mut buf = vec![0u8; 8 * 512];
        let bad = read_resilient(&mut r, 0, &mut buf, 1);
        assert_eq!(bad, [3 * 512]);
        assert!(buf[3 * 512..4 * 512].iter().all(|b| *b == 0));
        assert!(buf[..3 * 512].iter().chain(&buf[4 * 512..]).all(|b| *b == 0xAB));
    }

    #[test]
    fn flaky_sector_without_retries_is_bad() {
        let mut r = MemReader::new(2 * 512);
        r.flaky.insert(512, 2);
        let mut buf = vec![0u8; 1024];
        assert_eq!(read_resilient(&mut r, 0, &mut buf, 0), [512]);
    }

    #[test]
    fn image_file_reads_at_offset() {
        let path = std::env::temp_dir().join(format!("diskrescue-test-{}.img", std::process::id()));
        let mut data = vec![0u8; 4096];
        data[1024..1028].copy_from_slice(b"ABCD");
        std::fs::write(&path, &data).unwrap();
        let mut img = ImageFile::open(&path).unwrap();
        let mut buf = vec![0u8; 512];
        img.read_at(1024, &mut buf).unwrap();
        assert_eq!(&buf[..4], b"ABCD");
        assert!(img.read_at(4096, &mut buf).is_err());
        assert_eq!(img.size(), 4096);
        std::fs::remove_file(path).unwrap();
    }
}
