//! Folder walks and deletions through verified handles.
//!
//! The service cleans folders that users can write to (their Temp, their
//! recycle bin, `C:\Windows\Temp`). Working by path would let a user swap a
//! folder for a junction between the moment we look and the moment we
//! delete, and make us delete something elsewhere as SYSTEM. So every folder
//! and every file is opened without following links, its real (final) path
//! is read back from the handle and compared with the path we expect inside
//! the root, and only then is it listed or deleted, through that same handle.

use onlyclean_i18n::{Msg, t};
use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DISPOSITION_DELETE, FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_INFORMATION, FILE_DISPOSITION_INFORMATION_EX, FILE_INFORMATION_CLASS,
    FileDispositionInformation, FileDispositionInformationEx, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_DELETE_PENDING, ERROR_NO_MORE_FILES, ERROR_USER_MAPPED_FILE, GENERIC_READ,
    HANDLE, INVALID_HANDLE_VALUE, NTSTATUS, RtlNtStatusToDosError, STATUS_CANNOT_DELETE,
    STATUS_DELETE_PENDING, STATUS_INVALID_DEVICE_REQUEST, STATUS_INVALID_INFO_CLASS,
    STATUS_INVALID_PARAMETER, STATUS_NOT_IMPLEMENTED, STATUS_NOT_SUPPORTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_READONLY, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FileBasicInfo,
    FileFullDirectoryInfo, FileFullDirectoryRestartInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OPEN_EXISTING,
    SetFileInformationByHandle, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x400000;
const LINK_LIKE: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
const ERROR_ACCESS_DENIED: i32 = 5;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// The status behind the last error of this thread (not in windows-sys).
    safe fn RtlGetLastNtStatus() -> NTSTATUS;
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// `path` for Win32 calls, NUL-terminated and in the `\\?\` form when it
/// starts with a drive. Without it Windows answers "not found" beyond 260
/// characters and drops the dots and spaces at the end of a name, so existing
/// files would look already gone.
pub fn wide_verbatim(path: &Path) -> Vec<u16> {
    let s = path.as_os_str();
    let head: Vec<u16> = s.encode_wide().take(3).collect();
    let drive = matches!(head[..], [d, 0x3A, 0x5C] if d < 0x80 && (d as u8).is_ascii_alphabetic());
    if !drive {
        return wide(s);
    }
    // In that form only `\` separates the components.
    r"\\?\"
        .encode_utf16()
        .chain(s.encode_wide().map(|c| if c == 0x2F { 0x5C } else { c }))
        .chain(Some(0))
        .collect()
}

/// `\\?\C:\...`, as a long path comes out of canonicalization, in the usual
/// `C:\...` form: the one every comparison of paths uses.
pub fn without_verbatim(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1..3) == Some(br":\") => PathBuf::from(rest),
        _ => path,
    }
}

/// The object was not where we expected it (a link appeared, or it moved).
pub fn moved(path: &Path, actual: &str) -> io::Error {
    io::Error::other(Msg::new(|| {
        t!(
            "{}: il percorso è cambiato durante la pulizia (ora porta a {actual}), non toccato",
            "{}: the path changed during the clean (it now leads to {actual}), left alone",
            path.display()
        )
    }))
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle from CreateFileW, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Opens `path` itself (a link is opened, never followed). A file already
/// deleted that a program still holds open fails with `ERROR_DELETE_PENDING`:
/// Win32 would call it "access denied", like a real denial.
fn open(path: &Path, access: u32, dir: bool) -> io::Result<Handle> {
    let w = wide_verbatim(path);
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
        // First of all: any other call may replace it.
        let status = RtlGetLastNtStatus();
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_ACCESS_DENIED) && status == STATUS_DELETE_PENDING {
            return Err(io::Error::from_raw_os_error(ERROR_DELETE_PENDING as i32));
        }
        Err(error)
    } else {
        Ok(Handle(h))
    }
}

fn information(h: &Handle) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    // SAFETY: valid handle and out-pointer.
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(h.0, &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }
}

