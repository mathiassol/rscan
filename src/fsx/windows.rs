use super::{Entry, Kind};
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    WIN32_FIND_DATAW,
};

/// Reparse tags with this bit set are "name surrogates": symlinks, junctions,
/// WSL symlinks… i.e. things that point elsewhere and must not be followed.
/// Cloud-file placeholders (OneDrive) do NOT have it and are treated as files.
const NAME_SURROGATE: u32 = 0x2000_0000;
/// 100ns intervals between 1601-01-01 and 1970-01-01.
const EPOCH_DIFF: u64 = 116_444_736_000_000_000;

/// Build `\\?\C:\path\*` so paths longer than MAX_PATH work.
fn search_pattern(path: &Path) -> io::Result<Vec<u16>> {
    let abs = std::path::absolute(path)?;
    let s = abs.as_os_str();
    let wide: Vec<u16> = s.encode_wide().collect();
    let mut out: Vec<u16> = Vec::with_capacity(wide.len() + 10);
    let starts = |w: &[u16], p: &str| {
        let p: Vec<u16> = p.encode_utf16().collect();
        w.len() >= p.len() && w[..p.len()] == p[..]
    };
    if starts(&wide, r"\\?\") || starts(&wide, r"\\.\") {
        out.extend_from_slice(&wide);
    } else if starts(&wide, r"\\") {
        out.extend(r"\\?\UNC\".encode_utf16());
        out.extend_from_slice(&wide[2..]);
    } else {
        out.extend(r"\\?\".encode_utf16());
        out.extend_from_slice(&wide);
    }
    if out.last() != Some(&(b'\\' as u16)) {
        out.push(b'\\' as u16);
    }
    out.push(b'*' as u16);
    out.push(0);
    Ok(out)
}

#[inline]
fn filetime_secs(ft: &FILETIME) -> u64 {
    let t = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    t.saturating_sub(EPOCH_DIFF) / 10_000_000
}

struct FindHandle(*mut core::ffi::c_void);
impl Drop for FindHandle {
    fn drop(&mut self) {
        unsafe {
            FindClose(self.0 as _);
        }
    }
}

pub fn read_dir(path: &Path, _meta: bool) -> io::Result<Vec<Entry>> {
    let pattern = search_pattern(path)?;
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let handle = unsafe {
        FindFirstFileExW(
            pattern.as_ptr(),
            FindExInfoBasic,
            &mut data as *mut _ as *mut core::ffi::c_void,
            FindExSearchNameMatch,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let err = io::Error::last_os_error();
        // ERROR_FILE_NOT_FOUND on an existing dir means "empty" (e.g. empty drive root).
        if err.raw_os_error() == Some(2) && path.is_dir() {
            return Ok(Vec::new());
        }
        return Err(err);
    }
    let _guard = FindHandle(handle as _);
    let mut out = Vec::with_capacity(32);
    loop {
        let name_len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(260);
        let name = &data.cFileName[..name_len];
        let is_dot = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
        if !is_dot {
            let attr = data.dwFileAttributes;
            let reparse = attr & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            let surrogate = reparse && (data.dwReserved0 & NAME_SURROGATE != 0);
            let kind = if surrogate {
                Kind::Link
            } else if attr & FILE_ATTRIBUTE_DIRECTORY != 0 {
                Kind::Dir
            } else {
                Kind::File
            };
            let cloud = attr
                & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN
                    | FILE_ATTRIBUTE_OFFLINE)
                != 0;
            out.push(Entry {
                name: OsString::from_wide(name),
                kind,
                size: if kind == Kind::File {
                    ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64
                } else {
                    0
                },
                mtime: filetime_secs(&data.ftLastWriteTime),
                cloud,
            });
        }
        if unsafe { FindNextFileW(handle, &mut data) } == 0 {
            break;
        }
    }
    Ok(out)
}
