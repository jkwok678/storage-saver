//! Protected folders and moving items to the Recycle Bin through COM `IFileOperation`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOFX_ADDUNDORECORD,
    FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
};
use windows::core::PCWSTR;

use crate::platform::winpath::{self, ProtectedEnv};

/// Paths at or above `MAX_PATH` are passed in `\\?\` verbatim form to `SHCreateItemFromParsingName`.
const MAX_PATH_UTF16: usize = 260;

fn env_lower(name: &str) -> String {
    env::var(name)
        .ok()
        .and_then(|value| winpath::normalize(&value))
        .map(|value| value.to_lowercase())
        .unwrap_or_default()
}

pub(crate) fn is_protected_path(path: &Path) -> bool {
    // Anything that is not a plain drive path, such as a network path, is not ours to move.
    let Some(plain) = path.to_str().and_then(winpath::normalize_exact) else {
        return true;
    };
    let env = ProtectedEnv {
        system_root: env_lower("SystemRoot"),
        program_files: env_lower("ProgramFiles"),
        program_files_x86: env_lower("ProgramFiles(x86)"),
        program_data: env_lower("ProgramData"),
        profile: env_lower("USERPROFILE"),
    };
    winpath::is_protected(&plain.to_lowercase(), &env)
}

/// The Recycle Bin folder on the drive of `target`.
pub(crate) fn trash_dir_for(target: &Path) -> Result<PathBuf, String> {
    let drive = target
        .to_str()
        .and_then(winpath::drive_index)
        .ok_or_else(|| "Could not determine the drive for this path".to_string())?;
    Ok(PathBuf::from(format!(
        "{}:\\$Recycle.Bin",
        char::from(b'A' + drive)
    )))
}

/// Recycle through `IFileOperation` with `FOFX_RECYCLEONDELETE`, which records where the item came
/// from so "Restore" works and fails instead of permanently deleting if it cannot be recycled.
pub(crate) fn move_to_trash(target: &Path, trash_dir: &Path) -> Result<(PathBuf, bool), String> {
    let plain = target
        .to_str()
        .and_then(winpath::normalize_exact)
        .ok_or_else(|| "Unsupported path".to_string())?;
    let shell_path = if plain.encode_utf16().count() >= MAX_PATH_UTF16 {
        winpath::verbatim(&plain)
    } else {
        plain
    };
    let wide: Vec<u16> = shell_path.encode_utf16().chain([0]).collect();

    // The shell wants COM, and COM state belongs to a thread, so it gets one of its own.
    let aborted = std::thread::spawn(move || shell_delete(&wide))
        .join()
        .map_err(|_| "The Recycle Bin operation failed unexpectedly".to_string())??;

    if aborted {
        return Err("Moving to the Recycle Bin was cancelled.".to_string());
    }
    if fs::symlink_metadata(target).is_ok() {
        return Err(
            "The item is still in place. The Recycle Bin may be turned off for this drive, or the item is too large for it."
                .to_string(),
        );
    }
    Ok((trash_dir.to_path_buf(), true))
}

struct ComGuard;

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: `ComGuard` is only constructed after a successful `CoInitializeEx` on this
        // thread, and it is dropped last after all COM interface pointers are released.
        unsafe {
            CoUninitialize();
        }
    }
}

/// Runs `IFileOperation::DeleteItem` with `FOFX_RECYCLEONDELETE`, so an unrecyclable item fails
/// instead of being permanently deleted. Returns whether any operation was aborted.
fn shell_delete(wide: &[u16]) -> Result<bool, String> {
    // SAFETY: COM is initialized for this STA thread before creating any COM objects, and `ComGuard`
    // uninitializes it only after `item` and `op` are dropped. `wide` is null-terminated.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_err() {
            return Err(format!(
                "Could not initialize Windows COM for the Recycle Bin ({:#x}).",
                hr.0
            ));
        }
        let _com = ComGuard;

        let item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).map_err(|err| {
                format!(
                    "Windows could not locate this item for the Recycle Bin ({:#x}).",
                    err.code().0
                )
            })?;

        let op: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_ALL).map_err(|err| {
                format!(
                    "Windows could not open the Recycle Bin operation ({:#x}).",
                    err.code().0
                )
            })?;

        op.SetOperationFlags(
            FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_SILENT
                | FOFX_RECYCLEONDELETE
                | FOFX_ADDUNDORECORD,
        )
        .map_err(|err| {
            format!(
                "Windows could not configure the Recycle Bin operation ({:#x}).",
                err.code().0
            )
        })?;

        op.DeleteItem(&item, None).map_err(|err| {
            format!(
                "Windows could not queue this item for the Recycle Bin ({:#x}).",
                err.code().0
            )
        })?;

        op.PerformOperations().map_err(|err| {
            format!(
                "Windows could not move this item to the Recycle Bin ({:#x}).",
                err.code().0
            )
        })?;

        let aborted = op.GetAnyOperationsAborted().map_err(|err| {
            format!(
                "Windows could not verify the Recycle Bin operation ({:#x}).",
                err.code().0
            )
        })?;

        Ok(aborted.as_bool())
    }
}
