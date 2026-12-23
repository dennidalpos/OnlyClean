//! Moves one file to the recycle bin, or leaves it where it is.
//!
//! Where there is no bin (network and many removable drives, a bin switched
//! off, a file too large for it) the shell deletes for good and reports
//! success. `IFileOperation` says before each deletion whether the item is
//! going to the bin: when it is not, the deletion is aborted there.

use onlyclean_i18n::{Msg, t};
use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
use windows_sys::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{
    COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_SHARING_VIOLATION_SRC, FOF_ALLOWUNDO,
    FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHCreateItemFromParsingName,
};
use windows_sys::core::{GUID, HRESULT};

const CLSID_FILE_OPERATION: GUID = GUID::from_u128(0x3ad05575_8857_4850_9277_11b85bdb8e09);
const IID_IFILE_OPERATION: GUID = GUID::from_u128(0x947aab5f_0a5c_4c13_b4d6_4bf7836fc9f8);
const IID_IFILE_OPERATION_PROGRESS_SINK: GUID =
    GUID::from_u128(0x04b0f1a7_9490_44bc_96e1_4296a31252e2);
const IID_ISHELL_ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);

/// Not in windows-sys as plain constants for this interface.
const FOFX_RECYCLEONDELETE: u32 = 0x0008_0000;
/// In the flags of `PreDeleteItem`: the item is going to the recycle bin.
const TSF_DELETE_RECYCLE_IF_POSSIBLE: u32 = 0x80;

const S_OK: HRESULT = 0;
const E_ABORT: HRESULT = 0x8000_4004_u32 as HRESULT;
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as HRESULT;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as HRESULT;

// Vtable slots of IFileOperation: IUnknown 0-2, Advise 3.
const RELEASE: usize = 2;
const SET_OPERATION_FLAGS: usize = 5;
const DELETE_ITEM: usize = 18;
const PERFORM_OPERATIONS: usize = 21;

type This = *mut c_void;

/// The function at `slot` of the vtable of the COM object `obj`.
///
/// # Safety
/// `obj` must be a live COM interface pointer whose vtable has `slot`
/// with the signature `F`.
unsafe fn method<F: Copy>(obj: This, slot: usize) -> F {
    // SAFETY: by the caller's contract.
    unsafe {
        let vtbl = *(obj as *const *const usize);
        std::mem::transmute_copy(&*vtbl.add(slot))
    }
}

/// Releases a COM object when dropped.
struct Com(This);

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: a live interface pointer we own one reference to.
        unsafe {
            let release: unsafe extern "system" fn(This) -> u32 = method(self.0, RELEASE);
            release(self.0);
        }
    }
}

/// Leaves the COM apartment when dropped, if this call entered it.
struct Apartment(bool);

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx.
            unsafe { CoUninitialize() };
        }
    }
}

/// Our `IFileOperationProgressSink`. It lives on the stack of
/// [`send_to_recycle_bin`], which outlives the operation, so references are
/// not counted.
#[repr(C)]
struct Sink {
    vtbl: *const SinkVtbl,
    /// The shell was about to delete for good and was stopped.
    refused: AtomicBool,
    /// The item is now in the bin.
    recycled: AtomicBool,
    /// Result of the deletion itself.
    result: AtomicI32,
}

type Args2 = unsafe extern "system" fn(This, u32, This) -> HRESULT;
type Args3 = unsafe extern "system" fn(This, u32, This, This) -> HRESULT;
type Args4 = unsafe extern "system" fn(This, u32, This, This, This) -> HRESULT;
type Args5 = unsafe extern "system" fn(This, u32, This, This, HRESULT, This) -> HRESULT;
type Args6 = unsafe extern "system" fn(This, u32, This, This, This, HRESULT, This) -> HRESULT;
type NoArgs = unsafe extern "system" fn(This) -> HRESULT;

#[repr(C)]
struct SinkVtbl {
    query_interface: unsafe extern "system" fn(This, *const GUID, *mut This) -> HRESULT,
    add_ref: unsafe extern "system" fn(This) -> u32,
    release: unsafe extern "system" fn(This) -> u32,
    start_operations: NoArgs,
    finish_operations: unsafe extern "system" fn(This, HRESULT) -> HRESULT,
    pre_rename: Args3,
    post_rename: Args5,
    pre_move: Args4,
    post_move: Args6,
    pre_copy: Args4,
    post_copy: Args6,
    pre_delete: Args2,
    post_delete: unsafe extern "system" fn(This, u32, This, HRESULT, This) -> HRESULT,
    pre_new: Args3,
    post_new: unsafe extern "system" fn(This, u32, This, This, This, u32, HRESULT, This) -> HRESULT,
    update_progress: unsafe extern "system" fn(This, u32, u32) -> HRESULT,
    reset_timer: NoArgs,
    pause_timer: NoArgs,
    resume_timer: NoArgs,
}

