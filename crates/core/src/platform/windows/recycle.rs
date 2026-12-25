//! Protected folders and moving items to the Recycle Bin through COM `IFileOperation`.

use std::cell::Cell;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use windows::Win32::Foundation::E_ABORT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOFX_ADDUNDORECORD,
    FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName, SHQUERYRBINFO,
    SHQueryRecycleBinW, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::core::{HRESULT, PCWSTR, Ref, implement};

use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

use super::bulk::wide_path;
use super::volumes::volumes;
use crate::platform::Notable;
use crate::platform::winpath::{self, ProtectedEnv};

const TOO_LONG: &str = "This path is too long for the Recycle Bin, so it was left in place. Try moving a folder above it instead.";
const NOT_RECYCLABLE: &str = "This item can't go to the Recycle Bin (it may be turned off for this drive, or the item is too large for it), so it was left in place.";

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
    let plain_lower = plain.to_lowercase();
    if ["TEMP", "TMP", "CLAUDE_CODE_TMPDIR"]
        .into_iter()
        .any(|var| {
            let root = env_lower(var);
            !root.is_empty() && plain_lower == root
        })
    {
        return true;
    }
    winpath::is_protected(&plain_lower, &env)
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

/// What the user's Recycle Bin holds on the drive at `root`. The shell answers for this user alone,
/// where walking `$Recycle.Bin` would run into other users' folders.
fn recycle_bin_bytes(root: &Path) -> Option<u64> {
    let wide: Vec<u16> = root.to_str()?.encode_utf16().chain([0]).collect();
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `wide` is null-terminated, and `info` carries its own size as the call requires.
    unsafe { SHQueryRecycleBinW(PCWSTR(wide.as_ptr()), &mut info) }.ok()?;
    u64::try_from(info.i64Size).ok()
}

/// The Recycle Bin of every fixed drive whose size the shell reports.
pub(super) fn recycle_bins() -> Vec<Notable> {
    volumes()
        .into_iter()
        .filter_map(|volume| {
            Some(Notable {
                bytes: Some(recycle_bin_bytes(&volume.path)?),
                path: trash_dir_for(&volume.path).ok()?,
                label: format!("Recycle Bin of {}", volume.label),
                measure: false,
            })
        })
        .collect()
}

/// The 8.3 form of an existing path. Drives can have short names turned off, and then parts of the
/// path, or all of it, come back long.
fn short_path(path: &str) -> Option<String> {
    let wide = wide_path(Path::new(path)).ok()?;
    let mut buffer = vec![0u16; wide.len().max(260)];
    // The result can be longer than the input, and the call then returns the length it needs.
    for _ in 0..2 {
        // SAFETY: `wide` is null-terminated, and the length passed is the buffer's real length.
        let length =
            unsafe { GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) }
                as usize;
        if length == 0 {
            return None;
        }
        if length < buffer.len() {
            let short = String::from_utf16(&buffer[..length]).ok()?;
            return winpath::normalize_exact(&short);
        }
        buffer.resize(length + 1, 0);
    }
    None
}

/// Recycle through `IFileOperation` with `FOFX_RECYCLEONDELETE`, which records where the item came
/// from so "Restore" works. A progress sink refuses any delete the shell would not send to the
/// Recycle Bin, so this never deletes for good.
pub(crate) fn move_to_trash(target: &Path, trash_dir: &Path) -> Result<(PathBuf, bool), String> {
    let plain = target
        .to_str()
        .and_then(winpath::normalize_exact)
        .ok_or_else(|| "Unsupported path".to_string())?;
    let shell = winpath::shell_path(&plain, short_path).ok_or_else(|| TOO_LONG.to_string())?;
    let wide: Vec<u16> = shell.encode_utf16().chain([0]).collect();

    // The shell wants COM, and COM state belongs to a thread, so it gets one of its own.
    let outcome = std::thread::spawn(move || shell_delete(&wide))
        .join()
        .map_err(|_| "The Recycle Bin operation failed unexpectedly".to_string())??;

    match outcome {
        Outcome::Refused => return Err(NOT_RECYCLABLE.to_string()),
        Outcome::Aborted => return Err("Moving to the Recycle Bin was cancelled.".to_string()),
        Outcome::Done => {}
    }
    if fs::symlink_metadata(target).is_ok() {
        return Err(NOT_RECYCLABLE.to_string());
    }
    Ok((trash_dir.to_path_buf(), true))
}

