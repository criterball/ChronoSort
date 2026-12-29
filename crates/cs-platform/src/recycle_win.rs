//! Put files and folders in the Windows Recycle Bin, and never delete them for good.
//!
//! Windows quietly deletes for good what does not fit in the bin (switched off, item too big, path too long). Just
//! before each item it tells a listener what it is about to do, and the listener can refuse: the item then stays.

use std::cell::{Cell, RefCell};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::Win32::Foundation::E_ABORT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NO_UI, FOF_WANTNUKEWARNING, FileOperation, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::core::{ComObject, HRESULT, PCWSTR, Ref, Result as WinResult, implement};

#[implement(IFileOperationProgressSink)]
#[derive(Default)]
struct Guard {
    /// Something would have been deleted for good.
    refused: Cell<bool>,
    failed: RefCell<Option<HRESULT>>,
}

#[allow(non_snake_case)] // names given by Windows
impl IFileOperationProgressSink_Impl for Guard_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> WinResult<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            self.refused.set(true);
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, result: HRESULT, _: Ref<IShellItem>) -> WinResult<()> {
        if result.is_err() {
            self.failed.borrow_mut().get_or_insert(result);
        }
        Ok(())
    }
    fn StartOperations(&self) -> WinResult<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> WinResult<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> WinResult<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> WinResult<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> WinResult<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> WinResult<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> WinResult<()> {
        Ok(())
    }
}

/// The plain full path Windows' own file window would use (it does not take `\\?\`).
fn plain(p: &Path) -> io::Result<Vec<u16>> {
    // The folder is resolved, the item itself is not: a link goes in the bin, not what it points to.
    let abs = std::path::absolute(p)?;
    let real = match (abs.parent(), abs.file_name()) {
        (Some(d), Some(n)) => std::fs::canonicalize(d)?.join(n),
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "A whole drive cannot go in the Recycle Bin.")),
    };
    let w: Vec<u16> = real.as_os_str().encode_wide().collect();
    let pre: Vec<u16> = r"\\?\".encode_utf16().collect();
    let unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
    let mut out = if let Some(rest) = w.strip_prefix(&unc[..]) {
        let mut v: Vec<u16> = r"\\".encode_utf16().collect();
        v.extend(rest);
        v
    } else {
        w.strip_prefix(&pre[..]).unwrap_or(&w).to_vec()
    };
    out.push(0);
    Ok(out)
}

/// Windows' calls for this thread, given back at the end.
struct Com(bool);
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: pairs with the successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() }
        }
    }
}

/// Put one item in the bin. An error means it was not (fully) put there; nothing is deleted for good.
pub fn to_recycle_bin(item: &Path) -> io::Result<()> {
    if crate::recycle::has_long_path(item) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The path is too long for the Recycle Bin of Windows. It stays where it is.",
        ));
    }
    guarded(item)
}

/// The step itself: Windows says for each item whether it will really go in the bin.
fn guarded(item: &Path) -> io::Result<()> {
    let name = plain(item)?;
    // SAFETY: fine on every thread; an error only means another kind was chosen already, which works too.
    let _com = Com(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok());
    let guard = ComObject::new(Guard::default());
    let run = || -> WinResult<bool> {
        // SAFETY: `name` is NUL-terminated and lives through the calls; all objects stay on this thread.
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(FOF_NO_UI | FOF_ALLOWUNDO | FOF_WANTNUKEWARNING)?;
            let it: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)?;
            let sink: IFileOperationProgressSink = guard.to_interface();
            let cookie = op.Advise(&sink)?;
            let done = op.DeleteItem(&it, None).and_then(|()| op.PerformOperations());
            let aborted = op.GetAnyOperationsAborted();
            let _ = op.Unadvise(cookie);
            done?;
            Ok(aborted?.as_bool())
        }
    };
    let r = run();
    if guard.refused.get() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows cannot put this in the Recycle Bin and would delete it for good. It stays where it is.",
        ));
    }
    if let Some(code) = guard.failed.take() {
        return Err(io::Error::other(format!("Windows could not put it in the Recycle Bin ({:#010x}).", code.0)));
    }
    if r.map_err(io::Error::other)? {
        return Err(io::Error::other("Windows stopped before it was in the Recycle Bin."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// By hand, with test files on a drive that has a bin:
    /// `BIN_TEST=K:/folder/file cargo test -p cs-platform guard_by_hand -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn guard_by_hand() {
        for p in std::env::var("BIN_TEST").unwrap().split(';') {
            println!("{p}: {:?}; still there: {}", guarded(Path::new(p)), Path::new(p).exists());
        }
    }
}