/// A callback that only says "go on".
macro_rules! accept {
    ($($name:ident: $ty:ty),*) => {{
        unsafe extern "system" fn f($($name: $ty),*) -> HRESULT {
            S_OK
        }
        f
    }};
}

static SINK_VTBL: SinkVtbl = SinkVtbl {
    query_interface: sink_query_interface,
    add_ref: sink_ref,
    release: sink_ref,
    start_operations: no_args,
    finish_operations: accept!(_a: This, _b: HRESULT),
    pre_rename: accept!(_a: This, _b: u32, _c: This, _d: This),
    post_rename: accept!(_a: This, _b: u32, _c: This, _d: This, _e: HRESULT, _f: This),
    pre_move: accept!(_a: This, _b: u32, _c: This, _d: This, _e: This),
    post_move: accept!(_a: This, _b: u32, _c: This, _d: This, _e: This, _f: HRESULT, _g: This),
    pre_copy: accept!(_a: This, _b: u32, _c: This, _d: This, _e: This),
    post_copy: accept!(_a: This, _b: u32, _c: This, _d: This, _e: This, _f: HRESULT, _g: This),
    pre_delete: sink_pre_delete,
    post_delete: sink_post_delete,
    pre_new: accept!(_a: This, _b: u32, _c: This, _d: This),
    post_new: accept!(_a: This, _b: u32, _c: This, _d: This, _e: This, _f: u32, _g: HRESULT, _h: This),
    update_progress: accept!(_a: This, _b: u32, _c: u32),
    reset_timer: no_args,
    pause_timer: no_args,
    resume_timer: no_args,
};

unsafe extern "system" fn no_args(_: This) -> HRESULT {
    S_OK
}

unsafe extern "system" fn sink_ref(_: This) -> u32 {
    1
}