enum Outcome {
    Done,
    /// The sink stopped a delete that would not have gone to the Recycle Bin.
    Refused,
    Aborted,
}

/// Lets a delete through only when the shell says it will recycle it. Without this,
/// `FOF_NOCONFIRMATION` lets the shell permanently delete an item it cannot recycle.
#[implement(IFileOperationProgressSink)]
struct RecycleOnlySink {
    refused: Rc<Cell<bool>>,
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for RecycleOnlySink_Impl {
    fn PreDeleteItem(&self, dwflags: u32, _item: Ref<IShellItem>) -> windows::core::Result<()> {
        if dwflags & (TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32) == 0 {
            self.refused.set(true);
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _hr: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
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
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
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
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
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
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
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

/// Runs `IFileOperation::DeleteItem` with `FOFX_RECYCLEONDELETE` and a [`RecycleOnlySink`], so an
/// unrecyclable item is refused instead of being permanently deleted.
fn shell_delete(wide: &[u16]) -> Result<Outcome, String> {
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

        let refused = Rc::new(Cell::new(false));
        let sink: IFileOperationProgressSink = RecycleOnlySink {
            refused: Rc::clone(&refused),
        }
        .into();

        op.DeleteItem(&item, &sink).map_err(|err| {
            format!(
                "Windows could not queue this item for the Recycle Bin ({:#x}).",
                err.code().0
            )
        })?;

        let performed = op.PerformOperations();
        if refused.get() {
            return Ok(Outcome::Refused);
        }
        performed.map_err(|err| {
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

        Ok(if aborted.as_bool() {
            Outcome::Aborted
        } else {
            Outcome::Done
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_without_a_short_form_are_refused_before_reaching_the_shell() {
        let target = PathBuf::from(format!("C:\\{}\\file.txt", "a".repeat(260)));
        let err = move_to_trash(&target, Path::new("C:\\$Recycle.Bin")).unwrap_err();
        assert_eq!(err, TOO_LONG);
    }

    /// A folder whose path is over the shell's limit, removed when dropped.
    struct DeepDir {
        base: PathBuf,
        deep: PathBuf,
    }

    impl DeepDir {
        fn new(name: &str) -> Self {
            let base = env::temp_dir().join(format!("storage-saver-{name}-{}", std::process::id()));
            let mut deep = base.clone();
            for _ in 0..6 {
                deep.push("a folder with a long name ".repeat(2).trim_end());
            }
            fs::create_dir_all(&deep).unwrap();
            Self { base, deep }
        }
    }

    impl Drop for DeepDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn short_form_names_the_same_file() {
        let dir = DeepDir::new("short");
        let file = dir.deep.join("my file.txt");
        fs::write(&file, b"same").unwrap();
        let plain = file.to_str().and_then(winpath::normalize_exact).unwrap();
        assert!(plain.encode_utf16().count() >= 260);
        // Short names can be turned off for the drive, and then there is nothing to check.
        if let Some(shell) = winpath::shell_path(&plain, short_path) {
            assert!(shell.encode_utf16().count() < 260, "{shell}");
            assert!(shell.ends_with("\\my file.txt"), "{shell}");
            assert_eq!(fs::read(&shell).unwrap(), b"same");
        }
    }

    /// Leaves a file in the real Recycle Bin, so run by hand: `cargo test -- --ignored recycled`.
    #[test]
    #[ignore]
    fn long_path_is_recycled() {
        let dir = DeepDir::new("recycle");
        let file = dir.deep.join("storage-saver-test.txt");
        fs::write(&file, b"test").unwrap();
        let bin = trash_dir_for(&file).unwrap();
        move_to_trash(&file, &bin).unwrap();
        assert!(fs::symlink_metadata(&file).is_err());
        assert!(dir.deep.exists());
    }
}
