//! Folder walks and deletions through verified handles.
//!
//! The service cleans folders that users can write to (their Temp, their
//! recycle bin, `C:\Windows\Temp`). Working by path would let a user swap a
//! folder for a junction between the moment we look and the moment we
//! delete, and make us delete something elsewhere as SYSTEM. So every folder
//! and every file is opened without following links, its real (final) path
//! is read back from the handle and compared with the path we expect inside
//! the root, and only then is it listed or deleted, through that same handle.

use onlyclean_i18n::t;
use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NO_MORE_FILES, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_READONLY, FILE_BASIC_INFO, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FileBasicInfo,
    FileDispositionInfo, FileFullDirectoryInfo, FileFullDirectoryRestartInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    OPEN_EXISTING, SetFileInformationByHandle, VOLUME_NAME_DOS,
};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x400000;
const LINK_LIKE: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
const ERROR_ACCESS_DENIED: i32 = 5;

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// The object was not where we expected it (a link appeared, or it moved).
pub fn moved(path: &Path, actual: &str) -> io::Error {
    io::Error::other(t!(
        "{}: il percorso è cambiato durante la pulizia (ora porta a {actual}), non toccato",
        "{}: the path changed during the clean (it now leads to {actual}), left alone",
        path.display()
    ))
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle from CreateFileW, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Opens `path` itself (a link is opened, never followed).
fn open(path: &Path, access: u32, dir: bool) -> io::Result<Handle> {
    let w = wide(path.as_os_str());
    let flags = FILE_FLAG_OPEN_REPARSE_POINT | if dir { FILE_FLAG_BACKUP_SEMANTICS } else { 0 };
    // SAFETY: NUL-terminated path; the handle is owned by `Handle`.
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(Handle(h))
    }
}

fn attributes(h: &Handle) -> io::Result<u32> {
    // SAFETY: valid handle and out-pointer.
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(h.0, &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.dwFileAttributes)
    }
}

/// The path the handle really refers to, in the usual `C:\...` form.
fn final_path(h: &Handle) -> io::Result<String> {
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: `buf` has the length we pass.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                h.0,
                buf.as_mut_ptr(),
                buf.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n < buf.len() {
            let s = String::from_utf16_lossy(&buf[..n]);
            return Ok(match s.strip_prefix(r"\\?\UNC\") {
                Some(rest) => format!(r"\\{rest}"),
                None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
            });
        }
        buf.resize(n + 1, 0);
    }
}

fn same_path(a: &str, b: &Path) -> bool {
    let norm = |s: &str| s.trim_end_matches('\\').to_lowercase();
    norm(a) == norm(&b.display().to_string())
}

/// Opens `expected` and checks that it is not a link and that it really is
/// there (no link anywhere on the way). `want_dir`: it must be a folder.
fn open_verified(expected: &Path, access: u32, want_dir: bool) -> io::Result<(Handle, u32)> {
    let h = open(expected, access, want_dir)?;
    let attrs = attributes(&h)?;
    if attrs & LINK_LIKE != 0 {
        return Err(io::Error::other(t!(
            "{}: è un collegamento, non toccato",
            "{}: it is a link, left alone",
            expected.display()
        )));
    }
    if (attrs & FILE_ATTRIBUTE_DIRECTORY != 0) != want_dir {
        return Err(io::Error::other(t!(
            "{}: il tipo è cambiato durante la pulizia, non toccato",
            "{}: its type changed during the clean, left alone",
            expected.display()
        )));
    }
    let actual = final_path(&h)?;
    if !same_path(&actual, expected) {
        return Err(moved(expected, &actual));
    }
    Ok((h, attrs))
}

/// One entry of a folder, as listed from the folder's handle.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub attributes: u32,
    pub size: u64,
    pub created: SystemTime,
    pub modified: SystemTime,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }

    /// Symlinks, junctions, mount points and cloud placeholders.
    pub fn is_link(&self) -> bool {
        self.attributes & LINK_LIKE != 0
    }

    pub fn is_readonly(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_READONLY != 0
    }
}

fn filetime(t: i64) -> SystemTime {
    // 100 ns intervals since 1601-01-01.
    let unix_100ns = t.saturating_sub(116_444_736_000_000_000).max(0) as u64;
    UNIX_EPOCH + Duration::from_nanos(unix_100ns.saturating_mul(100))
}

/// Lists the folder `expected` from a verified handle: the names returned
/// are really inside it, whatever happens to the path meanwhile.
pub fn list_dir(expected: &Path) -> io::Result<Vec<Entry>> {
    let (h, _) = open_verified(expected, GENERIC_READ, true)?;
    let mut out = Vec::new();
    let mut buf = vec![0u64; 8 * 1024]; // 64 KiB, 8-byte aligned
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: `buf` is writable for the byte length passed.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                h.0,
                class,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                return Ok(out);
            }
            return Err(e);
        }
        class = FileFullDirectoryInfo;
        let base = buf.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        loop {
            // SAFETY: Windows filled the buffer with a chain of
            // FILE_FULL_DIR_INFO records linked by NextEntryOffset; each name
            // is FileNameLength bytes of UTF-16 inside the buffer.
            let (info, name) = unsafe {
                let info = &*(base.add(offset) as *const FILE_FULL_DIR_INFO);
                let len = info.FileNameLength as usize / 2;
                let name = std::slice::from_raw_parts(info.FileName.as_ptr(), len);
                (info, String::from_utf16_lossy(name))
            };
            if name != "." && name != ".." {
                out.push(Entry {
                    name,
                    attributes: info.FileAttributes,
                    size: info.EndOfFile.max(0) as u64,
                    created: filetime(info.CreationTime),
                    modified: filetime(info.LastWriteTime),
                });
            }
            if info.NextEntryOffset == 0 {
                break;
            }
            offset += info.NextEntryOffset as usize;
        }
    }
}

/// Deletes the file or empty folder `expected` through a verified handle.
/// A read-only file is made writable through the same handle first.
pub fn delete(expected: &Path, dir: bool) -> io::Result<()> {
    let opened = match open_verified(
        expected,
        DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES,
        dir,
    ) {
        // Some files grant delete but not attribute changes.
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
            open_verified(expected, DELETE | FILE_READ_ATTRIBUTES, dir)
        }
        other => other,
    };
    let (h, attrs) = opened?;
    if attrs & FILE_ATTRIBUTE_READONLY != 0 {
        set_attributes(&h, attrs & !FILE_ATTRIBUTE_READONLY)?;
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: valid handle opened with DELETE access; `info` outlives the call.
    let ok = unsafe {
        SetFileInformationByHandle(
            h.0,
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        let e = io::Error::last_os_error();
        if attrs & FILE_ATTRIBUTE_READONLY != 0 {
            let _ = set_attributes(&h, attrs);
        }
        return Err(e);
    }
    Ok(())
}

fn set_attributes(h: &Handle, attrs: u32) -> io::Result<()> {
    // Zero times mean "leave unchanged".
    let info = FILE_BASIC_INFO {
        CreationTime: 0,
        LastAccessTime: 0,
        LastWriteTime: 0,
        ChangeTime: 0,
        // FILE_ATTRIBUTE_NORMAL when no other attribute is left.
        FileAttributes: if attrs == 0 { 0x80 } else { attrs },
    };
    // SAFETY: valid handle; `info` outlives the call.
    let ok = unsafe {
        SetFileInformationByHandle(
            h.0,
            FileBasicInfo,
            (&raw const info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