unsafe extern "system" fn sink_query_interface(
    this: This,
    iid: *const GUID,
    out: *mut This,
) -> HRESULT {
    // SAFETY: COM passes valid pointers.
    unsafe {
        let same = |a: &GUID, b: &GUID| {
            (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
        };
        if same(&*iid, &IID_IUNKNOWN) || same(&*iid, &IID_IFILE_OPERATION_PROGRESS_SINK) {
            *out = this;
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn sink_pre_delete(this: This, flags: u32, _item: This) -> HRESULT {
    if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE != 0 {
        return S_OK;
    }
    // SAFETY: `this` is the `Sink` given to DeleteItem.
    unsafe { &*(this as *const Sink) }
        .refused
        .store(true, Ordering::SeqCst);
    E_ABORT
}

unsafe extern "system" fn sink_post_delete(
    this: This,
    _flags: u32,
    _item: This,
    result: HRESULT,
    in_bin: This,
) -> HRESULT {
    // SAFETY: `this` is the `Sink` given to DeleteItem.
    let sink = unsafe { &*(this as *const Sink) };
    sink.result.store(result, Ordering::SeqCst);
    sink.recycled
        .store(result >= 0 && !in_bin.is_null(), Ordering::SeqCst);
    S_OK
}

/// An HRESULT as an error; one that wraps a Win32 code keeps that code, so
/// that a file in use is recognised.
fn check(hr: HRESULT) -> io::Result<()> {
    if hr >= 0 {
        return Ok(());
    }
    let bits = hr as u32;
    Err(io::Error::from_raw_os_error(match hr {
        // The shell has its own codes for these two.
        COPYENGINE_E_SHARING_VIOLATION_SRC => ERROR_SHARING_VIOLATION as i32,
        COPYENGINE_E_ACCESS_DENIED_SRC => ERROR_ACCESS_DENIED as i32,
        _ if bits >> 16 == 0x8007 => (bits & 0xFFFF) as i32,
        _ => hr,
    }))
}

/// Moves one file to the recycle bin of the account running the process.
/// Where Windows would delete it for good, the file stays and this fails.
pub fn send_to_recycle_bin(path: &Path) -> io::Result<()> {
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let sink = Sink {
        vtbl: &SINK_VTBL,
        refused: AtomicBool::new(false),
        recycled: AtomicBool::new(false),
        result: AtomicI32::new(S_OK),
    };
    // SAFETY: every pointer comes from COM and is released by `Com`, before
    // the apartment is left; `sink` and `name` outlive the operation.
    let performed = unsafe {
        let init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        if init != RPC_E_CHANGED_MODE {
            check(init)?;
        }
        let _apartment = Apartment(init >= 0);
        let mut raw: This = std::ptr::null_mut();
        check(CoCreateInstance(
            &CLSID_FILE_OPERATION,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IFILE_OPERATION,
            &mut raw,
        ))?;
        let operation = Com(raw);
        let set_flags: unsafe extern "system" fn(This, u32) -> HRESULT =
            method(operation.0, SET_OPERATION_FLAGS);
        check(set_flags(
            operation.0,
            FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOFX_RECYCLEONDELETE,
        ))?;
        let mut raw: This = std::ptr::null_mut();
        check(SHCreateItemFromParsingName(
            name.as_ptr(),
            std::ptr::null_mut(),
            &IID_ISHELL_ITEM,
            &mut raw,
        ))?;
        let item = Com(raw);
        let delete_item: unsafe extern "system" fn(This, This, This) -> HRESULT =
            method(operation.0, DELETE_ITEM);
        check(delete_item(
            operation.0,
            item.0,
            (&raw const sink).cast_mut().cast(),
        ))?;
        let perform: NoArgs = method(operation.0, PERFORM_OPERATIONS);
        perform(operation.0)
    };
    if sink.refused.load(Ordering::SeqCst) {
        return Err(io::Error::other(Msg::new(|| {
            t!(
                "il cestino non è disponibile per questo file, lasciato al suo posto",
                "the recycle bin is not available for this file, left where it is"
            )
        })));
    }
    check(sink.result.load(Ordering::SeqCst))?;
    check(performed)?;
    if sink.recycled.load(Ordering::SeqCst) {
        Ok(())
    } else {
        Err(io::Error::other(Msg::new(|| {
            t!(
                "Windows non ha confermato lo spostamento nel cestino",
                "Windows did not confirm the move to the recycle bin"
            )
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drive letter for `folder`, removed on drop: such a drive has no bin.
    struct Subst(String);

    impl Subst {
        fn new(folder: &Path) -> Option<Subst> {
            let free = ('F'..='Z')
                .rev()
                .map(|l| format!("{l}:"))
                .find(|d| std::fs::metadata(format!(r"{d}\")).is_err())?;
            Self::run(&[&free, &folder.display().to_string()]).then_some(Subst(free))
        }

        fn run(args: &[&str]) -> bool {
            std::process::Command::new("subst")
                .args(args)
                .status()
                .is_ok_and(|s| s.success())
        }
    }

    impl Drop for Subst {
        fn drop(&mut self) {
            Self::run(&[&self.0, "/D"]);
        }
    }

    #[test]
    fn without_a_bin_the_file_stays() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("a.tmp");
        std::fs::write(&file, b"x").unwrap();
        let Some(drive) = Subst::new(t.path()) else {
            return; // no free letter: nothing to test here.
        };
        let e = send_to_recycle_bin(Path::new(&format!(r"{}\a.tmp", drive.0))).unwrap_err();
        assert!(file.exists(), "{e}");
        assert!(
            e.to_string().contains("cestino") || e.to_string().contains("recycle bin"),
            "{e}"
        );
    }

    /// The same outcome as for a deletion: in use, not an error.
    #[test]
    fn a_file_in_use_is_locked() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("a.tmp");
        std::fs::write(&file, b"x").unwrap();
        let _open = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&file)
            .unwrap();
        let e = send_to_recycle_bin(&file).unwrap_err();
        assert!(file.exists());
        assert!(crate::clean::is_locked(&e), "{e:?}");
    }

    /// Leaves its file in the bin of whoever runs it: only by hand, with
    /// `cargo test -p onlyclean-engine recycle -- --ignored`.
    #[test]
    #[ignore = "puts a file in the real recycle bin"]
    fn on_a_fixed_drive_the_file_goes_to_the_bin() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("onlyclean-recycle-test.tmp");
        std::fs::write(&file, b"x").unwrap();
        let before = crate::fsx::recycle_bin_query().unwrap().1;
        send_to_recycle_bin(&file).unwrap();
        assert!(!file.exists());
        assert_eq!(crate::fsx::recycle_bin_query().unwrap().1, before + 1);
    }
}