/// True also when the attributes cannot be read.
fn is_readonly(h: &Handle) -> bool {
    information(h).map_or(true, |i| i.dwFileAttributes & FILE_ATTRIBUTE_READONLY != 0)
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
fn open_verified(expected: &Path, access: u32, want_dir: bool) -> io::Result<Handle> {
    let h = open(expected, access, want_dir)?;
    let attrs = information(&h)?.dwFileAttributes;
    if attrs & LINK_LIKE != 0 {
        return Err(io::Error::other(Msg::new(|| {
            t!(
                "{}: è un collegamento, non toccato",
                "{}: it is a link, left alone",
                expected.display()
            )
        })));
    }
    if (attrs & FILE_ATTRIBUTE_DIRECTORY != 0) != want_dir {
        return Err(io::Error::other(Msg::new(|| {
            t!(
                "{}: il tipo è cambiato durante la pulizia, non toccato",
                "{}: its type changed during the clean, left alone",
                expected.display()
            )
        })));
    }
    let actual = final_path(&h)?;
    if !same_path(&actual, expected) {
        return Err(moved(expected, &actual));
    }
    Ok(h)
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
    let h = open_verified(expected, GENERIC_READ, true)?;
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

/// Deletes the file or empty folder `expected` through a verified handle,
/// read-only ones included. A file that a program has mapped in memory fails
/// with `ERROR_USER_MAPPED_FILE`, one already deleted but still open with
/// `ERROR_DELETE_PENDING`.
pub fn delete(expected: &Path, dir: bool) -> io::Result<()> {
    let access = DELETE | FILE_READ_ATTRIBUTES;
    let (h, may_ignore_readonly) =
        match open_verified(expected, access | FILE_WRITE_ATTRIBUTES, dir) {
            // Some files grant delete but not attribute changes.
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
                (open_verified(expected, access, dir)?, false)
            }
            other => (other?, true),
        };
    // The attribute belongs to the file, not to the name: clearing it would
    // change a file that a user hard-linked here and that stays elsewhere.
    let info = FILE_DISPOSITION_INFORMATION_EX {
        Flags: FILE_DISPOSITION_DELETE | FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE,
    };
    match mark_for_deletion(&h, FileDispositionInformationEx, &info) {
        // Windows before 1809 does not know the flag, Windows before 1607
        // and some file systems (FAT) do not know the class.
        STATUS_INVALID_INFO_CLASS
        | STATUS_INVALID_PARAMETER
        | STATUS_NOT_SUPPORTED
        | STATUS_NOT_IMPLEMENTED
        | STATUS_INVALID_DEVICE_REQUEST => delete_clearing_readonly(&h, expected, dir),
        // The file is mapped, or it is read-only and the handle may not
        // change attributes: Windows does not ignore the attribute then.
        STATUS_CANNOT_DELETE if !dir && (may_ignore_readonly || !is_readonly(&h)) => Err(mapped()),
        status => check(status),
    }
}

/// [`delete`] where Windows cannot ignore the read-only attribute: it is
/// cleared first, but only on a file that has no other name.
fn delete_clearing_readonly(h: &Handle, expected: &Path, dir: bool) -> io::Result<()> {
    let before = information(h)?;
    let attrs = before.dwFileAttributes;
    let readonly = attrs & FILE_ATTRIBUTE_READONLY != 0;
    if readonly {
        if before.nNumberOfLinks > 1 {
            return Err(io::Error::other(Msg::new(|| {
                t!(
                    "{}: file di sola lettura con altri nomi (hard link), non toccato",
                    "{}: read-only file with other names (hard links), left alone",
                    expected.display()
                )
            })));
        }
        set_attributes(h, attrs & !FILE_ATTRIBUTE_READONLY)?;
    }
    let info = FILE_DISPOSITION_INFORMATION { DeleteFile: true };
    let result = match mark_for_deletion(h, FileDispositionInformation, &info) {
        // Also the answer for a read-only file: someone may have set the
        // attribute again after we cleared it.
        STATUS_CANNOT_DELETE if !dir && !is_readonly(h) => Err(mapped()),
        status => check(status),
    };
    if readonly {
        // After a success too: a hard link may have been made meanwhile.
        let _ = set_attributes(h, attrs);
    }
    result
}

/// Asks for the deletion when the handle closes. The native call, because
/// Win32 turns both "mapped in memory" and a real denial (such as one from an
/// antivirus) into `ERROR_ACCESS_DENIED`. `info` is the structure of `class`.
fn mark_for_deletion<T>(h: &Handle, class: FILE_INFORMATION_CLASS, info: &T) -> NTSTATUS {
    let mut io_status = IO_STATUS_BLOCK::default();
    // SAFETY: valid synchronous handle opened with DELETE access; `info` and
    // `io_status` outlive the call.
    unsafe {
        NtSetInformationFile(
            h.0,
            &mut io_status,
            (&raw const *info).cast(),
            size_of::<T>() as u32,
            class,
        )
    }
}

fn mapped() -> io::Error {
    io::Error::from_raw_os_error(ERROR_USER_MAPPED_FILE as i32)
}

fn check(status: NTSTATUS) -> io::Result<()> {
    if status >= 0 {
        return Ok(());
    }
    // SAFETY: plain conversion of a status code.
    let code = unsafe { RtlNtStatusToDosError(status) };
    Err(io::Error::from_raw_os_error(code as i32))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn readonly_file(path: &Path) {
        fs::write(path, b"x").unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(path, perms).unwrap();
    }

    fn path_is_readonly(path: &Path) -> bool {
        fs::metadata(path).unwrap().permissions().readonly()
    }

    fn open_to_delete(path: &Path) -> Handle {
        let access = DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES;
        open(path, access, false).unwrap()
    }

    /// The way of older Windows, called directly.
    #[test]
    fn without_the_flag_only_a_single_name_is_made_writable() {
        let t = tempfile::tempdir().unwrap();
        let (single, name, other) = (
            t.path().join("single"),
            t.path().join("name"),
            t.path().join("other"),
        );
        readonly_file(&single);
        delete_clearing_readonly(&open_to_delete(&single), &single, false).unwrap();
        assert!(!single.exists());

        readonly_file(&name);
        fs::hard_link(&name, &other).unwrap();
        let e = delete_clearing_readonly(&open_to_delete(&name), &name, false).unwrap_err();
        assert!(e.to_string().contains("hard link"), "{e}");
        assert!(path_is_readonly(&name) && path_is_readonly(&other));
    }

    /// The fallback puts the attribute back on a file already marked for
    /// deletion, in case a hard link appeared in between.
    #[test]
    fn the_attribute_can_be_put_back_after_the_deletion() {
        let t = tempfile::tempdir().unwrap();
        let (name, other) = (t.path().join("name"), t.path().join("other"));
        readonly_file(&name);
        fs::hard_link(&name, &other).unwrap();
        let h = open_to_delete(&name);
        let attrs = information(&h).unwrap().dwFileAttributes;
        set_attributes(&h, attrs & !FILE_ATTRIBUTE_READONLY).unwrap();
        let info = FILE_DISPOSITION_INFORMATION { DeleteFile: true };
        check(mark_for_deletion(&h, FileDispositionInformation, &info)).unwrap();
        set_attributes(&h, attrs).unwrap();
        drop(h);
        assert!(!name.exists());
        assert!(path_is_readonly(&other));
    }
}
