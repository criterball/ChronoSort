//! Free disk space, plus the Windows long-path helper.

use std::io;
use std::path::Path;

/// Bytes available to the current user on the volume holding `path`.
/// `path` may not exist yet; the nearest existing ancestor is used.
pub fn free_space(path: &Path) -> io::Result<u64> {
    imp::free_space(&existing(path)?)
}

fn existing(path: &Path) -> io::Result<std::path::PathBuf> {
    let mut p = std::path::absolute(path)?;
    while !p.exists() {
        if !p.pop() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no existing ancestor"));
        }
    }
    Ok(p)
}

/// The largest file the volume holding `path` can store, if it has a limit people run into: FAT32, common on
/// USB sticks and memory cards, stops just below 4 GB. `None` = no such limit, or not known.
pub fn max_file_size(path: &Path) -> Option<u64> {
    limit_of(&imp::file_system(&existing(path).ok()?)?)
}

fn limit_of(file_system: &str) -> Option<u64> {
    match file_system.to_ascii_uppercase().as_str() {
        "FAT32" => Some(u32::MAX as u64),
        "FAT" => Some((2 << 30) - 1),
        _ => None,
    }
}

/// Absolute, NUL-terminated UTF-16 path with the `\\?\` prefix so that Win32
/// calls are not limited to 260 characters.
#[cfg(windows)]
pub(crate) fn win_path(p: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    // `absolute` uses GetFullPathNameW: resolves `..`, turns `/` into `\`.
    let abs = std::path::absolute(p)?;
    let s: Vec<u16> = abs.as_os_str().encode_wide().collect();
    if s.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"));
    }
    let bs = u16::from(b'\\');
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + 9);
    if s.starts_with(&[bs, bs, u16::from(b'?'), bs]) || s.starts_with(&[bs, bs, u16::from(b'.'), bs]) {
        out.extend_from_slice(&s); // already verbatim / device path
    } else if s.starts_with(&[bs, bs]) {
        out.extend("\\\\?\\UNC\\".encode_utf16()); // \\server\share -> \\?\UNC\server\share
        out.extend_from_slice(&s[2..]);
    } else {
        out.extend("\\\\?\\".encode_utf16());
        out.extend_from_slice(&s);
    }
    out.push(0);
    Ok(out)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationW, GetVolumePathNameW};

    /// "NTFS", "FAT32", "exFAT" ...
    pub fn file_system(p: &Path) -> Option<String> {
        let w = win_path(p).ok()?;
        let mut root = [0u16; 512];
        let mut name = [0u16; 64];
        let null = std::ptr::null_mut();
        // SAFETY: both paths are NUL-terminated; buffers are valid for the lengths given; unused outputs are null.
        let ok = unsafe {
            GetVolumePathNameW(w.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
                && GetVolumeInformationW(
                    root.as_ptr(),
                    null,
                    0,
                    null.cast(),
                    null.cast(),
                    null.cast(),
                    name.as_mut_ptr(),
                    name.len() as u32,
                ) != 0
        };
        let n = name.iter().position(|&c| c == 0)?;
        ok.then(|| String::from_utf16_lossy(&name[..n]))
    }

    pub fn free_space(p: &Path) -> io::Result<u64> {
        let w = win_path(p)?;
        let mut avail: u64 = 0;
        // SAFETY: `w` is NUL-terminated; out-pointer is valid; others may be null.
        let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut()) };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(avail) }
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    /// Not looked up here: a file that is too big fails with the system's own message.
    pub fn file_system(_: &Path) -> Option<String> {
        None
    }

    pub fn free_space(p: &Path) -> io::Result<u64> {
        let c = CString::new(p.as_os_str().as_bytes())?;
        // SAFETY: zeroed statvfs is a valid out-buffer; `c` is NUL-terminated.
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        let r = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        #[allow(clippy::unnecessary_cast)]
        Ok(st.f_bavail as u64 * st.f_frsize as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_free_space() {
        let d = tempfile::tempdir().unwrap();
        assert!(free_space(d.path()).unwrap() > 0);
        // Non-existent child falls back to the existing parent.
        assert!(free_space(&d.path().join("not/yet/made")).unwrap() > 0);
    }

    #[test]
    fn only_fat_has_a_limit() {
        assert_eq!(limit_of("FAT32"), Some(4_294_967_295));
        assert_eq!(limit_of("NTFS"), None);
        assert_eq!(limit_of("exFAT"), None);
    }

    #[cfg(windows)]
    #[test]
    fn names_the_file_system() {
        let d = tempfile::tempdir().unwrap();
        assert!(!imp::file_system(d.path()).unwrap().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_prefixes() {
        let s = |p: &str| String::from_utf16(&win_path(Path::new(p)).unwrap()).unwrap();
        assert_eq!(s(r"C:\a\..\b"), "\\\\?\\C:\\b\0");
        assert_eq!(s(r"\\server\share\x"), "\\\\?\\UNC\\server\\share\\x\0");
        assert_eq!(s(r"\\?\C:\x"), "\\\\?\\C:\\x\0");
    }
}
